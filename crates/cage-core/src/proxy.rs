//! SOCKS5 endpoint parsing. Accepted spellings, one per line:
//!
//! ```text
//! socks5://user:pass@host:1080#label     (also socks5h://)
//! user:pass@host:1080
//! host:1080:user:pass
//! host:1080
//! ```
//!
//! Errors never quote the offending line, because it may contain a password.

use std::fmt;

use sha2::{Digest, Sha256};

use crate::{
    secret::Secret,
    target::{Target, TargetError},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credentials {
    pub user: Secret,
    pub pass: Secret,
}

#[derive(Clone, PartialEq, Eq)]
pub struct ProxyEndpoint {
    pub addr: Target,
    pub auth: Option<Credentials>,
    pub label: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ProxyError {
    #[error("only SOCKS5 is supported (the socks5:// and socks5h:// schemes)")]
    Scheme,
    #[error("proxy address: {0}")]
    Address(#[from] TargetError),
    #[error("incomplete credentials: both a username and a password are needed")]
    Credentials,
    #[error("a SOCKS5 username or password cannot be longer than 255 bytes")]
    CredentialsTooLong,
    #[error("invalid percent sequence in the username or password")]
    PercentEncoding,
    #[error("line format not recognized")]
    Format,
}

impl ProxyEndpoint {
    pub fn parse(raw: &str) -> Result<Self, ProxyError> {
        let raw = raw.trim();
        let (scheme, rest) = match raw.split_once("://") {
            Some((s, r)) => (Some(s.to_ascii_lowercase()), r),
            None => (None, raw),
        };
        if !matches!(scheme.as_deref(), None | Some("socks5" | "socks5h")) {
            return Err(ProxyError::Scheme);
        }
        // Without a scheme `#` could belong to a password in
        // `host:port:user:pass`, so there a label must follow whitespace.
        let (body, label) = match scheme {
            Some(_) => match rest.rsplit_once('#') {
                Some((b, l)) => (b, Some(l)),
                None => (rest, None),
            },
            None => match rest.split_once(char::is_whitespace) {
                Some((b, l)) => (b, Some(l.trim_start().strip_prefix('#').ok_or(ProxyError::Format)?)),
                None => (rest, None),
            },
        };
        let body = body.trim().trim_end_matches('/');
        let label = label.map(clean_label).filter(|l| !l.is_empty());

        let (addr, auth) = if let Some((userinfo, addr)) = body.rsplit_once('@') {
            let (user, pass) = userinfo.split_once(':').ok_or(ProxyError::Credentials)?;
            // Only the URL form is percent-encoded.
            let auth = if scheme.is_some() {
                credentials(&percent_decode(user)?, &percent_decode(pass)?)?
            } else {
                credentials(user, pass)?
            };
            (Target::parse(addr, None)?, Some(auth))
        } else if scheme.is_none() && !body.starts_with('[') && body.matches(':').count() >= 3 {
            let mut parts = body.splitn(4, ':');
            let (host, port) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
            let (user, pass) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
            (Target::parse(&format!("{host}:{port}"), None)?, Some(credentials(user, pass)?))
        } else {
            (Target::parse(body, None)?, None)
        };
        Ok(Self { addr, auth, label })
    }

    /// Stable identifier used to remember the last proxy without storing its
    /// address or credentials.
    pub fn fingerprint(&self) -> String {
        let mut h = Sha256::new();
        h.update(self.addr.to_string());
        if let Some(a) = &self.auth {
            for part in [&a.user, &a.pass] {
                h.update([0]);
                h.update(part.expose());
            }
        }
        h.finalize().iter().take(12).map(|b| format!("{b:02x}")).collect()
    }
}

/// Shows label and address, never credentials.
impl fmt::Display for ProxyEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.label {
            Some(l) => write!(f, "{l} ({})", self.addr),
            None => self.addr.fmt(f),
        }
    }
}

impl fmt::Debug for ProxyEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ProxyEndpoint({self}, auth: {})", self.auth.is_some())
    }
}

fn credentials(user: &str, pass: &str) -> Result<Credentials, ProxyError> {
    if user.is_empty() || pass.is_empty() {
        return Err(ProxyError::Credentials);
    }
    if user.len() > 255 || pass.len() > 255 {
        return Err(ProxyError::CredentialsTooLong);
    }
    Ok(Credentials { user: Secret::new(user), pass: Secret::new(pass) })
}

/// Labels are printed to the terminal, so control characters are dropped.
fn clean_label(raw: &str) -> String {
    raw.trim().chars().filter(|c| !c.is_control()).take(40).collect()
}

fn percent_decode(raw: &str) -> Result<String, ProxyError> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = bytes.get(i + 1..i + 3).ok_or(ProxyError::PercentEncoding)?;
            let digit = |b: u8| (b as char).to_digit(16).ok_or(ProxyError::PercentEncoding);
            out.push((digit(hex[0])? * 16 + digit(hex[1])?) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| ProxyError::PercentEncoding)
}

