//! The `direct` route: connections that leave from the host itself.
//!
//! The name is resolved once and the connection goes to exactly the addresses
//! that passed the filter; resolving again would reopen DNS rebinding.

use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket},
    sync::Arc,
    time::Duration,
};

use cage_core::{
    Host, Target,
    ssrf::{self, Blocked},
};
use futures_util::future::BoxFuture;
use tokio::{
    net::{TcpStream, lookup_host},
    sync::Semaphore,
    time::{Instant, timeout_at},
};

/// The system resolver occupies a thread of tokio's blocking pool per lookup,
/// and an abandoned lookup keeps its thread. The cap leaves room for the other
/// users of the pool, such as the log writer.
const MAX_LOOKUPS: usize = 64;

#[derive(Debug, thiserror::Error)]
pub(crate) enum DirectError {
    #[error("имя не найдено")]
    NotFound,
    #[error("имя не найдено ({0})")]
    Resolve(io::Error),
    #[error("адрес {0} заблокирован SSRF-фильтром: {1}")]
    Blocked(IpAddr, String),
    #[error("сервер не ответил за {} с", .0.as_secs_f32())]
    Timeout(Duration),
    #[error("{}", io_text(.0))]
    Connect(io::Error),
}

/// Plain wording for the errors people actually meet.
pub(crate) fn io_text(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::ConnectionRefused => "соединение отклонено".into(),
        io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted => "соединение сброшено".into(),
        io::ErrorKind::HostUnreachable => "хост недоступен".into(),
        io::ErrorKind::NetworkUnreachable => "сеть недоступна".into(),
        io::ErrorKind::TimedOut => "сервер не ответил вовремя".into(),
        io::ErrorKind::UnexpectedEof => "соединение закрыто раньше времени".into(),
        _ => e.to_string(),
    }
}

type Lookup = BoxFuture<'static, io::Result<Vec<IpAddr>>>;
type Filtered = Result<Vec<IpAddr>, Option<(IpAddr, Blocked)>>;

/// The function fields are the seam for tests, whose servers live on loopback.
/// The type is private to the crate, so the filter cannot be turned off from
/// outside.
pub(crate) struct Direct {
    pub(crate) resolve: Box<dyn Fn(String) -> Lookup + Send + Sync>,
    pub(crate) filter: fn(Vec<IpAddr>) -> Filtered,
    /// Why a global address still leads to the host or its LAN, if it does.
    pub(crate) own: fn(IpAddr) -> io::Result<Option<&'static str>>,
}

impl Direct {
    pub(crate) fn new() -> Self {
        let slots = Arc::new(Semaphore::new(MAX_LOOKUPS));
        Self {
            resolve: Box::new(move |name| Box::pin(system_lookup(slots.clone(), name))),
            filter: |ips| ssrf::filter_resolved(ips),
            own: own_network,
        }
    }

    /// `limit` covers resolving and all connection attempts together.
    pub(crate) async fn connect(&self, target: &Target, limit: Duration) -> Result<TcpStream, DirectError> {
        let deadline = Instant::now() + limit;
        let found = match &target.host {
            Host::Domain(name) => timeout_at(deadline, (self.resolve)(name.clone()))
                .await
                .map_err(|_| DirectError::Timeout(limit))?
                .map_err(DirectError::Resolve)?,
            Host::V4(ip) => vec![(*ip).into()],
            Host::V6(ip) => vec![(*ip).into()],
        };
        // `::ffff:a.b.c.d` is the IPv4 address itself; the checks below compare
        // addresses and must see it as such.
        let found = found.iter().map(IpAddr::to_canonical).collect();
        let allowed = (self.filter)(found).map_err(|refused| match refused {
            Some((ip, why)) => DirectError::Blocked(ip, why.to_string()),
            None => DirectError::NotFound,
        })?;

        // The first failure is reported: it belongs to the preferred address,
        // while the last one is often just "no IPv6 here".
        let mut first = None;
        for (i, &ip) in allowed.iter().enumerate() {
            let left = deadline.saturating_duration_since(Instant::now());
            let share = left / (allowed.len() - i) as u32;
            match self.attempt(SocketAddr::new(ip, target.port), Instant::now() + share, limit).await {
                Ok(stream) => return Ok(stream),
                Err(e) => {
                    first.get_or_insert(e);
                }
            }
        }
        Err(first.unwrap_or(DirectError::NotFound))
    }

