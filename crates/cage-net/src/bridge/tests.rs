//! The real bridge between a raw client and fake servers on loopback.

use std::{
    future::Future,
    net::Ipv4Addr,
    sync::atomic::{AtomicUsize, Ordering::SeqCst},
};

use cage_core::{Route, config::Routing};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpSocket,
    sync::mpsc::UnboundedReceiver,
};

use super::*;

mod plain;

const LOCAL: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const LIMIT: Duration = Duration::from_secs(5);

struct Setup {
    default: Route,
    proxy: Option<String>,
    connect_timeout: Duration,
    direct: Direct,
}

impl Setup {
    /// `*.direct.test` always goes directly, `nas.local` through the proxy;
    /// everything else follows `default`.
    async fn start(self) -> Harness {
        let token = GateToken::random();
        let routing =
            Routing { default: self.default, proxy: vec!["nas.local".into()], direct: vec!["*.direct.test".into()] };
        let cfg = BridgeConfig {
            bind: LOCAL,
            port: 0,
            router: Router::new(&routing).unwrap(),
            proxy: self.proxy.map(|p| ProxyEndpoint::parse(&p).unwrap()),
            connect_timeout: self.connect_timeout,
            token: token.clone(),
        };
        let (sink, events) = EventSink::channel();
        Harness { bridge: start(cfg, sink, self.direct).await.unwrap(), token, events }
    }
}

/// The direct route with loopback allowed and every name leading to `ips`.
fn direct_to(ips: &[&str]) -> Setup {
    let ips: Vec<IpAddr> = ips.iter().map(|s| s.parse().unwrap()).collect();
    direct_with(move |_| Ok(ips.clone()))
}

fn direct_with(resolve: impl Fn(String) -> io::Result<Vec<IpAddr>> + Send + Sync + 'static) -> Setup {
    let direct = Direct {
        resolve: Box::new(move |name| {
            let found = resolve(name);
            Box::pin(async { found })
        }),
        filter: Ok,
        own: |_| Ok(None),
    };
    Setup { default: Route::Direct, proxy: None, connect_timeout: LIMIT, direct }
}

/// The proxy route; the direct one keeps its real filter and resolver.
fn proxied(proxy: impl Into<String>) -> Setup {
    Setup { default: Route::Proxy, proxy: Some(proxy.into()), connect_timeout: LIMIT, direct: Direct::new() }
}

struct Harness {
    bridge: RunningBridge,
    token: GateToken,
    events: UnboundedReceiver<Event>,
}

impl Harness {
    async fn client(&self) -> TcpStream {
        let mut s = TcpStream::connect(self.bridge.local_addr()).await.unwrap();
        s.write_all(&gate::preamble(&self.token)).await.unwrap();
        s
    }

    /// Sends a request on a new connection and returns it with the answer.
    async fn ask(&self, request: &str) -> (TcpStream, String) {
        let mut s = self.client().await;
        let answer = ask(&mut s, request).await;
        (s, answer)
    }

    async fn event(&mut self) -> Event {
        timeout(LIMIT, self.events.recv()).await.expect("an event in time").expect("an open sink")
    }

    /// Reads the records of one request and checks what they must share.
    async fn story(&mut self) -> Event {
        let start = self.event().await;
        assert_eq!(start.kind, Kind::Start);
        let mut last = self.event().await;
        if last.kind == Kind::Open {
            last = self.event().await;
        }
        assert!(matches!(last.kind, Kind::Close | Kind::Fail), "{last:?}");
        assert_eq!((start.id, start.route, &start.target), (last.id, last.route, &last.target));
        last
    }
}

/// Sends a request and reads one answer: the head and a `Content-Length` body.
async fn ask(s: &mut TcpStream, request: &str) -> String {
    s.write_all(request.as_bytes()).await.unwrap();
    read_message(s).await
}

async fn read_message(s: &mut TcpStream) -> String {
    let read = async {
        let mut text = Vec::new();
        while !text.ends_with(b"\r\n\r\n") {
            text.push(s.read_u8().await.expect("a complete head"));
        }
        let head = String::from_utf8(text.clone()).unwrap().to_lowercase();
        let len = head.split("content-length: ").nth(1).map_or(0, |l| l.lines().next().unwrap().parse().unwrap());
        let mut body = vec![0; len];
        s.read_exact(&mut body).await.unwrap();
        text.extend(body);
        String::from_utf8(text).unwrap()
    };
    timeout(LIMIT, read).await.expect("an answer in time")
}

