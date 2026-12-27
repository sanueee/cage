//! Minimal HTTP/1.1 client: one GET per SOCKS5 tunnel, no redirects, no
//! connection reuse.

use std::{
    io,
    sync::{Arc, OnceLock},
    time::Duration,
};

use bytes::Bytes;
use cage_core::{Host, ProxyEndpoint, Target};
use cage_net::socks;
use http_body_util::{BodyExt, Empty, LengthLimitError, Limited};
use hyper::{HeaderMap, Request, StatusCode, client::conn::http1, header};
use hyper_util::rt::TokioIo;
use rustls::{
    ClientConfig, RootCertStore,
    client::Resumption,
    crypto::ring,
    pki_types::ServerName,
    version::{TLS12, TLS13},
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    task::JoinSet,
    time::{Instant, timeout},
};
use tokio_rustls::TlsConnector;
use url::{Position, Url};

use crate::{CheckError, clean};

const USER_AGENT: &str = concat!("cage/", env!("CARGO_PKG_VERSION"));
/// Every expected answer is far smaller; the limit is there for hostile servers.
const MAX_BODY: usize = 64 * 1024;

#[derive(Debug)]
pub(crate) struct Reply {
    pub status: StatusCode,
    pub body: Bytes,
    /// From the TCP connection to the proxy until the response head.
    pub latency: Duration,
}

/// `limit` covers everything from the TCP connection to the last body byte.
/// A status that `accept` turns down becomes [`CheckError::Status`] without
/// reading the body.
pub(crate) async fn get(
    proxy: &ProxyEndpoint,
    url: &Url,
    headers: HeaderMap,
    accept: fn(StatusCode) -> bool,
    limit: Duration,
) -> Result<Reply, CheckError> {
    let target = target(url)?;
    let request = request(url, headers)?;
    let start = Instant::now();
    let tcp = socks::connect(proxy, &target, limit).await?;
    let exchange = async {
        if url.scheme() == "https" {
            let name = server_name(&target.host)?;
            let tls = TlsConnector::from(tls_config()).connect(name, tcp).await.map_err(tls_error)?;
            talk(tls, request, accept, start).await
        } else {
            talk(tcp, request, accept, start).await
        }
    };
    timeout(limit.saturating_sub(start.elapsed()), exchange).await.map_err(|_| CheckError::Timeout(limit))?
}

async fn talk<S>(
    stream: S,
    request: Request<Empty<Bytes>>,
    accept: fn(StatusCode) -> bool,
    start: Instant,
) -> Result<Reply, CheckError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut sender, connection) = http1::handshake(TokioIo::new(stream)).await.map_err(http_error)?;
    // Aborts the connection task on drop, so a timeout leaves nothing behind.
    let mut driver = JoinSet::new();
    driver.spawn(connection);

    let response = sender.send_request(request).await.map_err(http_error)?;
    let latency = start.elapsed();
    let status = response.status();
    if !accept(status) {
        return Err(CheckError::Status(status.as_u16()));
    }
    let body = Limited::new(response.into_body(), MAX_BODY).collect().await.map_err(|e| {
        if e.is::<LengthLimitError>() {
            return CheckError::Body(format!("the response is larger than {} KB", MAX_BODY / 1024));
        }
        match e.downcast::<hyper::Error>() {
            Ok(e) => http_error(*e),
            Err(e) => CheckError::Http(clean(&e.to_string(), 200)),
        }
    })?;
    Ok(Reply { status, body: body.to_bytes(), latency })
}

fn target(url: &Url) -> Result<Target, CheckError> {
    let bad = || CheckError::Http("an http:// or https:// address is needed".into());
    if !matches!(url.scheme(), "http" | "https") {
        return Err(bad());
    }
    let host = Host::parse(url.host_str().ok_or_else(bad)?).map_err(|_| bad())?;
    Ok(Target::new(host, url.port_or_known_default().ok_or_else(bad)?))
}

fn request(url: &Url, headers: HeaderMap) -> Result<Request<Empty<Bytes>>, CheckError> {
    let mut request = Request::get(&url[Position::BeforePath..Position::AfterQuery])
        .header(header::HOST, &url[Position::BeforeHost..Position::AfterPort])
        .header(header::USER_AGENT, USER_AGENT)
        .header(header::ACCEPT, "application/json, text/plain;q=0.9, */*;q=0.5")
        .header(header::CONNECTION, "close")
        .body(Empty::new())
        // The URL may carry an API key, so it is not quoted.
        .map_err(|_| CheckError::Http("the request address contains characters that are not allowed".into()))?;
    request.headers_mut().extend(headers);
    Ok(request)
}

fn server_name(host: &Host) -> Result<ServerName<'static>, CheckError> {
    match host.ip() {
        Some(ip) => Ok(ip.into()),
        None => ServerName::try_from(host.to_string())
            .map_err(|_| CheckError::Tls("the server name cannot be used for a certificate".into())),
    }
}

fn tls_config() -> Arc<ClientConfig> {
    static CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    let build = || {
        // Deprecated only because it lacks post-quantum key exchange; the
        // workspace uses ring on purpose.
        #[allow(deprecated)]
        let provider = ring::default_provider();
        let roots = RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        let mut config = ClientConfig::builder_with_provider(Arc::new(provider))
            .with_protocol_versions(&[&TLS13, &TLS12])
            .expect("ring supports TLS 1.2 and 1.3")
            .with_root_certificates(roots)
            .with_no_client_auth();
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        // A resumed session would let the server link different proxies to one
        // client, and would make repeated latency measurements look better.
        config.resumption = Resumption::disabled();
        Arc::new(config)
    };
    CONFIG.get_or_init(build).clone()
}

fn tls_error(e: io::Error) -> CheckError {
    let text = match e.get_ref().and_then(|inner| inner.downcast_ref::<rustls::Error>()) {
        Some(rustls::Error::InvalidCertificate(why)) => format!("the server certificate failed verification ({why})"),
        Some(why) => format!("failed to negotiate with the server ({why})"),
        None => format!("the connection broke during the handshake ({e})"),
    };
    // Certificate errors quote names chosen by the server.
    CheckError::Tls(clean(&text, 200))
}

fn http_error(e: hyper::Error) -> CheckError {
    CheckError::Http(if e.is_parse() {
        "the server response does not look like HTTP".into()
    } else if e.is_incomplete_message() || e.is_canceled() || e.is_closed() {
        "the server closed the connection before finishing the response".into()
    } else {
        clean(&format!("the connection broke ({e})"), 200)
    })
}
