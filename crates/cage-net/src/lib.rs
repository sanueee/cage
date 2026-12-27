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
