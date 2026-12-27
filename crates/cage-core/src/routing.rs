//! User-defined routing: which destinations use the upstream proxy and which
//! leave directly from the host. No domain is hard-coded here.
//!
//! Precedence, independent of the order in the config:
//! 1. an exact name beats any mask;
//! 2. a longer mask beats a shorter one;
//! 3. otherwise `routing.default` applies.

use std::{collections::HashMap, fmt};

use serde::{Deserialize, Serialize};

use crate::{config::Routing, target::Host};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Route {
    #[default]
    Proxy,
    Direct,
}

impl fmt::Display for Route {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Proxy => "PROXY",
            Self::Direct => "DIRECT",
        })
    }
}

/// `example.com` matches only itself, `*.example.com` matches any subdomain
/// but not `example.com`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Pattern {
    Exact(Host),
    Subdomains(String),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RuleError {
    #[error("empty rule")]
    Empty,
    #[error("`{0}`: give only a domain, without a scheme, port or path")]
    NotADomain(String),
    #[error("`{0}`: a mask is allowed only at the start, for example *.example.com")]
    BadMask(String),
    #[error("`{0}`: use routing.default for all traffic")]
    CatchAll(String),
    #[error("`{0}` is listed in both proxy and direct")]
    Conflict(String),
}

impl Pattern {
    pub fn parse(raw: &str) -> Result<Self, RuleError> {
        let s = raw.trim();
        if s.is_empty() {
            return Err(RuleError::Empty);
        }
        if s == "*" || s == "*." {
            return Err(RuleError::CatchAll(s.into()));
        }
        let (mask, name) = match s.strip_prefix("*.") {
            Some(rest) => (true, rest),
            None => (false, s),
        };
        if name.contains('*') {
            return Err(RuleError::BadMask(s.into()));
        }
        match (mask, Host::parse(name)) {
            (_, Err(_)) => Err(RuleError::NotADomain(s.into())),
            (false, Ok(host)) => Ok(Self::Exact(host)),
            (true, Ok(Host::Domain(d))) => Ok(Self::Subdomains(d)),
            (true, Ok(_)) => Err(RuleError::BadMask(s.into())),
        }
    }
}