/// Runs `handler` for every connection and returns the port.
async fn server<F: Future<Output = ()> + Send + 'static>(
    ip: &str,
    handler: impl Fn(TcpStream) -> F + Send + 'static,
) -> u16 {
    let l = TcpListener::bind((ip, 0)).await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((s, _)) = l.accept().await {
            tokio::spawn(handler(s));
        }
    });
    port
}

async fn echo(mut s: TcpStream) {
    let (mut r, mut w) = s.split();
    let _ = tokio::io::copy(&mut r, &mut w).await;
}

/// A SOCKS5 proxy that wants bob:hunter2, reports the raw destination of each
/// request and leads all of them to `origin`; without one it answers `code`.
async fn socks(origin: Option<u16>, code: u8) -> (String, UnboundedReceiver<Vec<u8>>) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let port = server("127.0.0.1", move |mut s| {
        let tx = tx.clone();
        async move {
            let mut buf = [0; 300];
            s.read_exact(&mut buf[..4]).await.unwrap();
            s.write_all(&[5, 2]).await.unwrap();
            s.read_exact(&mut buf[..13]).await.unwrap();
            assert_eq!(&buf[..13], b"\x01\x03bob\x07hunter2");
            s.write_all(&[1, 0]).await.unwrap();
            let n = s.read(&mut buf).await.unwrap();
            tx.send(buf[3..n].to_vec()).unwrap();
            s.write_all(&[5, code, 0, 1, 0, 0, 0, 0, 0, 0]).await.unwrap();
            if let Some(port) = origin {
                let mut o = TcpStream::connect((LOCAL, port)).await.unwrap();
                let _ = tokio::io::copy_bidirectional(&mut s, &mut o).await;
            }
        }
    })
    .await;
    (format!("socks5://bob:hunter2@127.0.0.1:{port}#de"), rx)
}

#[tokio::test]
async fn tunnels_through_the_proxy_without_resolving() {
    let (proxy, mut asked) = socks(Some(server("127.0.0.1", echo).await), 0).await;
    let mut h = proxied(proxy).start().await;
    let (mut s, answer) = h.ask("CONNECT Example.com.:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\n").await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert_eq!(asked.recv().await.unwrap(), b"\x03\x0bexample.com\x01\xbb");
    s.write_all(b"ping!").await.unwrap();
    let mut buf = [0; 5];
    s.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"ping!");
    drop(s);

    let events = [h.event().await, h.event().await, h.event().await];
    assert_eq!(events.each_ref().map(|e| e.kind), [Kind::Start, Kind::Open, Kind::Close]);
    for e in &events {
        assert_eq!((e.id, e.route, e.target.as_str()), (events[0].id, Some(Route::Proxy), "example.com:443"));
    }
    assert_eq!((events[2].up, events[2].down, &events[2].reason), (5, 5, &None));
}

#[tokio::test]
async fn proxy_gets_local_destinations_only_by_an_explicit_rule() {
    let (proxy, mut asked) = socks(Some(server("127.0.0.1", echo).await), 0).await;
    let mut h = proxied(proxy).start().await;
    for host in ["127.0.0.1", "[::1]", "192.168.1.1", "0xa9fea9fe", "localhost", "router", "tv.local"] {
        let (_, answer) = h.ask(&format!("CONNECT {host}:80 HTTP/1.1\r\n\r\n")).await;
        assert!(answer.starts_with("HTTP/1.1 403"), "{host}: {answer}");
        assert!(h.story().await.reason.unwrap().contains("routing.proxy"));
    }
    assert!(asked.try_recv().is_err(), "nothing was asked of the proxy");
    let (_, answer) = h.ask("CONNECT nas.local:80 HTTP/1.1\r\n\r\n").await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert_eq!(asked.recv().await.unwrap(), b"\x03\x09nas.local\x00\x50");
}

#[tokio::test]
async fn tunnels_directly_and_names_the_rule() {
    let port = server("127.0.0.1", echo).await;
    let mut h = direct_to(&["127.0.0.1"]).start().await;
    // Data sent before the answer belongs to the tunnel.
    let mut s = h.client().await;
    s.write_all(format!("CONNECT a.direct.test:{port} HTTP/1.1\r\n\r\nearly").as_bytes()).await.unwrap();
    assert!(read_message(&mut s).await.starts_with("HTTP/1.1 200"));
    let mut buf = [0; 5];
    s.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"early");
    drop(s);
    let end = h.story().await;
    assert_eq!((end.kind, end.route, end.rule.as_deref()), (Kind::Close, Some(Route::Direct), Some("*.direct.test")));
    assert_eq!((end.up, end.down), (5, 5));
}

