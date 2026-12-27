//! HTTP server behind the gate.

use std::{
    convert::Infallible,
    io,
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use bytes::Bytes;
use cage_net::{Event, EventSink, GateToken, Kind, gate};
use http_body_util::Full;
use hyper::{
    Method, Request, Response, StatusCode,
    header::{ALLOW, CACHE_CONTROL, CONTENT_TYPE, HeaderValue},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{Mutex, oneshot},
    task::JoinSet,
};

use crate::{ClipConfig, ClipError, ImageSource, sanitize::sanitize};

/// Every connection may hold a whole picture, so their number bounds the memory
/// the sandbox can make the host use. Further ones wait in the listen queue.
const MAX_CONNECTIONS: usize = 8;

/// Keeps a client that stalls from occupying one of those places for good.
const CONNECTION_DEADLINE: Duration = Duration::from_secs(60);

/// Dropping the handle also stops the server.
pub struct RunningClipServer {
    addr: SocketAddr,
    /// Never sent to: the server stops when this end is dropped.
    stop: oneshot::Sender<()>,
    task: tokio::task::JoinHandle<()>,
}

impl RunningClipServer {
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Closes the port and all connections. Does not wait for a clipboard call
    /// the OS is still busy with; such a call can no longer reach the sandbox.
    pub async fn shutdown(self) {
        drop(self.stop);
        let _ = self.task.await;
    }
}

pub async fn start(cfg: ClipConfig, source: Arc<dyn ImageSource>, events: EventSink) -> io::Result<RunningClipServer> {
    let listener = TcpListener::bind((cfg.bind, cfg.port)).await?;
    let addr = listener.local_addr()?;
    let server = Arc::new(Server {
        token: cfg.token,
        max_mb: cfg.max_mb,
        source,
        turn: Arc::default(),
        events,
        last_id: AtomicU64::new(0),
    });
    let (stop, stopped) = oneshot::channel();
    let task = tokio::spawn(accept(listener, server, stopped));
    Ok(RunningClipServer { addr, stop, task })
}

async fn accept(listener: TcpListener, server: Arc<Server>, mut stopped: oneshot::Receiver<()>) {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            _ = &mut stopped => break,
            Some(_) = connections.join_next() => {}
            accepted = listener.accept(), if connections.len() < MAX_CONNECTIONS => match accepted {
                Ok((stream, _)) => {
                    let connection = server.clone().connection(stream);
                    connections.spawn(tokio::time::timeout(CONNECTION_DEADLINE, connection));
                }
                // Typically out of file descriptors; retrying at once would spin.
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    }
    drop(listener);
    connections.shutdown().await;
}

struct Server {
    token: GateToken,
    max_mb: u32,
    source: Arc<dyn ImageSource>,
    /// Held during a clipboard call, so there is at most one at a time.
    turn: Arc<Mutex<()>>,
    events: EventSink,
    last_id: AtomicU64,
}

impl Server {
    async fn connection(self: Arc<Self>, mut stream: TcpStream) {
        if gate::authenticate(&mut stream, &self.token).await.is_err() {
            return;
        }
        let service = service_fn(|request| async { Ok::<_, Infallible>(self.respond(request).await) });
        // Errors here only mean that the client went away.
        let _ = http1::Builder::new().keep_alive(false).serve_connection(TokioIo::new(stream), service).await;
    }

    async fn respond<B>(&self, request: Request<B>) -> Response<Full<Bytes>> {
        let result = match (request.method(), request.uri().path()) {
            (&Method::GET, "/targets") => self.targets().await,
            (&Method::GET, "/png") => self.png().await,
            (_, "/targets" | "/png") => {
                let mut response = text(StatusCode::METHOD_NOT_ALLOWED, "здесь работает только GET");
                response.headers_mut().insert(ALLOW, HeaderValue::from_static("GET"));
                return response;
            }
            _ => return text(StatusCode::NOT_FOUND, "такого адреса нет, есть только /targets и /png"),
        };
        result.unwrap_or_else(|error| {
            let mut event = self.event(Kind::Fail);
            event.target = "clipboard".into();
            event.reason = Some(error.to_string());
            self.events.emit(event);
            let status = match error {
                ClipError::TooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
                ClipError::Unavailable(_) | ClipError::Unsupported => StatusCode::SERVICE_UNAVAILABLE,
            };
            text(status, &error.to_string())
        })
    }

    async fn targets(&self) -> Result<Response<Full<Bytes>>, ClipError> {
        let has_image = self.with_clipboard(|source| source.has_image()).await?;
        Ok(if has_image { text(StatusCode::OK, "image/png") } else { no_image() })
    }

    async fn png(&self) -> Result<Response<Full<Bytes>>, ClipError> {
        let max_mb = self.max_mb;
        // Whatever the source returns, only a bare picture leaves the host.
        let read = move |source: &dyn ImageSource| source.read_png(max_mb)?.map(|png| sanitize(&png)).transpose();
        let Some(png) = self.with_clipboard(read).await? else { return Ok(no_image()) };
        let mut event = self.event(Kind::Clip);
        event.down = png.len() as u64;
        self.events.emit(event);
        Ok(response(StatusCode::OK, "image/png", png.into()))
    }

    async fn with_clipboard<T: Send + 'static>(
        &self,
        call: impl FnOnce(&dyn ImageSource) -> Result<T, ClipError> + Send + 'static,
    ) -> Result<T, ClipError> {
        // The guard moves into the thread: a request can be cancelled while the
        // OS still works on its call, and the next one has to wait for that too.
        let turn = self.turn.clone().lock_owned().await;
        let source = self.source.clone();
        let task = tokio::task::spawn_blocking(move || {
            let _turn = turn;
            call(&*source)
        });
        task.await.unwrap_or_else(|_| Err(ClipError::Unavailable("чтение прервалось из-за внутренней ошибки".into())))
    }

    fn event(&self, kind: Kind) -> Event {
        Event::new(self.last_id.fetch_add(1, Ordering::Relaxed) + 1, kind)
    }
}

fn no_image() -> Response<Full<Bytes>> {
    text(StatusCode::NOT_FOUND, "в буфере обмена нет изображения")
}

fn text(status: StatusCode, line: &str) -> Response<Full<Bytes>> {
    response(status, "text/plain; charset=utf-8", format!("{line}\n").into())
}

fn response(status: StatusCode, content_type: &'static str, body: Bytes) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(body));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
