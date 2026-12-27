//! The server as the gate sees it, with a fake clipboard behind it.

use std::{
    net::{Ipv4Addr, SocketAddr},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering::SeqCst},
        mpsc,
    },
    time::Duration,
};

use cage_clip::{ClipConfig, ClipError, ImageSource, RunningClipServer};
use cage_net::{Event, EventSink, GateToken, Kind, gate};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::mpsc::UnboundedReceiver,
    time::timeout,
};

type Reply = Result<Option<Vec<u8>>, ClipError>;

/// Answers with the result of a closure and counts simultaneous calls.
struct Fake<F> {
    reply: F,
    running: AtomicUsize,
    peak: AtomicUsize,
    calls: AtomicUsize,
}

impl<F: Fn() -> Reply> Fake<F> {
    fn new(reply: F) -> Arc<Self> {
        Arc::new(Self { reply, running: 0.into(), peak: 0.into(), calls: 0.into() })
    }
}

impl<F: Fn() -> Reply + Send + Sync + 'static> ImageSource for Fake<F> {
    fn read_png(&self, max_mb: u32) -> Reply {
        assert_eq!(max_mb, 32);
        self.calls.fetch_add(1, SeqCst);
        self.peak.fetch_max(self.running.fetch_add(1, SeqCst) + 1, SeqCst);
        let result = (self.reply)();
        self.running.fetch_sub(1, SeqCst);
        result
    }

    fn has_image(&self) -> Result<bool, ClipError> {
        self.calls.fetch_add(1, SeqCst);
        (self.reply)().map(|image| image.is_some())
    }
}

struct Setup {
    server: RunningClipServer,
    addr: SocketAddr,
    token: GateToken,
    events: UnboundedReceiver<Event>,
}

async fn serve(source: Arc<dyn ImageSource>) -> Setup {
    let (sink, events) = EventSink::channel();
    let token = GateToken::random();
    let cfg = ClipConfig { bind: Ipv4Addr::LOCALHOST.into(), port: 0, token: token.clone(), max_mb: 32 };
    let server = cage_clip::start(cfg, source, sink).await.unwrap();
    Setup { addr: server.local_addr(), server, token, events }
}

struct Answer {
    status: u16,
    head: String,
    body: Vec<u8>,
}

impl Answer {
    fn text(&self) -> &str {
        std::str::from_utf8(&self.body).unwrap()
    }
}

async fn send(addr: SocketAddr, token: &GateToken, method: &str, path: &str) -> TcpStream {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let mut data = gate::preamble(token);
    data.extend(format!("{method} {path} HTTP/1.1\r\nHost: gate:18081\r\n\r\n").bytes());
    stream.write_all(&data).await.unwrap();
    stream
}

async fn receive(mut stream: TcpStream) -> Answer {
    let mut raw = Vec::new();
    // The server closes the connection after the response.
    timeout(Duration::from_secs(20), stream.read_to_end(&mut raw)).await.unwrap().unwrap();
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n").expect("a response head");
    let head = String::from_utf8(raw[..end].to_vec()).unwrap().to_lowercase();
    Answer { status: head[9..12].parse().unwrap(), head, body: raw.split_off(end + 4) }
}

async fn request(setup: &Setup, method: &str, path: &str) -> Answer {
    receive(send(setup.addr, &setup.token, method, path).await).await
}

fn png(width: u32, height: u32, comment: Option<&str>) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_compression(png::Compression::NoCompression);
    if let Some(comment) = comment {
        encoder.add_text_chunk("Comment".into(), comment.into()).unwrap();
    }
    let pixels: Vec<u8> = (0..width * height * 4).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
    encoder.write_header().unwrap().write_image_data(&pixels).unwrap();
    out
}

/// Waits until the server dropped every event sink and returns what was logged.
async fn rest(mut events: UnboundedReceiver<Event>) -> Vec<Event> {
    let mut out = Vec::new();
    while let Some(event) = timeout(Duration::from_secs(2), events.recv()).await.expect("the server let go of the log")
    {
        out.push(event);
    }
    out
}

