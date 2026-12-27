//! HTTP side of the bridge: one authenticated client connection.
//!
//! Everything a connection needs runs inside its own task, including the
//! tunnel after `CONNECT` and the upstream half of a plain request. Ending that
//! task therefore ends all of it, and the log records come out right.

use std::{
    convert::Infallible,
    fmt::Display,
    future::{Future, poll_fn},
    io,
    pin::{Pin, pin},
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    task::{Context, Poll, ready},
    time::Duration,
};

use bytes::Bytes;
use cage_core::{ProxyEndpoint, Route, Router, Target, ssrf};
use http_body_util::{Either, Full};
use hyper::{
    HeaderMap, Method, Request, Response, StatusCode, Uri, Version,
    body::{Body, Frame, Incoming, SizeHint},
    client,
    header::{self, HeaderName, HeaderValue},
    server,
    service::service_fn,
    upgrade::{self, OnUpgrade},
};
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::net::TcpStream;

use crate::{
    direct::{Direct, DirectError, io_text},
    events::EventSink,
    flow::{Counted, Flow, tunnel},
    socks::{self, SocksError},
};

/// Also closes keep-alive connections that stay idle.
const HEADER_TIMEOUT: Duration = Duration::from_secs(60);

type Reply = Response<Either<Full<Bytes>, Relay>>;

/// What all connections share.
pub(crate) struct Server {
    pub(crate) router: Router,
    pub(crate) proxy: Option<ProxyEndpoint>,
    pub(crate) connect_timeout: Duration,
    pub(crate) direct: Direct,
    pub(crate) events: EventSink,
    pub(crate) ids: AtomicU64,
}

/// An answer produced by the bridge itself instead of the destination.
struct Refusal(StatusCode, String);

/// A tunnel that starts when hyper has sent the 200 and let the socket go.
struct Pending {
    client: OnUpgrade,
    upstream: Counted<TcpStream>,
    flow: Flow,
}

impl Server {
    pub(crate) fn next_id(&self) -> u64 {
        self.ids.fetch_add(1, Relaxed)
    }

    pub(crate) async fn serve(&self, client: TcpStream) {
        let slot = Mutex::new(None);
        let service = service_fn(|req| async {
            let reply =
                if req.method() == Method::CONNECT { self.connect(req, &slot).await } else { self.forward(req).await };
            Ok::<_, Infallible>(reply.unwrap_or_else(refuse))
        });
        // Errors here mean the client went away or sent garbage, which hyper
        // has already answered.
        let _ = server::conn::http1::Builder::new()
            .timer(TokioTimer::new())
            .header_read_timeout(HEADER_TIMEOUT)
            .serve_connection(TokioIo::new(client), service)
            .with_upgrades()
            .await;
        let pending = slot.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(Pending { client, upstream, mut flow }) = pending
            && let Ok(client) = client.await
        {
            tunnel(TokioIo::new(client), upstream, &mut flow).await;
        }
    }

    async fn connect(&self, mut req: Request<Incoming>, slot: &Mutex<Option<Pending>>) -> Result<Reply, Refusal> {
        let authority = req.uri().authority().map_or("", |a| a.as_str());
        let target = Target::parse(authority, None).map_err(bad_request)?;
        let (upstream, flow) = self.open(&target).await?;
        let client = upgrade::on(&mut req);
        *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(Pending { client, upstream, flow });
        Ok(Response::new(Either::Left(Full::default())))
    }

    /// Connects by the route chosen for `target`. A failed proxy is final:
    /// there is no way from here to the direct route.
    async fn open(&self, target: &Target) -> Result<(Counted<TcpStream>, Flow), Refusal> {
        let decision = self.router.decide(&target.host);
        let route = decision.route;
        // A rule written for this very destination is the user's permission.
        let local = if decision.rule.is_none() { ssrf::check_unresolved(&target.host).err() } else { None };
        let mut flow = Flow::start(self.events.clone(), self.next_id(), target, decision);
        let connected = match (route, &self.proxy) {
            (Route::Direct, _) => self.direct.connect(target, self.connect_timeout).await.map_err(direct_failure),
            (Route::Proxy, _) if let Some(why) = local => Err(Refusal(
                StatusCode::FORBIDDEN,
                format!("{why}: only an explicit rule in routing.proxy opens it through the proxy"),
            )),
            (Route::Proxy, Some(p)) => socks::connect(p, target, self.connect_timeout).await.map_err(socks_failure),
            (Route::Proxy, None) => Err(Refusal(StatusCode::BAD_GATEWAY, "proxy is not configured".into())),
        };
        match connected {
            Ok(stream) => Ok((flow.open(stream), flow)),
            Err(Refusal(status, reason)) => {
                let answer = format!("{target}: {reason}");
                flow.fail(reason);
                Err(Refusal(status, answer))
            }
        }
    }
}

fn direct_failure(e: DirectError) -> Refusal {
    let status = match &e {
        DirectError::Blocked(..) => StatusCode::FORBIDDEN,
        DirectError::Timeout(_) => StatusCode::GATEWAY_TIMEOUT,
        DirectError::Connect(io) => io_status(io),
        DirectError::NotFound | DirectError::Resolve(_) => StatusCode::BAD_GATEWAY,
    };
    Refusal(status, e.to_string())
}

fn socks_failure(e: SocksError) -> Refusal {
    match &e {
        SocksError::Timeout(_) => Refusal(StatusCode::GATEWAY_TIMEOUT, e.to_string()),
        SocksError::Connect(io) => Refusal(io_status(io), format!("no connection to the proxy: {}", io_text(io))),
        SocksError::Io(io) => Refusal(io_status(io), format!("proxy dropped the connection: {}", io_text(io))),
        _ => Refusal(StatusCode::BAD_GATEWAY, e.to_string()),
    }
}