    async fn attempt(&self, addr: SocketAddr, until: Instant, limit: Duration) -> Result<TcpStream, DirectError> {
        if let Some(why) = (self.own)(addr.ip()).map_err(DirectError::Connect)? {
            return Err(DirectError::Blocked(addr.ip(), why.into()));
        }
        let stream = timeout_at(until, TcpStream::connect(addr))
            .await
            .map_err(|_| DirectError::Timeout(limit))?
            .map_err(DirectError::Connect)?;
        stream.set_nodelay(true).map_err(DirectError::Connect)?;
        Ok(stream)
    }
}

/// Runs in its own task so that the slot is held until the lookup really ends,
/// even when the caller has given up.
async fn system_lookup(slots: Arc<Semaphore>, name: String) -> io::Result<Vec<IpAddr>> {
    let slot = slots.acquire_owned().await.map_err(io::Error::other)?;
    let task = tokio::spawn(async move {
        let _slot = slot;
        Ok(lookup_host((name.as_str(), 0)).await?.map(|a| a.ip()).collect())
    });
    task.await.map_err(io::Error::other)?
}

/// A global address can still belong to the host, and with IPv6 every device
/// of the home LAN has one. The kernel is asked which local address it would
/// use to reach `ip`: a neighbour is reached from the same /64, the host itself
/// from the very same address.
fn own_network(ip: IpAddr) -> io::Result<Option<&'static str>> {
    let any: IpAddr = if ip.is_ipv4() { Ipv4Addr::UNSPECIFIED.into() } else { Ipv6Addr::UNSPECIFIED.into() };
    let probe = UdpSocket::bind((any, 0))?;
    // Connecting a UDP socket only picks a route, no packet is sent.
    probe.connect((ip, 9))?;
    Ok(same_network(ip, probe.local_addr()?.ip()))
}

fn same_network(ip: IpAddr, local: IpAddr) -> Option<&'static str> {
    match (ip, local) {
        _ if ip == local => Some("это адрес самого хоста"),
        (IpAddr::V6(a), IpAddr::V6(b)) if a.segments()[..4] == b.segments()[..4] => {
            Some("адрес из домашней сети хоста (та же подсеть IPv6 /64)")
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn recognises_the_host_and_its_ipv6_lan() {
        assert!(same_network(ip("93.184.216.34"), ip("93.184.216.34")).is_some());
        assert!(same_network(ip("2a00:1:2:3::9"), ip("2a00:1:2:3:aaaa::1")).is_some());
        assert!(same_network(ip("2a00:1:2:4::9"), ip("2a00:1:2:3::1")).is_none());
        // Neighbours in a public IPv4 subnet are ordinary internet hosts.
        assert!(same_network(ip("93.184.216.35"), ip("93.184.216.34")).is_none());
    }

    #[test]
    fn asks_the_kernel_for_the_local_address() {
        assert!(own_network(ip("127.0.0.1")).unwrap().is_some());
    }

    #[tokio::test]
    async fn own_address_is_refused_even_when_the_filter_allows_it() {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let direct = Direct { filter: Ok, ..Direct::new() };
        let target = Target::new(Host::V4(Ipv4Addr::LOCALHOST), server.local_addr().unwrap().port());
        let err = direct.connect(&target, Duration::from_secs(2)).await.unwrap_err();
        assert!(matches!(err, DirectError::Blocked(..)), "{err}");
    }
}
