//! Address filter for the `direct` route.
//!
//! A direct connection leaves from the host itself, so without a filter the
//! sandbox could reach the host's loopback services, the home LAN or a cloud
//! metadata endpoint. Only globally routable unicast addresses are allowed.
//! Callers must connect to the exact address that was checked (never resolve
//! the name again), otherwise DNS rebinding defeats the filter.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crate::target::Host;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Blocked {
    #[error("loopback address of the host")]
    Loopback,
    #[error("local network address")]
    Private,
    #[error("link-local address (including cloud metadata)")]
    LinkLocal,
    #[error("carrier-grade NAT address (100.64.0.0/10)")]
    SharedNat,
    #[error("multicast or broadcast address")]
    Multicast,
    #[error("special-purpose or reserved address")]
    Reserved,
    #[error("local network name")]
    LocalName,
}

/// `Ok(())` only for globally routable unicast addresses.
pub fn check(ip: IpAddr) -> Result<(), Blocked> {
    match ip {
        IpAddr::V4(ip) => check_v4(ip),
        IpAddr::V6(ip) => check_v6(ip),
    }
}

pub fn is_global(ip: IpAddr) -> bool {
    check(ip).is_ok()
}

/// For the `proxy` route, where names are not resolved here. A proxy client on
/// the user's own computer (Clash, v2ray) often sends local addresses straight
/// to the LAN, which would lead the sandbox around the filter. Refuses what
/// cannot be on the internet: local addresses and names that have no meaning
/// in public DNS.
pub fn check_unresolved(host: &Host) -> Result<(), Blocked> {
    let Host::Domain(name) = host else {
        return host.ip().map_or(Ok(()), check);
    };
    let zone = |z: &str| name.strip_suffix(z).is_some_and(|rest| rest.is_empty() || rest.ends_with('.'));
    if zone("localhost") {
        Err(Blocked::Loopback)
    } else if !name.contains('.') || ["local", "internal", "home.arpa"].into_iter().any(zone) {
        Err(Blocked::LocalName)
    } else {
        Ok(())
    }
}

fn check_v4(ip: Ipv4Addr) -> Result<(), Blocked> {
    match ip.octets() {
        [127, ..] => Err(Blocked::Loopback),
        [10, ..] | [172, 16..=31, ..] | [192, 168, ..] => Err(Blocked::Private),
        [169, 254, ..] => Err(Blocked::LinkLocal),
        [100, 64..=127, ..] => Err(Blocked::SharedNat),
        [224..=239, ..] | [255, 255, 255, 255] => Err(Blocked::Multicast),
        // "This network", IETF protocol assignments, documentation ranges,
        // the 6to4 relay, benchmarking and class E.
        [0, ..]
        | [192, 0, 0, _]
        | [192, 0, 2, _]
        | [192, 88, 99, _]
        | [198, 18..=19, ..]
        | [198, 51, 100, _]
        | [203, 0, 113, _]
        | [240..=255, ..] => Err(Blocked::Reserved),
        _ => Ok(()),
    }
}

fn check_v6(ip: Ipv6Addr) -> Result<(), Blocked> {
    if ip.is_loopback() {
        return Err(Blocked::Loopback);
    }
    if let Some(v4) = ip.to_ipv4_mapped() {
        return check_v4(v4);
    }
    let s = ip.segments();
    match s {
        // NAT64 (64:ff9b::/96) reaches whatever IPv4 address is embedded.
        [0x64, 0xff9b, 0, 0, 0, 0, hi, lo] => {
            let [a, b] = hi.to_be_bytes();
            let [c, d] = lo.to_be_bytes();
            check_v4(Ipv4Addr::new(a, b, c, d))
        }
        [0xfe80..=0xfebf, ..] => Err(Blocked::LinkLocal),
        // Unique local fc00::/7 and the deprecated site-local fec0::/10.
        [0xfc00..=0xfdff | 0xfec0..=0xfeff, ..] => Err(Blocked::Private),
        [0xff00..=0xffff, ..] => Err(Blocked::Multicast),
        // Inside 2000::/3: Teredo and other IETF assignments, documentation,
        // and 6to4, which can smuggle a private IPv4 address.
        [0x2001, 0..=0x01ff, ..] | [0x2001, 0x0db8, ..] | [0x2002, ..] | [0x3fff, 0..=0x0fff, ..] => {
            Err(Blocked::Reserved)
        }
        [0x2000..=0x3fff, ..] => Ok(()),
        _ => Err(Blocked::Reserved),
    }
}

