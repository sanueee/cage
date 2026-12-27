//! Normalised network destinations.
//!
//! Every host that enters the program goes through [`Host::parse`], so
//! `EXAMPLE.com.`, `0x7f.1` or `2130706433` cannot slip past routing rules or
//! the SSRF filter under an alternative spelling.

use std::{
    fmt,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Host {
    /// Lowercase ASCII (punycode) name without a trailing dot.
    Domain(String),
    V4(Ipv4Addr),
    V6(Ipv6Addr),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TargetError {
    #[error("пустое имя хоста")]
    EmptyHost,
    #[error("некорректное имя хоста")]
    InvalidHost,
    #[error("не указан порт")]
    MissingPort,
    #[error("некорректный порт (нужно число от 1 до 65535)")]
    InvalidPort,
}

impl Host {
    pub fn parse(raw: &str) -> Result<Self, TargetError> {
        let raw = raw.trim();
        let raw = raw.strip_suffix('.').unwrap_or(raw);
        if raw.is_empty() {
            return Err(TargetError::EmptyHost);
        }
        // A bare IPv6 literal is accepted with or without brackets.
        if let Ok(v6) = raw.parse::<Ipv6Addr>() {
            return Ok(Self::V6(v6));
        }
        match url::Host::parse(raw).map_err(|_| TargetError::InvalidHost)? {
            url::Host::Domain(d) => {
                let d = d.trim_end_matches('.');
                if d.is_empty() || d.len() > 253 || d.split('.').any(|l| l.is_empty() || l.len() > 63) {
                    return Err(TargetError::InvalidHost);
                }
                Ok(Self::Domain(d.to_owned()))
            }
            url::Host::Ipv4(ip) => Ok(Self::V4(ip)),
            url::Host::Ipv6(ip) => Ok(Self::V6(ip)),
        }
    }

    pub fn ip(&self) -> Option<IpAddr> {
        match self {
            Self::Domain(_) => None,
            Self::V4(ip) => Some((*ip).into()),
            Self::V6(ip) => Some((*ip).into()),
        }
    }
}

impl From<IpAddr> for Host {
    fn from(ip: IpAddr) -> Self {
        match ip {
            IpAddr::V4(ip) => Self::V4(ip),
            IpAddr::V6(ip) => Self::V6(ip),
        }
    }
}

impl fmt::Display for Host {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Domain(d) => f.write_str(d),
            Self::V4(ip) => ip.fmt(f),
            Self::V6(ip) => write!(f, "[{ip}]"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Target {
    pub host: Host,
    pub port: u16,
}

impl Target {
    pub fn new(host: Host, port: u16) -> Self {
        Self { host, port }
    }

    /// Parses `host:port`, `[v6]:port`; `default_port` is used when the port
    /// is absent.
    pub fn parse(raw: &str, default_port: Option<u16>) -> Result<Self, TargetError> {
        let raw = raw.trim();
        let (host, port) = if let Some(rest) = raw.strip_prefix('[') {
            let (v6, tail) = rest.split_once(']').ok_or(TargetError::InvalidHost)?;
            let v6 = v6.parse::<Ipv6Addr>().map_err(|_| TargetError::InvalidHost)?;
            let port = match tail {
                "" => None,
                t => Some(t.strip_prefix(':').ok_or(TargetError::InvalidPort)?),
            };
            (Host::V6(v6), port)
        } else {
            match raw.split_once(':') {
                Some((_, p)) if p.contains(':') => return Err(TargetError::InvalidHost),
                Some((h, p)) => (Host::parse(h)?, Some(p)),
                None => (Host::parse(raw)?, None),
            }
        };
        let port = match port {
            Some(p) => parse_port(p)?,
            None => default_port.ok_or(TargetError::MissingPort)?,
        };
        Ok(Self { host, port })
    }
}

/// Strict port parser: digits only, 1..=65535 (`"+80"` is rejected).
pub fn parse_port(raw: &str) -> Result<u16, TargetError> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(TargetError::InvalidPort);
    }
    match raw.parse::<u16>() {
        Ok(p) if p != 0 => Ok(p),
        _ => Err(TargetError::InvalidPort),
    }
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.host, self.port)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalises_domains() {
        assert_eq!(Host::parse("EXAMPLE.Com."), Ok(Host::Domain("example.com".into())));
        assert_eq!(Host::parse("пример.рф"), Ok(Host::Domain("xn--e1afmkfd.xn--p1ai".into())));
    }

    #[test]
    fn unusual_ipv4_spellings_become_addresses() {
        let lo = Host::V4(Ipv4Addr::LOCALHOST);
        for raw in ["127.0.0.1", "127.1", "0x7f.1", "2130706433", "0177.0.0.1", "127.0.0.1."] {
            assert_eq!(Host::parse(raw).as_ref(), Ok(&lo), "{raw}");
        }
    }

    #[test]
    fn rejects_garbage() {
        for raw in ["", ".", " ", "a b", "a..b", "a/b", "user@host"] {
            assert!(Host::parse(raw).is_err(), "{raw:?}");
        }
    }

    #[test]
    fn parses_authority() {
        assert_eq!(Target::parse("example.com:443", None).unwrap().to_string(), "example.com:443");
        assert_eq!(Target::parse("[::1]:80", None).unwrap().to_string(), "[::1]:80");
        assert_eq!(Target::parse("example.com", Some(80)).unwrap().port, 80);
        assert_eq!(Target::parse("example.com", None), Err(TargetError::MissingPort));
        for raw in ["h:0", "h:65536", "h:+1", "h:", "::1:80", "[::1]80", "[::1"] {
            assert!(Target::parse(raw, None).is_err(), "{raw}");
        }
    }
}
