//! The host side of the sandbox network.
//!
//! ```text
//! sandbox --HTTP proxy--> gate (HAProxy) --PROXY v2 + token--> Bridge --+--> SOCKS5h upstream
//!                                                                      +--> direct (SSRF filter)
//! ```

pub mod bridge;
mod direct;
pub mod events;
mod flow;
pub mod gate;
mod serve;
pub mod socks;

pub use bridge::{Bridge, BridgeConfig, RunningBridge};
pub use events::{Event, EventSink, Kind};
pub use gate::GateToken;

/// Options every connection gets. Small packets leave at once, and the kernel
/// notices a peer that vanished without closing, for example behind a NAT.
fn tune(stream: &tokio::net::TcpStream) {
    let keepalive = socket2::TcpKeepalive::new()
        .with_time(std::time::Duration::from_secs(60))
        .with_interval(std::time::Duration::from_secs(20));
    // The connection works without these options too, only less well.
    let _ = stream.set_nodelay(true);
    let _ = socket2::SockRef::from(stream).set_tcp_keepalive(&keepalive);
}
