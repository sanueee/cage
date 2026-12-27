//! HTTP proxy server for the sandbox: listener and lifecycle.

use std::{
    io,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex, PoisonError, atomic::AtomicU64},
    time::Duration,
};

use cage_core::{ProxyEndpoint, Router};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::oneshot,
    task::{JoinHandle, JoinSet},
    time::{Instant, sleep, timeout},
};

use crate::{
    direct::Direct,
    events::{Event, EventSink, Kind},
    gate::{self, GateError, GateToken},
    serve::Server,
};

/// Further connections wait in the backlog of the listener.
const MAX_CONNECTIONS: usize = 1024;
/// Pause after a failed `accept`, which usually means no free descriptors.
const ACCEPT_PAUSE: Duration = Duration::from_millis(100);
const REJECT_LOG_INTERVAL: Duration = Duration::from_secs(1);
const SHUTDOWN_LIMIT: Duration = Duration::from_secs(2);

pub struct BridgeConfig {
    pub bind: IpAddr,
    /// 0 picks a free port.
    pub port: u16,
    pub router: Router,
    /// Required whenever `router.uses_proxy()`; without it proxied requests fail.
    pub proxy: Option<ProxyEndpoint>,
    pub connect_timeout: Duration,
    pub token: GateToken,
}

pub struct Bridge;

impl Bridge {
    /// Binds the listener and serves connections in the background.
    pub async fn start(cfg: BridgeConfig, events: EventSink) -> io::Result<RunningBridge> {
        start(cfg, events, Direct::new()).await
    }
}

/// Dropping the handle also stops the bridge and closes every tunnel.
pub struct RunningBridge {
    addr: SocketAddr,
    /// Never sent through: the accept loop stops when this end is dropped.
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl RunningBridge {
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Stops accepting, closes all tunnels and waits until they are gone.
    pub async fn shutdown(self) {
        drop(self.stop);
        let _ = timeout(SHUTDOWN_LIMIT, self.task).await;
    }
}

async fn start(cfg: BridgeConfig, events: EventSink, direct: Direct) -> io::Result<RunningBridge> {
    let listener = TcpListener::bind((cfg.bind, cfg.port)).await?;
    let addr = listener.local_addr()?;
    let gate = Gate { token: cfg.token, last_logged: Mutex::new(None) };
    let server = Server {
        router: cfg.router,
        proxy: cfg.proxy,
        connect_timeout: cfg.connect_timeout,
        direct,
        events,
        ids: AtomicU64::new(1),
    };
    let (stop, stopped) = oneshot::channel();
    let task = tokio::spawn(accept_loop(listener, Arc::new((gate, server)), stopped));
    Ok(RunningBridge { addr, stop, task })
}

async fn accept_loop(listener: TcpListener, shared: Arc<(Gate, Server)>, mut stopped: oneshot::Receiver<()>) {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            _ = &mut stopped => break,
            // Frees a place; a panic inside a connection ends here as well.
            Some(_) = connections.join_next() => {}
            accepted = listener.accept(), if connections.len() < MAX_CONNECTIONS => match accepted {
                Ok((client, _)) => {
                    connections.spawn(serve(client, shared.clone()));
                }
                Err(_) => sleep(ACCEPT_PAUSE).await,
            }
        }
    }
    drop(listener);
    // Aborted connections write their final log records while being dropped.
    connections.shutdown().await;
}

async fn serve(mut client: TcpStream, shared: Arc<(Gate, Server)>) {
    let (gate, server) = &*shared;
    match gate::authenticate(&mut client, &gate.token).await {
        Ok(()) => {
            crate::tune(&client);
            server.serve(client).await;
        }
        Err(e) => gate.log_rejected(&e, server),
    }
}

struct Gate {
    token: GateToken,
    last_logged: Mutex<Option<Instant>>,
}

impl Gate {
    /// Any local program can connect here, so a port scan must not be able to
    /// flood the log.
    ///
    /// A peer that leaves without a header asked for nothing: that is how
    /// `cage start` and `cage doctor` find out whether a session is alive.
    fn log_rejected(&self, e: &GateError, server: &Server) {
        if matches!(e, GateError::Io(_)) {
            return;
        }
        let mut last = self.last_logged.lock().unwrap_or_else(PoisonError::into_inner);
        if last.is_some_and(|t| t.elapsed() < REJECT_LOG_INTERVAL) {
            return;
        }
        *last = Some(Instant::now());
        let mut event = Event::new(server.next_id(), Kind::Fail);
        event.reason = Some(e.to_string());
        server.events.emit(event);
    }
}

#[cfg(test)]
mod tests;
