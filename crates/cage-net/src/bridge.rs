//! HTTP proxy server for the sandbox.

use std::{
    io,
    net::{IpAddr, SocketAddr},
    time::Duration,
};

use cage_core::{ProxyEndpoint, Router};

use crate::{events::EventSink, gate::GateToken};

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
    pub async fn start(_cfg: BridgeConfig, _events: EventSink) -> io::Result<RunningBridge> {
        todo!()
    }
}

/// Dropping the handle also stops the bridge and closes every tunnel.
pub struct RunningBridge {
    addr: SocketAddr,
}

impl RunningBridge {
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Stops accepting, closes all tunnels and waits until they are gone.
    pub async fn shutdown(self) {
        todo!()
    }
}