#[tokio::test]
async fn half_closed_tunnel_still_delivers_the_answer() {
    let port = server("127.0.0.1", |mut s| async move {
        let mut got = Vec::new();
        s.read_to_end(&mut got).await.unwrap();
        s.write_all(format!("got {}", got.len()).as_bytes()).await.unwrap();
    })
    .await;
    let mut h = direct_to(&["127.0.0.1"]).start().await;
    let (mut s, _) = h.ask(&format!("CONNECT a.test:{port} HTTP/1.1\r\n\r\n")).await;
    s.write_all(&vec![7; 300_000]).await.unwrap();
    s.shutdown().await.unwrap();
    let mut answer = String::new();
    timeout(LIMIT, s.read_to_string(&mut answer)).await.unwrap().unwrap();
    assert_eq!(answer, "got 300000");
    let end = h.story().await;
    assert_eq!((end.kind, end.up, end.down), (Kind::Close, 300_000, 10));
}

#[tokio::test]
async fn reset_after_data_is_a_normal_close() {
    let port = server("127.0.0.1", |mut s| async move {
        s.write_all(b"bye").await.unwrap();
        s.read_u8().await.unwrap();
        s.set_zero_linger().unwrap();
    })
    .await;
    let mut h = direct_to(&["127.0.0.1"]).start().await;
    let (mut s, _) = h.ask(&format!("CONNECT a.test:{port} HTTP/1.1\r\n\r\n")).await;
    let mut buf = [0; 3];
    s.read_exact(&mut buf).await.unwrap();
    s.write_all(b"x").await.unwrap();
    let end = h.story().await;
    assert_eq!((end.kind, end.up, end.down), (Kind::Close, 1, 3), "{end:?}");
}

#[tokio::test]
async fn shutdown_closes_tunnels_and_releases_everything() {
    let port = server("127.0.0.1", echo).await;
    let mut h = direct_to(&["127.0.0.1"]).start().await;
    let addr = h.bridge.local_addr();
    let (mut s, _) = h.ask(&format!("CONNECT a.test:{port} HTTP/1.1\r\n\r\n")).await;
    s.write_all(b"data").await.unwrap();
    s.read_exact(&mut [0; 4]).await.unwrap();

    let begun = Instant::now();
    h.bridge.shutdown().await;
    assert!(begun.elapsed() < Duration::from_secs(1));
    let mut events = Vec::new();
    // Ends only when the last clone of the sink is gone.
    while let Some(e) = timeout(LIMIT, h.events.recv()).await.unwrap() {
        events.push(e);
    }
    assert_eq!(events.iter().map(|e| e.kind).collect::<Vec<_>>(), [Kind::Start, Kind::Open, Kind::Close]);
    assert_eq!((events[2].up, events[2].down), (4, 4));
    assert!(!matches!(s.read(&mut [0; 1]).await, Ok(n) if n > 0));
    TcpListener::bind(addr).await.expect("the port is free");
}

#[tokio::test]
async fn dropping_the_handle_stops_the_bridge() {
    let port = server("127.0.0.1", echo).await;
    let mut h = direct_to(&["127.0.0.1"]).start().await;
    let (mut s, _) = h.ask(&format!("CONNECT a.test:{port} HTTP/1.1\r\n\r\n")).await;
    drop(h.bridge);
    assert!(!matches!(timeout(LIMIT, s.read(&mut [0; 1])).await.unwrap(), Ok(n) if n > 0));
    while timeout(LIMIT, h.events.recv()).await.unwrap().is_some() {}
}

/// A loopback port that refuses connections.
struct Refusing {
    addr: SocketAddr,
    _held: Option<TcpSocket>,
}

/// The port stays bound but not listening, so nobody else can take it. macOS
/// silently ignores connections to such a port, there it has to be free.
fn refusing(port: u16) -> io::Result<Refusing> {
    let s = TcpSocket::new_v4()?;
    s.bind((LOCAL, port).into())?;
    Ok(Refusing { addr: s.local_addr()?, _held: (!cfg!(target_os = "macos")).then_some(s) })
}