impl fmt::Display for Pattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exact(h) => h.fmt(f),
            Self::Subdomains(d) => write!(f, "*.{d}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub route: Route,
    /// The pattern that matched, `None` when the default policy applied.
    pub rule: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Router {
    default: Route,
    exact: HashMap<Host, Route>,
    masks: HashMap<String, Route>,
}

impl Router {
    pub fn new(cfg: &Routing) -> Result<Self, RuleError> {
        let mut router = Self { default: cfg.default, exact: HashMap::new(), masks: HashMap::new() };
        for (route, rules) in [(Route::Proxy, &cfg.proxy), (Route::Direct, &cfg.direct)] {
            for raw in rules {
                let pattern = Pattern::parse(raw)?;
                let shown = pattern.to_string();
                let previous = match pattern {
                    Pattern::Exact(host) => router.exact.insert(host, route),
                    Pattern::Subdomains(name) => router.masks.insert(name, route),
                };
                if previous.is_some_and(|p| p != route) {
                    return Err(RuleError::Conflict(shown));
                }
            }
        }
        Ok(router)
    }

    /// Sends `host` through the proxy unless the user wrote a rule for it.
    /// Used for the IP check, which must measure the proxy route even when
    /// `default = "direct"`. Does nothing when no traffic uses the proxy.
    pub fn pin_to_proxy(&mut self, host: Host) {
        if self.uses_proxy() && self.decide(&host).rule.is_none() {
            self.exact.insert(host, Route::Proxy);
        }
    }

    pub fn decide(&self, host: &Host) -> Decision {
        if let Some(&route) = self.exact.get(host) {
            return Decision { route, rule: Some(host.to_string()) };
        }
        if let Host::Domain(name) = host {
            // Drop labels from the left: the first hit is the longest mask.
            let mut rest = name.as_str();
            while let Some((_, parent)) = rest.split_once('.') {
                if let Some(&route) = self.masks.get(parent) {
                    return Decision { route, rule: Some(format!("*.{parent}")) };
                }
                rest = parent;
            }
        }
        Decision { route: self.default, rule: None }
    }

    /// Whether any destination can end up on the proxy route.
    pub fn uses_proxy(&self) -> bool {
        self.default == Route::Proxy || self.exact.values().chain(self.masks.values()).any(|r| *r == Route::Proxy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn router(default: Route, proxy: &[&str], direct: &[&str]) -> Router {
        Router::new(&routing(default, proxy, direct)).unwrap()
    }

    fn routing(default: Route, proxy: &[&str], direct: &[&str]) -> Routing {
        let own = |v: &[&str]| v.iter().map(|s| s.to_string()).collect();
        Routing { default, proxy: own(proxy), direct: own(direct) }
    }

    fn route(r: &Router, host: &str) -> Route {
        r.decide(&Host::parse(host).unwrap()).route
    }

    #[test]
    fn default_policy_applies_without_rules() {
        assert_eq!(route(&router(Route::Proxy, &[], &[]), "a.com"), Route::Proxy);
        assert_eq!(route(&router(Route::Direct, &[], &[]), "a.com"), Route::Direct);
    }

    #[test]
    fn mask_covers_subdomains_only() {
        let r = router(Route::Proxy, &[], &["*.example.com"]);
        assert_eq!(route(&r, "a.example.com"), Route::Direct);
        assert_eq!(route(&r, "a.b.example.com"), Route::Direct);
        assert_eq!(route(&r, "example.com"), Route::Proxy);
        assert_eq!(route(&r, "evilexample.com"), Route::Proxy);
        assert_eq!(route(&r, "example.com.evil.net"), Route::Proxy);
    }

    #[test]
    fn most_specific_rule_wins() {
        let r = router(Route::Direct, &["*.example.com", "x.api.example.com"], &["*.api.example.com"]);
        assert_eq!(route(&r, "www.example.com"), Route::Proxy);
        assert_eq!(route(&r, "v1.api.example.com"), Route::Direct);
        assert_eq!(route(&r, "x.api.example.com"), Route::Proxy);
        assert_eq!(r.decide(&Host::parse("v1.api.example.com").unwrap()).rule.as_deref(), Some("*.api.example.com"));
    }

    #[test]
    fn matching_ignores_case_and_trailing_dot() {
        let r = router(Route::Proxy, &[], &["GitHub.COM", "*.Пример.рф"]);
        assert_eq!(route(&r, "github.com."), Route::Direct);
        assert_eq!(route(&r, "www.xn--e1afmkfd.xn--p1ai"), Route::Direct);
    }

    #[test]
    fn ip_literals_match_exactly() {
        let r = router(Route::Proxy, &[], &["1.1.1.1", "2606:4700::1"]);
        assert_eq!(route(&r, "1.1.1.1"), Route::Direct);
        assert_eq!(route(&r, "[2606:4700::1]"), Route::Direct);
        assert_eq!(route(&r, "1.1.1.2"), Route::Proxy);
    }

    #[test]
    fn pinning_respects_user_rules() {
        let host = |s: &str| Host::parse(s).unwrap();
        let mut r = router(Route::Direct, &["a.com"], &["*.b.com"]);
        r.pin_to_proxy(host("ip.net"));
        r.pin_to_proxy(host("ip.b.com"));
        assert_eq!((route(&r, "ip.net"), route(&r, "ip.b.com")), (Route::Proxy, Route::Direct));
        let mut r = router(Route::Direct, &[], &[]);
        r.pin_to_proxy(host("ip.net"));
        assert!(!r.uses_proxy());
    }

    #[test]
    fn rejects_bad_rules() {
        assert_eq!(Pattern::parse(" "), Err(RuleError::Empty));
        assert!(matches!(Pattern::parse("*"), Err(RuleError::CatchAll(_))));
        for bad in ["a.*.com", "*foo.com", "*.*.com", "*.1.1.1.1"] {
            assert!(matches!(Pattern::parse(bad), Err(RuleError::BadMask(_))), "{bad}");
        }
        for bad in ["https://a.com", "a.com:443", "a.com/x"] {
            assert!(matches!(Pattern::parse(bad), Err(RuleError::NotADomain(_))), "{bad}");
        }
    }

    #[test]
    fn same_rule_in_both_lists_is_an_error() {
        let bad = Router::new(&routing(Route::Proxy, &["a.com"], &["A.com."]));
        assert_eq!(bad.unwrap_err(), RuleError::Conflict("a.com".into()));
        // A repeated rule inside one list is harmless.
        assert!(Router::new(&routing(Route::Proxy, &["a.com", "a.com"], &[])).is_ok());
    }

    #[test]
    fn knows_when_a_proxy_is_needed() {
        assert!(router(Route::Proxy, &[], &["a.com"]).uses_proxy());
        assert!(router(Route::Direct, &["a.com"], &[]).uses_proxy());
        assert!(!router(Route::Direct, &[], &["a.com"]).uses_proxy());
    }
}
