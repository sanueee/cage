//! Lets the sandbox paste images from the host clipboard, and nothing else.
//! Text is never read and the clipboard is never written.

mod image;
mod sanitize;
mod server;

use std::{io, net::IpAddr, sync::Arc};

use cage_net::{EventSink, GateToken};

pub use server::RunningClipServer;

#[derive(Debug, thiserror::Error)]
pub enum ClipError {
    #[error("clipboard is unavailable: {0}")]
    Unavailable(String),
    #[error("image is larger than the limit ({0} MB)")]
    TooLarge(u32),
    #[error("the clipboard is not supported on this OS")]
    Unsupported,
}

/// Where images come from; replaced in tests.
pub trait ImageSource: Send + Sync + 'static {
    /// The clipboard image as PNG, `None` when it holds no image.
    fn read_png(&self, max_mb: u32) -> Result<Option<Vec<u8>>, ClipError>;
    /// Cheap check that does not decode anything.
    fn has_image(&self) -> Result<bool, ClipError>;
}

/// The real clipboard of the host OS.
#[derive(Debug, Clone, Copy, Default)]
pub struct HostClipboard;

pub struct ClipConfig {
    pub bind: IpAddr,
    /// 0 picks a free port.
    pub port: u16,
    pub token: GateToken,
    pub max_mb: u32,
}

/// Serves `GET /targets` and `GET /png` to the gate.
pub async fn start(cfg: ClipConfig, source: Arc<dyn ImageSource>, events: EventSink) -> io::Result<RunningClipServer> {
    server::start(cfg, source, events).await
}
