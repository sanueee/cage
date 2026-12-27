//! HTTP server behind the gate.

use std::net::SocketAddr;

/// Dropping the handle also stops the server.
pub struct RunningClipServer {
    addr: SocketAddr,
}

impl RunningClipServer {
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    pub async fn shutdown(self) {
        todo!()
    }
}