#[tokio::test]
async fn delivers_the_bare_picture_and_logs_it() {
    let clean = png(4, 4, None);
    let setup = serve(Fake::new(|| Ok(Some(png(4, 4, Some("private words")))))).await;

    let targets = request(&setup, "GET", "/targets").await;
    assert_eq!((targets.status, targets.text()), (200, "image/png\n"));

    for _ in 0..2 {
        let image = request(&setup, "GET", "/png").await;
        assert_eq!(image.status, 200);
        assert!(image.head.contains("content-type: image/png"), "{}", image.head);
        assert!(image.head.contains(&format!("content-length: {}", clean.len())), "{}", image.head);
        assert!(image.head.contains("cache-control: no-store"), "{}", image.head);
        assert_eq!(image.body, clean);
    }

    setup.server.shutdown().await;
    let events = rest(setup.events).await;
    // Looking at the formats is not a read and leaves no trace.
    assert_eq!(events.iter().map(|e| e.id).collect::<Vec<_>>(), [1, 2]);
    for e in events {
        assert_eq!((e.kind, e.down, e.up), (Kind::Clip, clean.len() as u64, 0));
        assert_eq!((e.target.as_str(), e.reason, e.route), ("", None, None));
    }
}

#[tokio::test]
async fn empty_clipboard_is_not_found_and_not_logged() {
    let setup = serve(Fake::new(|| Ok(None))).await;
    for path in ["/targets", "/png"] {
        let reply = request(&setup, "GET", path).await;
        assert_eq!((reply.status, reply.text()), (404, "no image in the clipboard\n"));
    }
    setup.server.shutdown().await;
    assert_eq!(rest(setup.events).await, []);
}

