//! Host-side checks of the upstream proxies: liveness, latency, external IP
//! and optional IP reputation. Pure Rust and TLS, no external `curl`.

mod http;
mod pool;
mod reputation;
#[cfg(test)]
mod testing;

use std::{fmt, net::IpAddr, time::Duration};

use cage_net::socks::SocksError;
use url::Url;

pub use pool::{check_one, check_pool, external_ip};
pub use reputation::reputation;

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
    #[error("unexpected response: HTTP {0}")]
    Status(u16),
    #[error("failed to parse the response: {0}")]
    Body(String),
    #[error("no response within {} s", .0.as_secs_f32())]
    Timeout(Duration),
}

#[derive(Debug)]
pub struct Liveness {
    /// Position in the list given to [`check_pool`].
    pub index: usize,
    /// Time from the TCP connection to the proxy until the 204 answer.
    pub latency: Result<Duration, CheckError>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Grade {
    /// Only given by services that grade on their own.
    APlus,
    A,
    B,
    C,
    D,
    F,
}

impl fmt::Display for Grade {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::APlus => "A+",
            Self::A => "A",
            Self::B => "B",
            Self::C => "C",
            Self::D => "D",
            Self::F => "F",
        })
    }
}

/// Provider-independent summary. `None` means the provider did not say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IpReport {
    pub ip: IpAddr,
    pub asn: Option<u32>,
    pub org: Option<String>,
    pub country: Option<String>,
    pub city: Option<String>,
    /// What the network is used for in the words of the provider, for example
    /// `Datacenter IP`.
    pub usage: Option<String>,
    pub datacenter: Option<bool>,
    pub vpn: Option<bool>,
    pub proxy: Option<bool>,
    pub tor: Option<bool>,
    pub abuser: Option<bool>,
    /// Confirmed risks that have no field of their own or say more than
    /// `abuser` does, ready to print: `187 abuse reports`.
    pub findings: Vec<String>,
    /// 0 (clean) to 100, as reported by the provider.
    pub risk: Option<u8>,
    /// 0 (bad) to 100 (clean), as reported by the provider. The opposite
    /// direction of `risk`; services that rate one do not rate the other.
    pub purity: Option<u8>,
    pub grade: Grade,
}

impl IpReport {
    /// `false` when the provider said nothing the grade depends on. The grade
    /// is then the neutral `B` and is not a verdict about the address.
    pub fn has_signals(&self) -> bool {
        self.risk.is_some()
            || self.purity.is_some()
            || !self.findings.is_empty()
            || [self.datacenter, self.vpn, self.proxy, self.tor, self.abuser].iter().any(Option::is_some)
    }
}

/// Makes text from an untrusted server safe to print: one line, at most `max`
/// characters, no control characters and no invisible ones that reorder text.
fn clean(raw: &str, max: usize) -> String {
    let invisible = |c: char| {
        c.is_control()
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
    };
    let words: Vec<String> = raw
        .split_whitespace()
        .map(|word| word.chars().filter(|c| !invisible(*c)).collect::<String>())
        .filter(|word| !word.is_empty())
        .collect();
    let line = words.join(" ");
    match line.char_indices().nth(max) {
        Some((cut, _)) => format!("{}...", &line[..cut]),
        None => line,
    }
}