/// The client may learn about the connection before the server task runs.
async fn wait_for_hit(hits: &AtomicUsize) {
    let hit = async {
        while hits.load(SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    };
    timeout(LIMIT, hit).await.expect("the server is contacted");
}

async fn counting(ip: &str) -> (u16, Arc<AtomicUsize>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let seen = hits.clone();
    let port = server(ip, move |s| {
        seen.fetch_add(1, SeqCst);
        echo(s)
    })
    .await;
    (port, hits)
}

#[tokio::test]
async fn a_probe_of_the_port_leaves_no_record() {
    let mut h = direct_to(&["127.0.0.1"]).start().await;
    drop(TcpStream::connect(h.bridge.local_addr()).await.unwrap());
    // A rejected token is recorded, so the first record proves the point.
    tokio::time::sleep(Duration::from_millis(50)).await;
    h.token = GateToken::random();
    let _s = h.client().await;
    assert_eq!(h.event().await.reason, Some(GateError::BadToken.to_string()));
}

#[tokio::test]
async fn wrong_token_gets_no_answer_and_one_record() {
    let mut h = direct_to(&["127.0.0.1"]).start().await;
    h.token = GateToken::random();
    for _ in 0..3 {
        let mut s = h.client().await;
        let _ = s.write_all(b"CONNECT a.test:443 HTTP/1.1\r\n\r\n").await;
        assert!(!matches!(timeout(LIMIT, s.read(&mut [0; 1])).await.unwrap(), Ok(n) if n > 0));
    }
    let e = h.event().await;
    assert_eq!((e.kind, e.target.as_str(), e.reason.as_deref()), (Kind::Fail, "", Some("invalid session token")));
    h.bridge.shutdown().await;
    assert_eq!(h.events.recv().await, None, "repeated refusals are not logged one by one");
}

#[tokio::test]
async fn failed_proxy_never_becomes_a_direct_connection() {
    let (origin, hits) = counting("127.0.0.1").await;
    let held = refusing(0).unwrap();
    let closed = held.addr;
    let (refusing, _asked) = socks(None, 4).await;
    for (proxy, why) in [
        (Some(format!("socks5://bob:hunter2@{closed}")), "no connection to the proxy: connection refused"),
        (Some(refusing), "proxy refused: host unreachable or name not found"),
        (None, "proxy is not configured"),
    ] {
        // Were there a fallback, this direct route would reach the origin.
        let mut h = Setup { default: Route::Proxy, proxy, ..direct_to(&["127.0.0.1"]) }.start().await;
        for request in ["CONNECT a.test:PORT HTTP/1.1\r\n\r\n", "GET http://a.test:PORT/ HTTP/1.1\r\nHost: a\r\n\r\n"] {
            let (_, answer) = h.ask(&request.replace("PORT", &origin.to_string())).await;
            assert!(answer.starts_with("HTTP/1.1 502"), "{answer}");
            assert!(answer.ends_with(&format!("cage: a.test:{origin}: {why}\n")), "{answer}");
            let end = h.story().await;
            assert_eq!((end.kind, end.route, end.reason.as_deref()), (Kind::Fail, Some(Route::Proxy), Some(why)));
            let shown = format!("{answer}{}", serde_json::to_string(&end).unwrap());
            for secret in ["bob", "hunter2", &closed.to_string()] {
                assert!(!shown.contains(secret), "{shown}");
            }
        }
    }
    assert_eq!(hits.load(SeqCst), 0);
}

#[tokio::test]
async fn private_destinations_are_refused() {
    let (port, hits) = counting("127.0.0.1").await;
    // The production filter; only the name lookup is replaced where needed.
    let intranet = direct_with(|_| Ok(vec!["10.0.0.1".parse().unwrap(), "127.0.0.1".parse().unwrap()])).direct.resolve;
    let real = Setup { direct: Direct::new(), ..direct_to(&[]) }.start().await;
    let named = Setup { direct: Direct { resolve: intranet, ..Direct::new() }, ..direct_to(&[]) }.start().await;
    for (mut h, hosts) in [
        (real, &["127.0.0.1", "localhost", "169.254.169.254", "[::1]", "[::ffff:127.0.0.1]", "0x7f.1"][..]),
        (named, &["intranet.test"][..]),
    ] {
        for host in hosts {
            for request in [
                format!("CONNECT {host}:{port} HTTP/1.1\r\n\r\n"),
                format!("GET http://{host}:{port}/ HTTP/1.1\r\nHost: public.test\r\n\r\n"),
            ] {
                let (_, answer) = h.ask(&request).await;
                assert!(answer.starts_with("HTTP/1.1 403"), "{host}: {answer}");
                let end = h.story().await;
                assert_eq!(end.kind, Kind::Fail);
                assert!(end.reason.as_deref().unwrap().contains("is blocked by the SSRF filter"), "{end:?}");
            }
        }
    }
    assert_eq!(hits.load(SeqCst), 0);
}

#[tokio::test]
async fn connects_to_the_address_that_was_checked() {
    let (port, hits) = counting("127.0.0.1").await;
    let lookups = Arc::new(AtomicUsize::new(0));
    let count = lookups.clone();
    // A rebinding server: a good address first, another one ever after.
    let answers = move |_| {
        let first = count.fetch_add(1, SeqCst) == 0;
        Ok(vec![if first { "127.0.0.1" } else { "127.0.0.2" }.parse().unwrap()])
    };
    let h = direct_with(answers).start().await;
    let (_s, answer) = h.ask(&format!("CONNECT a.test:{port} HTTP/1.1\r\n\r\n")).await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    wait_for_hit(&hits).await;
    assert_eq!((lookups.load(SeqCst), hits.load(SeqCst)), (1, 1));
}

#[tokio::test]
async fn falls_back_to_the_next_address() {
    let (port, hits, _refusing) = loop {
        let (port, hits) = counting("::1").await;
        if let Ok(s) = refusing(port) {
            break (port, hits, s);
        }
    };
    let h = direct_to(&["127.0.0.1", "::1"]).start().await;
    let (_s, answer) = h.ask(&format!("CONNECT a.test:{port} HTTP/1.1\r\n\r\n")).await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    wait_for_hit(&hits).await;
    assert_eq!(hits.load(SeqCst), 1);
}

#[tokio::test]
async fn failures_are_told_apart() {
    let held = refusing(0).unwrap();
    let closed = held.addr.port();
    let connect = format!("CONNECT a.test:{closed} HTTP/1.1\r\n\r\n");
    for (setup, status, why) in [
        (direct_to(&["127.0.0.1"]), 502, "connection refused"),
        (
            Setup { direct: Direct { filter: |_| Err(None), ..direct_to(&[]).direct }, ..direct_to(&[]) },
            502,
            "name not found",
        ),
        (direct_with(|_| Err(io::Error::other("no such host"))), 502, "name not found (no such host)"),
    ] {
        let mut h = setup.start().await;
        let (_, answer) = h.ask(&connect).await;
        assert!(answer.starts_with(&format!("HTTP/1.1 {status}")), "{answer}");
        assert_eq!(h.story().await.reason.as_deref(), Some(why));
    }
}

#[tokio::test]
async fn silence_ends_with_504() {
    let silent = server("127.0.0.1", |s| async move {
        std::future::pending::<()>().await;
        drop(s);
    })
    .await;
    let mut stuck = direct_to(&[]);
    stuck.direct.resolve = Box::new(|_| Box::pin(std::future::pending()));
    for (setup, why) in [
        (stuck, "server did not answer within 0.05 s"),
        (proxied(format!("127.0.0.1:{silent}")), "proxy did not answer within 0.05 s"),
    ] {
        let mut h = Setup { connect_timeout: Duration::from_millis(50), ..setup }.start().await;
        let (_, answer) = h.ask("CONNECT a.test:443 HTTP/1.1\r\n\r\n").await;
        assert!(answer.starts_with("HTTP/1.1 504"), "{answer}");
        assert_eq!(h.story().await.reason.as_deref(), Some(why));
    }
}

#[tokio::test]
async fn a_panic_stays_inside_its_connection() {
    let port = server("127.0.0.1", echo).await;
    let resolve = |name| if name == "bad.test" { panic!("expected by the test") } else { Ok(vec![LOCAL]) };
    let mut h = direct_with(resolve).start().await;
    let mut s = h.client().await;
    s.write_all(b"CONNECT bad.test:1 HTTP/1.1\r\n\r\n").await.unwrap();
    assert_eq!(h.story().await.kind, Kind::Fail);
    let (_s, answer) = h.ask(&format!("CONNECT a.test:{port} HTTP/1.1\r\n\r\n")).await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
}