#[tokio::test]
async fn failures_have_a_status_and_a_reason_in_the_log() {
    type Case = (fn() -> Reply, u16, &'static str);
    let cases: [Case; 5] = [
        (|| Err(ClipError::TooLarge(32)), 413, "image is larger than the limit (32 MB)"),
        (|| Err(ClipError::Unavailable("busy".into())), 503, "clipboard is unavailable: busy"),
        (|| Err(ClipError::Unsupported), 503, "the clipboard is not supported on this OS"),
        (
            || Ok(Some(b"these words are not a picture".to_vec())),
            503,
            "clipboard is unavailable: it contains a corrupted PNG",
        ),
        (|| panic!("expected by the test"), 503, "clipboard is unavailable: an internal error interrupted the read"),
    ];
    for (reply, status, message) in cases {
        let setup = serve(Fake::new(reply)).await;
        let response = request(&setup, "GET", "/png").await;
        assert_eq!((response.status, response.text()), (status, format!("{message}\n").as_str()));
        assert!(response.head.contains("content-type: text/plain; charset=utf-8"), "{}", response.head);
        assert!(response.head.contains("cache-control: no-store"), "{}", response.head);

        setup.server.shutdown().await;
        let [event] = &rest(setup.events).await[..] else { panic!("one event for: {message}") };
        assert_eq!((event.kind, event.target.as_str()), (Kind::Fail, "clipboard"));
        assert_eq!((event.reason.as_deref(), event.down), (Some(message), 0));
    }
}

#[tokio::test]
async fn other_requests_never_touch_the_clipboard() {
    let source = Fake::new(|| Ok(Some(png(1, 1, None))));
    let setup = serve(source.clone()).await;
    for (method, path, status) in [
        ("GET", "/", 404),
        ("GET", "/png/", 404),
        ("GET", "/text", 404),
        ("POST", "/text", 404),
        ("POST", "/png", 405),
        ("PUT", "/png", 405),
        ("DELETE", "/targets", 405),
        ("HEAD", "/png", 405),
    ] {
        let reply = request(&setup, method, path).await;
        assert_eq!(reply.status, status, "{method} {path}");
        assert_eq!(reply.head.contains("allow: get"), status == 405, "{method} {path}");
    }
    assert_eq!(source.calls.load(SeqCst), 0);
    setup.server.shutdown().await;
    assert_eq!(rest(setup.events).await, []);
}

#[tokio::test]
async fn connection_without_the_token_is_closed_silently() {
    let source = Fake::new(|| Ok(Some(png(1, 1, None))));
    let setup = serve(source.clone()).await;

    let mut stream = send(setup.addr, &GateToken::random(), "GET", "/png").await;
    let mut raw = Vec::new();
    // The system may report the early close as a reset.
    let _ = timeout(Duration::from_secs(5), stream.read_to_end(&mut raw)).await.unwrap();
    assert!(raw.is_empty());

    let mut stream = TcpStream::connect(setup.addr).await.unwrap();
    stream.write_all(b"GET /png HTTP/1.1\r\nHost: localhost\r\n\r\n").await.unwrap();
    let _ = timeout(Duration::from_secs(5), stream.read_to_end(&mut raw)).await.unwrap();
    assert!(raw.is_empty());

    assert_eq!(source.calls.load(SeqCst), 0);
    setup.server.shutdown().await;
    assert_eq!(rest(setup.events).await, []);
}

#[tokio::test]
async fn large_picture_arrives_whole() {
    let picture = png(2200, 2200, None);
    assert!(picture.len() > 19_000_000);
    let copy = picture.clone();
    let mut setup = serve(Fake::new(move || Ok(Some(copy.clone())))).await;
    let reply = request(&setup, "GET", "/png").await;
    assert_eq!(reply.status, 200);
    assert!(reply.body == picture, "{} of {} bytes", reply.body.len(), picture.len());
    assert_eq!(setup.events.recv().await.unwrap().down, picture.len() as u64);
}

#[tokio::test]
async fn parallel_requests_take_turns() {
    let source = Fake::new(|| {
        std::thread::sleep(Duration::from_millis(50));
        Ok(Some(png(2, 2, None)))
    });
    let setup = serve(source.clone()).await;
    let (a, b) = tokio::join!(request(&setup, "GET", "/png"), request(&setup, "GET", "/png"));
    assert_eq!((a.status, b.status), (200, 200));
    assert_eq!((source.calls.load(SeqCst), source.peak.load(SeqCst)), (2, 1));
}

/// A source that is stuck until the returned sender is used or dropped.
fn stuck() -> (Arc<impl ImageSource>, mpsc::Sender<()>, tokio::sync::mpsc::UnboundedReceiver<()>, Arc<AtomicUsize>) {
    let (release, wait) = mpsc::channel::<()>();
    let (entered, started) = tokio::sync::mpsc::unbounded_channel();
    let wait = Mutex::new(wait);
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let source = Fake::new(move || {
        counter.fetch_add(1, SeqCst);
        entered.send(()).unwrap();
        let _ = wait.lock().unwrap().recv();
        Ok(Some(png(1, 1, None)))
    });
    (source, release, started, calls)
}

#[tokio::test]
async fn abandoned_request_keeps_its_turn() {
    let (source, release, mut started, calls) = stuck();
    let setup = serve(source).await;
    let first = send(setup.addr, &setup.token, "GET", "/png").await;
    started.recv().await.unwrap();
    drop(first);

    let second = send(setup.addr, &setup.token, "GET", "/png").await;
    assert!(timeout(Duration::from_millis(200), started.recv()).await.is_err(), "the first call still runs");
    drop(release);
    assert_eq!(receive(second).await.status, 200);
    assert_eq!(calls.load(SeqCst), 2);
}

#[tokio::test]
async fn shutdown_does_not_wait_for_a_stuck_clipboard() {
    let (source, release, mut started, _) = stuck();
    let setup = serve(source).await;
    let mut client = send(setup.addr, &setup.token, "GET", "/png").await;
    started.recv().await.unwrap();

    timeout(Duration::from_secs(2), setup.server.shutdown()).await.expect("stops in time");
    TcpListener::bind(setup.addr).await.expect("the port is free");
    assert_eq!(rest(setup.events).await, []);
    let mut raw = Vec::new();
    let _ = timeout(Duration::from_secs(2), client.read_to_end(&mut raw)).await.unwrap();
    assert!(raw.is_empty());
    drop(release);
}

#[tokio::test]
async fn dropping_the_handle_stops_the_server() {
    let setup = serve(Fake::new(|| Ok(None))).await;
    let _idle = TcpStream::connect(setup.addr).await.unwrap();
    drop(setup.server);
    // The log closes only after the listener and every connection are gone.
    assert_eq!(rest(setup.events).await, []);
    TcpListener::bind(setup.addr).await.expect("the port is free");
}