/// The OS may give up before `connect_timeout` does.
fn io_status(e: &io::Error) -> StatusCode {
    if e.kind() == io::ErrorKind::TimedOut { StatusCode::GATEWAY_TIMEOUT } else { StatusCode::BAD_GATEWAY }
}

fn bad_request(reason: impl Display) -> Refusal {
    Refusal(StatusCode::BAD_REQUEST, format!("invalid request: {reason}"))
}

fn refuse(Refusal(status, text): Refusal) -> Reply {
    let mut r = Response::new(Either::Left(Full::from(format!("cage: {text}\n"))));
    *r.status_mut() = status;
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
    r
}

type UpstreamConn = client::conn::http1::Connection<TokioIo<Counted<TcpStream>>, Incoming>;

impl Server {
    /// Forwards a plain `http://` request over a fresh upstream connection.
    async fn forward(&self, req: Request<Incoming>) -> Result<Reply, Refusal> {
        let (mut parts, body) = req.into_parts();
        let target = plain_target(&parts.uri).map_err(bad_request)?;
        strip_hop_by_hop(&mut parts.headers);
        let host = if target.port == 80 { target.host.to_string() } else { target.to_string() };
        parts.headers.insert(header::HOST, HeaderValue::try_from(host).map_err(bad_request)?);
        parts.uri = parts.uri.path_and_query().map_or_else(Uri::default, |p| Uri::from(p.clone()));
        parts.version = Version::HTTP_11;

        let (upstream, mut flow) = self.open(&target).await?;
        let answer = exchange(upstream, Request::from_parts(parts, body)).await;
        let (response, conn) = answer.map_err(|reason| {
            flow.fail(reason);
            Refusal(StatusCode::BAD_GATEWAY, format!("{target}: {reason}"))
        })?;
        let (mut parts, body) = response.into_parts();
        strip_hop_by_hop(&mut parts.headers);
        parts.version = Version::HTTP_11;
        Ok(Response::from_parts(parts, Either::Right(Relay { conn, body, flow })))
    }
}

/// Sends the request and waits for the response head. The connection comes
/// back too, because the body still has to be read through it.
async fn exchange(
    upstream: Counted<TcpStream>,
    req: Request<Incoming>,
) -> Result<(Response<Incoming>, Option<UpstreamConn>), &'static str> {
    let handshake = client::conn::http1::handshake(TokioIo::new(upstream)).await;
    let (mut sender, conn) = handshake.map_err(|_| "server closed the connection")?;
    let mut conn = Some(conn);
    let mut response = pin!(sender.send_request(req));
    let response = poll_fn(|cx| {
        drive(&mut conn, cx);
        response.as_mut().poll(cx)
    })
    .await
    .map_err(|e| {
        if e.is_parse() { "server sent an invalid response" } else { "server closed the connection without answering" }
    })?;
    // `Upgrade` was removed from the request, so nothing may be upgraded.
    if response.status() == StatusCode::SWITCHING_PROTOCOLS {
        return Err("server sent an invalid response");
    }
    Ok((response, conn))
}

/// Moves the upstream connection forward. Its errors also reach the response
/// future or the body, so they are not lost here.
fn drive(conn: &mut Option<UpstreamConn>, cx: &mut Context<'_>) {
    if conn.as_mut().is_some_and(|c| Pin::new(c).poll(cx).is_ready()) {
        *conn = None;
    }
}

/// Response body streamed from upstream; keeps the connection and the log
/// record alive exactly as long as the client reads.
pub(crate) struct Relay {
    conn: Option<UpstreamConn>,
    body: Incoming,
    flow: Flow,
}

impl Body for Relay {
    type Data = Bytes;
    type Error = hyper::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<hyper::Result<Frame<Bytes>>>> {
        let this = &mut *self;
        drive(&mut this.conn, cx);
        let frame = ready!(Pin::new(&mut this.body).poll_frame(cx));
        if matches!(frame, Some(Err(_))) {
            this.flow.fail("server cut the response short");
        }
        Poll::Ready(frame)
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

fn plain_target(uri: &Uri) -> Result<Target, String> {
    let Some(authority) = uri.authority() else {
        return Err("this is an HTTP proxy, it needs a full address such as http://host/path".into());
    };
    if uri.scheme_str() != Some("http") {
        return Err("only http:// and the CONNECT method are supported".into());
    }
    if authority.as_str().contains('@') {
        return Err("a username and password in the address are not supported".into());
    }
    Target::parse(authority.as_str(), Some(80)).map_err(|e| e.to_string())
}

/// Removes headers that describe one connection rather than the message
/// (RFC 9110, 7.6.1). `Transfer-Encoding` stays: hyper re-frames the body by it.
fn strip_hop_by_hop(headers: &mut HeaderMap) {
    let named = headers.get_all(header::CONNECTION).iter().flat_map(|v| v.as_bytes().split(|b| *b == b','));
    let named = named.filter_map(|name| HeaderName::from_bytes(name.trim_ascii()).ok());
    let proxy = headers.keys().filter(|name| name.as_str().starts_with("proxy-")).cloned();
    let fixed =
        [header::CONNECTION, HeaderName::from_static("keep-alive"), header::TE, header::TRAILER, header::UPGRADE];
    for name in named.chain(proxy).chain(fixed).collect::<Vec<_>>() {
        headers.remove(name);
    }
    // With both present the length is void (RFC 9112, 6.3).
    if headers.contains_key(header::TRANSFER_ENCODING) {
        headers.remove(header::CONTENT_LENGTH);
    }
}