#[derive(Debug, Default)]
pub struct ProxyList {
    pub proxies: Vec<ProxyEndpoint>,
    /// 1-based line numbers with the reason each line was skipped.
    pub errors: Vec<(usize, ProxyError)>,
}

/// Parses a whole list. Blank lines and lines starting with `#` are ignored,
/// duplicates are dropped, bad lines are reported without their content.
pub fn parse_list(text: &str) -> ProxyList {
    let mut list = ProxyList::default();
    for (i, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        match ProxyEndpoint::parse(line) {
            Ok(p) if list.proxies.iter().any(|q| q.addr == p.addr && q.auth == p.auth) => {}
            Ok(p) => list.proxies.push(p),
            Err(e) => list.errors.push((i + 1, e)),
        }
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    fn creds(p: &ProxyEndpoint) -> Option<(&str, &str)> {
        p.auth.as_ref().map(|a| (a.user.expose(), a.pass.expose()))
    }

    #[test]
    fn accepts_common_spellings() {
        for raw in
            ["socks5://bob:pw@h.net:1080", "SOCKS5H://bob:pw@h.net:1080/", "bob:pw@h.net:1080", "h.net:1080:bob:pw"]
        {
            let p = ProxyEndpoint::parse(raw).unwrap();
            assert_eq!(p.addr.to_string(), "h.net:1080", "{raw}");
            assert_eq!(creds(&p), Some(("bob", "pw")), "{raw}");
        }
        assert_eq!(creds(&ProxyEndpoint::parse("1.2.3.4:1080").unwrap()), None);
        assert_eq!(ProxyEndpoint::parse("socks5://[2a00::1]:1080").unwrap().addr.to_string(), "[2a00::1]:1080");
    }

    #[test]
    fn decodes_only_url_credentials() {
        let p = ProxyEndpoint::parse("socks5://u%40x:p%3A%23@h:1").unwrap();
        assert_eq!(creds(&p), Some(("u@x", "p:#")));
        let p = ProxyEndpoint::parse("h:1:u:p%3A#:x").unwrap();
        assert_eq!(creds(&p), Some(("u", "p%3A#:x")));
        assert_eq!(ProxyEndpoint::parse("socks5://u:%zz@h:1"), Err(ProxyError::PercentEncoding));
        assert_eq!(ProxyEndpoint::parse("socks5://u:%4@h:1"), Err(ProxyError::PercentEncoding));
    }

    #[test]
    fn password_may_contain_at_sign() {
        assert_eq!(creds(&ProxyEndpoint::parse("u:p@ss@h:1").unwrap()), Some(("u", "p@ss")));
    }

    #[test]
    fn labels() {
        assert_eq!(ProxyEndpoint::parse("socks5://h:1#de-1").unwrap().to_string(), "de-1 (h:1)");
        assert_eq!(ProxyEndpoint::parse("h:1 # de 2").unwrap().label.as_deref(), Some("de 2"));
        assert_eq!(ProxyEndpoint::parse("h:1#\u{1b}[31m").ok().and_then(|p| p.label), None);
        assert_eq!(ProxyEndpoint::parse("socks5://h:1#a\u{1b}[2Jb").unwrap().label.as_deref(), Some("a[2Jb"));
    }

    #[test]
    fn rejects_bad_input() {
        assert_eq!(ProxyEndpoint::parse("http://h:1"), Err(ProxyError::Scheme));
        assert_eq!(ProxyEndpoint::parse("socks4://h:1"), Err(ProxyError::Scheme));
        assert_eq!(ProxyEndpoint::parse("h"), Err(ProxyError::Address(TargetError::MissingPort)));
        assert_eq!(ProxyEndpoint::parse("u@h:1"), Err(ProxyError::Credentials));
        assert_eq!(ProxyEndpoint::parse("h:1:u:"), Err(ProxyError::Credentials));
        let long = "x".repeat(256);
        assert_eq!(ProxyEndpoint::parse(&format!("u:{long}@h:1")), Err(ProxyError::CredentialsTooLong));
    }

    #[test]
    fn formatting_hides_credentials() {
        let p = ProxyEndpoint::parse("socks5://bob:hunter2@h:1#x").unwrap();
        let shown = format!("{p} {p:?} {:?}", p.auth);
        assert!(!shown.contains("hunter2") && !shown.contains("bob"), "{shown}");
    }

    #[test]
    fn list_reports_line_numbers_without_content() {
        let list = parse_list("\u{feff}# mine\n\nh:1\r\nh:1\nhttp://bob:hunter2@h:1\nh:2:u:p\n");
        assert_eq!(list.proxies.len(), 2);
        assert_eq!(list.errors, [(5, ProxyError::Scheme)]);
    }

    #[test]
    fn fingerprint_depends_on_credentials_not_label() {
        let fp = |s: &str| ProxyEndpoint::parse(s).unwrap().fingerprint();
        assert_eq!(fp("socks5://u:p@h:1#a"), fp("h:1:u:p"));
        assert_ne!(fp("h:1:u:p"), fp("h:1:u:q"));
        assert_ne!(fp("h:1:u:p"), fp("h:1"));
    }
}
