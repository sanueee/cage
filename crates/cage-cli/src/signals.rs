//! Requests from outside to end the session: a closed terminal window, a
//! logout, `kill`. Ctrl+C is reported separately, because during an
//! interactive session it belongs to the program in the container.

use std::io;

/// Creating the value replaces the default "terminate at once" reaction for
/// the rest of the process, which is what makes a clean shutdown possible.
pub struct Signals {
    #[cfg(unix)]
    inner: [tokio::signal::unix::Signal; 3],
    #[cfg(windows)]
    ctrl_c: tokio::signal::windows::CtrlC,
    #[cfg(windows)]
    close: tokio::signal::windows::CtrlClose,
    #[cfg(windows)]
    shutdown: tokio::signal::windows::CtrlShutdown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    Interrupt,
    Terminate,
}

impl Signals {
    #[cfg(unix)]
    pub fn listen() -> io::Result<Self> {
        use tokio::signal::unix::{SignalKind, signal};
        Ok(Self {
            inner: [signal(SignalKind::interrupt())?, signal(SignalKind::terminate())?, signal(SignalKind::hangup())?],
        })
    }

    #[cfg(windows)]
    pub fn listen() -> io::Result<Self> {
        use tokio::signal::windows;
        Ok(Self { ctrl_c: windows::ctrl_c()?, close: windows::ctrl_close()?, shutdown: windows::ctrl_shutdown()? })
    }

    #[cfg(unix)]
    pub async fn next(&mut self) -> Signal {
        let [interrupt, terminate, hangup] = &mut self.inner;
        tokio::select! {
            _ = interrupt.recv() => Signal::Interrupt,
            _ = terminate.recv() => Signal::Terminate,
            _ = hangup.recv() => Signal::Terminate,
        }
    }

    #[cfg(windows)]
    pub async fn next(&mut self) -> Signal {
        tokio::select! {
            _ = self.ctrl_c.recv() => Signal::Interrupt,
            _ = self.close.recv() => Signal::Terminate,
            _ = self.shutdown.recv() => Signal::Terminate,
        }
    }

    /// Waits for a request that must end even an interactive session.
    pub async fn terminated(&mut self) {
        while self.next().await != Signal::Terminate {}
    }
}
