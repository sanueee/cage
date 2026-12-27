//! The part of `cage start` that owns running things: bridges, containers and
//! the session file. Whatever happens after [`Session::open`] begins, every
//! path ends in [`Session::close`]; if the process is killed outright, the
//! bridges die with it and the next `start` removes the leftover containers.

use std::{path::Path, sync::Arc, time::Duration};

use anyhow::Context;
use cage_clip::{ClipConfig, HostClipboard, RunningClipServer};
use cage_core::{
    Config, Host, Router,
    state::{self, Session as SessionFile},
};
use cage_docker::{Docker, SessionEnv};
use cage_net::{Bridge, BridgeConfig, EventSink, GateToken, RunningBridge};
use tokio::task::JoinHandle;

use crate::{App, pick::Picked, ui};

pub struct Session<'a> {
    app: &'a App,
    docker: &'a Docker,
    bridge: RunningBridge,
    clipboard: Option<RunningClipServer>,
    log_writer: JoinHandle<()>,
    env: SessionEnv,
}

/// The bridges run in the `cage start` process, so a listening port means it
/// is alive. A process id could already belong to somebody else.
pub async fn is_alive(app: &App, cfg: &Config) -> Option<SessionFile> {
    let file: SessionFile = state::read(&app.paths.session_file(&app.profile))?;
    let addr = (reachable(cfg.network.bind), file.proxy_port);
    let connect = tokio::net::TcpStream::connect(addr);
    matches!(tokio::time::timeout(Duration::from_secs(1), connect).await, Ok(Ok(_))).then_some(file)
}

/// `0.0.0.0` is an address to listen on, not to connect to.
fn reachable(bind: std::net::IpAddr) -> std::net::IpAddr {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
    match bind {
        IpAddr::V4(ip) if ip.is_unspecified() => Ipv4Addr::LOCALHOST.into(),
        IpAddr::V6(ip) if ip.is_unspecified() => Ipv6Addr::LOCALHOST.into(),
        ip => ip,
    }
}

impl<'a> Session<'a> {
    /// Raises the bridges. Containers are started by [`Session::up`].
    pub async fn open(app: &'a App, docker: &'a Docker, cfg: &Config, picked: Option<&Picked>) -> anyhow::Result<Self> {
        let token = GateToken::random();
        let log = app.paths.log_file(&app.profile);
        let (events, log_writer) =
            EventSink::to_file(&log).await.with_context(|| format!("failed to create the log {}", log.display()))?;

        let bridge = Bridge::start(
            BridgeConfig {
                bind: cfg.network.bind,
                port: cfg.network.proxy_port,
                router: router(cfg)?,
                proxy: picked.map(|p| p.proxy.clone()),
                connect_timeout: Duration::from_secs(cfg.network.connect_timeout_secs),
                token: token.clone(),
            },
            events.clone(),
        )
        .await
        .with_context(|| port_hint("the network bridge", "proxy_port", cfg.network.proxy_port))?;

        let clipboard = if cfg.clipboard.enabled {
            let server = cage_clip::start(
                ClipConfig {
                    bind: cfg.network.bind,
                    port: cfg.network.clipboard_port,
                    token: token.clone(),
                    max_mb: cfg.clipboard.max_mb,
                },
                Arc::new(HostClipboard),
                events,
            )
            .await
            .with_context(|| port_hint("the clipboard bridge", "clipboard_port", cfg.network.clipboard_port))?;
            Some(server)
        } else {
            None
        };

        let env = SessionEnv {
            token,
            proxy_port: bridge.local_addr().port(),
            clipboard_port: clipboard.as_ref().map(|c| c.local_addr().port()),
            expected_ip: picked.and_then(|p| p.ip),
        };
        let session = Self { app, docker, bridge, clipboard, log_writer, env };
        let file = SessionFile {
            pid: std::process::id(),
            proxy_port: session.env.proxy_port,
            clipboard_port: session.env.clipboard_port,
            started_at: chrono::Utc::now().timestamp(),
        };
        if let Err(e) = state::write(&app.paths.session_file(&app.profile), &file) {
            session.close().await;
            return Err(e).context("failed to write the session file");
        }
        Ok(session)
    }

    pub async fn up(&self, build_dir: &Path) -> anyhow::Result<()> {
        Ok(self.docker.up(&self.app.profile, build_dir, &self.env).await?)
    }

    pub fn describe(&self) {
        ui::ok(format!("network bridge: {}", self.bridge.local_addr()));
        match &self.clipboard {
            Some(c) => ui::ok(format!("clipboard, images only: {}", c.local_addr())),
            None => ui::note("the clipboard is turned off in the config"),
        }
    }

    /// Containers first, so that nothing in them outlives its network. Errors
    /// are reported but never stop the rest of the cleanup.
    pub async fn close(self) {
        if let Err(e) = self.docker.down(&self.app.profile).await {
            ui::warn(format!("failed to stop the container: {e}"));
        }
        self.bridge.shutdown().await;
        if let Some(c) = self.clipboard {
            c.shutdown().await;
        }
        // Every event sink is gone now, so the writer finishes on its own.
        let _ = tokio::time::timeout(Duration::from_secs(2), self.log_writer).await;
        let _ = std::fs::remove_file(self.app.paths.session_file(&self.app.profile));
    }
}

/// The user's rules plus the IP check pinned to the proxy route.
fn router(cfg: &Config) -> anyhow::Result<Router> {
    let mut router = Router::new(&cfg.routing)?;
    if let Some(host) = url::Url::parse(&cfg.network.ip_check_url)?.host_str() {
        router.pin_to_proxy(Host::parse(host)?);
    }
    Ok(router)
}

fn port_hint(what: &str, key: &str, port: u16) -> String {
    match port {
        0 => format!("{what} did not start"),
        _ => format!("{what} did not start on port {port}; set network.{key} = 0 to have a free port picked"),
    }
}
