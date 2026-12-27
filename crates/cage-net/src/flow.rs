//! One proxied request or tunnel: its log records, byte counters and copying.

use std::{
    io,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    task::{Context, Poll, ready},
    time::Instant,
};

use cage_core::{Target, routing::Decision};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf, split};

use crate::{
    direct::io_text,
    events::{Event, EventSink, Kind},
};

const BUFFER: usize = 64 * 1024;

#[derive(Default)]
struct Counters {
    up: AtomicU64,
    down: AtomicU64,
}

/// Log records of one request. The final one is written on drop, so it appears
/// exactly once however the request ends: normally, by an error, a panic or
/// the shutdown of the bridge.
pub(crate) struct Flow {
    sink: EventSink,
    id: u64,
    target: String,
    decision: Decision,
    started: Instant,
    counters: Arc<Counters>,
    opened: bool,
    failure: Option<String>,
}

impl Flow {
    pub(crate) fn start(sink: EventSink, id: u64, target: &Target, decision: Decision) -> Self {
        let flow = Self {
            sink,
            id,
            target: target.to_string(),
            decision,
            started: Instant::now(),
            counters: Arc::default(),
            opened: false,
            failure: None,
        };
        flow.emit(Kind::Start, None);
        flow
    }

    /// Records the connection and starts counting its traffic.
    pub(crate) fn open<S>(&mut self, stream: S) -> Counted<S> {
        self.opened = true;
        self.emit(Kind::Open, None);
        Counted { stream, counters: self.counters.clone() }
    }

    /// Makes the final record a `FAIL`.
    pub(crate) fn fail(&mut self, reason: impl Into<String>) {
        self.failure = Some(reason.into());
    }

    fn emit(&self, kind: Kind, reason: Option<String>) {
        let mut e = Event::new(self.id, kind);
        e.route = Some(self.decision.route);
        e.target = self.target.clone();
        e.rule = self.decision.rule.clone();
        e.up = self.counters.up.load(Relaxed);
        e.down = self.counters.down.load(Relaxed);
        e.ms = self.started.elapsed().as_millis() as u64;
        e.reason = reason;
        self.sink.emit(e);
    }
}

impl Drop for Flow {
    fn drop(&mut self) {
        match self.failure.take() {
            None if self.opened => self.emit(Kind::Close, None),
            None => self.emit(Kind::Fail, Some("прервано раньше, чем установилось соединение".into())),
            reason => self.emit(Kind::Fail, reason),
        }
    }
}

/// The upstream connection. Counting here covers tunnels and plain requests
/// alike and gives the traffic that really passed through the route.
pub(crate) struct Counted<S> {
    stream: S,
    counters: Arc<Counters>,
}

impl<S: AsyncRead + Unpin> AsyncRead for Counted<S> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        ready!(Pin::new(&mut self.stream).poll_read(cx, buf))?;
        self.counters.down.fetch_add((buf.filled().len() - before) as u64, Relaxed);
        Poll::Ready(Ok(()))
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Counted<S> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        let n = ready!(Pin::new(&mut self.stream).poll_write(cx, buf))?;
        self.counters.up.fetch_add(n as u64, Relaxed);
        Poll::Ready(Ok(n))
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let n = ready!(Pin::new(&mut self.stream).poll_write_vectored(cx, bufs))?;
        self.counters.up.fetch_add(n as u64, Relaxed);
        Poll::Ready(Ok(n))
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

/// Copies both ways until both sides have finished or one of them is gone.
/// The outcome goes to `flow`, whose final record follows on drop.
pub(crate) async fn tunnel<C, S>(client: C, server: Counted<S>, flow: &mut Flow)
where
    C: AsyncRead + AsyncWrite,
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (client_rx, client_tx) = split(client);
    let (server_rx, server_tx) = split(server);
    let Err(e) = tokio::try_join!(pump(client_rx, server_tx), pump(server_rx, client_tx)) else { return };

    use io::ErrorKind::{BrokenPipe, ConnectionAborted, ConnectionReset, NotConnected};
    let reset = matches!(e.kind(), BrokenPipe | ConnectionAborted | ConnectionReset | NotConnected);
    let exchanged = flow.counters.up.load(Relaxed) + flow.counters.down.load(Relaxed) > 0;
    // Many programs drop a connection they no longer need with a reset.
    if !(reset && exchanged) {
        flow.fail(io_text(&e));
    }
}

/// Copies one direction and passes the end of the stream on, so that a
/// half-closed connection keeps working the other way.
///
/// Only read errors are returned. A side that no longer accepts data may have
/// sent its last answer before that; it is still delivered, and then reading
/// from that side ends the tunnel.
async fn pump(mut from: impl AsyncRead + Unpin, mut to: impl AsyncWrite + Unpin) -> io::Result<()> {
    let mut buf = vec![0; BUFFER];
    loop {
        let n = from.read(&mut buf).await?;
        let sent = if n == 0 { to.shutdown().await } else { to.write_all(&buf[..n]).await };
        if n == 0 || sent.is_err() {
            return Ok(());
        }
    }
}
