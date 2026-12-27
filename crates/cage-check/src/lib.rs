//! Host-side checks of the upstream proxies: liveness, latency, external IP
//! and optional IP reputation. Pure Rust and TLS, no external `curl`.

mod pool;
mod reputation;

use std::{net::IpAddr, time::Duration};

use cage_core::{ProxyEndpoint, Secret, config::Provider};
use cage_net::socks::SocksError;
use url::Url;

#[derive(Debug, Clone)]
pub struct CheckOptions {
    /// Must answer 204.
    pub liveness_url: Url,
    /// Answers with the caller's IP, as plain text or JSON with an `ip` field.
    pub ip_check_url: Url,
    /// Limit for one whole request.
    pub timeout: Duration,
    pub concurrency: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum CheckError {
    #[error(transparent)]
    Socks(#[from] SocksError),
    #[error("TLS: {0}")]
    Tls(String),
    #[error("HTTP: {0}")]
    Http(String),
    #[error("неожиданный ответ: HTTP {0}")]
    Status(u16),
    #[error("ответ не удалось разобрать: {0}")]
    Body(String),
    #[error("нет ответа за {} с", .0.as_secs_f32())]
    Timeout(Duration),
}

#[derive(Debug)]
pub struct Liveness {
    /// Position in the list given to [`check_pool`].
    pub index: usize,
    /// Time from the TCP connection to the proxy until the 204 answer.
    pub latency: Result<Duration, CheckError>,
}

/// Checks every proxy in parallel. `on_result` is called as results arrive;
/// the returned list has live proxies first, fastest at the top.
pub async fn check_pool(
    _proxies: &[ProxyEndpoint],
    _opts: &CheckOptions,
    _on_result: impl FnMut(&Liveness),
) -> Vec<Liveness> {
    todo!()
}

/// Latency of a single proxy.
pub async fn check_one(_proxy: &ProxyEndpoint, _opts: &CheckOptions) -> Result<Duration, CheckError> {
    todo!()
}

/// External IP as seen through the proxy.
pub async fn external_ip(_proxy: &ProxyEndpoint, _opts: &CheckOptions) -> Result<IpAddr, CheckError> {
    todo!()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Grade {
    A,
    B,
    C,
    D,
    F,
}

/// Provider-independent summary. `None` means the provider did not say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IpReport {
    pub ip: IpAddr,
    pub asn: Option<u32>,
    pub org: Option<String>,
    pub country: Option<String>,
    pub city: Option<String>,
    pub datacenter: Option<bool>,
    pub vpn: Option<bool>,
    pub proxy: Option<bool>,
    pub tor: Option<bool>,
    pub abuser: Option<bool>,
    /// 0 (clean) to 100, as reported by the provider.
    pub risk: Option<u8>,
    pub grade: Grade,
}

/// Asks the provider about `ip`. The request itself travels through `proxy`,
/// so the provider never sees the user's own address next to it. Returns
/// `Ok(None)` for [`Provider::None`]. Errors never contain the key.
pub async fn reputation(
    _proxy: &ProxyEndpoint,
    _provider: Provider,
    _key: Option<&Secret>,
    _ip: IpAddr,
    _timeout: Duration,
) -> Result<Option<IpReport>, CheckError> {
    todo!()
}