/// Keeps the allowed addresses, IPv4 first, preserving resolver order inside
/// each family. When nothing is left, returns the reason of the first refusal
/// (`None` means the resolver returned no addresses at all).
pub fn filter_resolved(addrs: impl IntoIterator<Item = IpAddr>) -> Result<Vec<IpAddr>, Option<(IpAddr, Blocked)>> {
    let (mut v4, mut v6, mut first) = (Vec::new(), Vec::new(), None);
    for ip in addrs {
        match check(ip) {
            Ok(()) if ip.is_ipv4() => v4.push(ip),
            Ok(()) => v6.push(ip),
            Err(why) => {
                first.get_or_insert((ip, why));
            }
        }
    }
    v4.append(&mut v6);
    if v4.is_empty() { Err(first) } else { Ok(v4) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn blocks_everything_non_global() {
        use Blocked::*;
        for (addr, why) in [
            ("127.0.0.1", Loopback),
            ("127.255.255.254", Loopback),
            ("10.0.0.1", Private),
            ("172.16.0.1", Private),
            ("172.31.255.255", Private),
            ("192.168.1.1", Private),
            ("169.254.169.254", LinkLocal),
            ("100.64.0.1", SharedNat),
            ("100.127.255.255", SharedNat),
            ("224.0.0.1", Multicast),
            ("255.255.255.255", Multicast),
            ("0.0.0.0", Reserved),
            ("192.0.0.8", Reserved),
            ("192.0.2.1", Reserved),
            ("198.18.0.1", Reserved),
            ("198.51.100.7", Reserved),
            ("203.0.113.9", Reserved),
            ("240.0.0.1", Reserved),
            ("::1", Loopback),
            ("::", Reserved),
            ("fe80::1", LinkLocal),
            ("fc00::1", Private),
            ("fd12:3456::1", Private),
            ("fd00:ec2::254", Private),
            ("fec0::1", Private),
            ("ff02::1", Multicast),
            ("2001:db8::1", Reserved),
            ("2001::1", Reserved),
            ("3fff::1", Reserved),
        ] {
            assert_eq!(check(ip(addr)), Err(why), "{addr}");
        }
    }

    #[test]
    fn unwraps_embedded_ipv4() {
        assert_eq!(check(ip("::ffff:127.0.0.1")), Err(Blocked::Loopback));
        assert_eq!(check(ip("::ffff:169.254.169.254")), Err(Blocked::LinkLocal));
        assert_eq!(check(ip("64:ff9b::192.168.0.1")), Err(Blocked::Private));
        assert_eq!(check(ip("64:ff9b::8.8.8.8")), Ok(()));
        assert_eq!(check(ip("::ffff:8.8.8.8")), Ok(()));
        // 6to4 form of 127.0.0.1 and the deprecated IPv4-compatible form.
        assert!(check(ip("2002:7f00:1::1")).is_err());
        assert!(check(ip("::127.0.0.1")).is_err());
    }

    #[test]
    fn allows_public_addresses() {
        for addr in [
            "1.1.1.1",
            "8.8.8.8",
            "100.63.255.255",
            "100.128.0.1",
            "172.15.0.1",
            "172.32.0.1",
            "192.167.0.1",
            "198.17.0.1",
            "223.255.255.255",
            "2606:4700:4700::1111",
            "2001:4860:4860::8888",
            "2a00:1450::1",
        ] {
            assert_eq!(check(ip(addr)), Ok(()), "{addr}");
        }
    }

    #[test]
    fn refuses_local_destinations_without_resolving() {
        let check = |raw: &str| check_unresolved(&Host::parse(raw).unwrap());
        for (raw, why) in [
            ("127.1", Blocked::Loopback),
            ("[::1]", Blocked::Loopback),
            ("192.168.1.1", Blocked::Private),
            ("169.254.169.254", Blocked::LinkLocal),
            ("LocalHost.", Blocked::Loopback),
            ("app.localhost", Blocked::Loopback),
            ("router", Blocked::LocalName),
            ("nas.local", Blocked::LocalName),
            ("host.docker.internal", Blocked::LocalName),
            ("nas.home.arpa", Blocked::LocalName),
        ] {
            assert_eq!(check(raw), Err(why), "{raw}");
        }
        for raw in ["1.1.1.1", "example.com", "notlocal.com", "local.example.com", "mylocalhost.net"] {
            assert_eq!(check(raw), Ok(()), "{raw}");
        }
    }

    #[test]
    fn prefers_ipv4_and_drops_blocked() {
        let got = filter_resolved(["2606:4700::1", "10.0.0.1", "1.1.1.1", "8.8.8.8"].map(ip)).unwrap();
        assert_eq!(got, ["1.1.1.1", "8.8.8.8", "2606:4700::1"].map(ip));
        assert_eq!(filter_resolved([ip("127.0.0.1")]), Err(Some((ip("127.0.0.1"), Blocked::Loopback))));
        assert_eq!(filter_resolved([]), Err(None));
    }
}
