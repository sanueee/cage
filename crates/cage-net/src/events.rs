//! Connection log. The bridge emits [`Event`]s; they are stored as JSON lines
//! so `cage logs` and the dashboard can follow the file from another process.
//! Only destination names are recorded: no URLs, headers or credentials.

use std::{
    fmt, io,
    path::{Path, PathBuf},
};

use cage_core::Route;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::{io::AsyncWriteExt, sync::mpsc};

/// The log is rotated when a session starts and when it reaches this size.
const MAX_BYTES: u64 = 32 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Kind {
    /// Request accepted, connecting.
    Start,
    /// Connected to the destination.
    Open,
    /// Finished normally; `up`, `down` and `ms` are final.
    Close,
    /// Refused or broken; see `reason`.
    Fail,
    /// The sandbox read an image from the clipboard; `down` is its size.
    Clip,
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Self::Start => "START",
            Self::Open => "OPEN",
            Self::Close => "CLOSE",
            Self::Fail => "FAIL",
            Self::Clip => "CLIP",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub ts: DateTime<Utc>,
    /// Connection number, unique within a session.
    pub id: u64,
    pub kind: Kind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<Route>,
    /// `host:port`, empty for clipboard events.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub target: String,
    /// Routing rule that matched; absent when the default policy applied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<String>,
    /// Bytes from the sandbox.
    #[serde(default)]
    pub up: u64,
    /// Bytes to the sandbox.
    #[serde(default)]
    pub down: u64,
    /// Milliseconds since `START`.
    #[serde(default)]
    pub ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl Event {
    pub fn new(id: u64, kind: Kind) -> Self {
        Self {
            ts: Utc::now(),
            id,
            kind,
            route: None,
            target: String::new(),
            rule: None,
            up: 0,
            down: 0,
            ms: 0,
            reason: None,
        }
    }
}

/// Cheap to clone; never blocks the connection that logs.
#[derive(Clone, Debug)]
pub struct EventSink(mpsc::UnboundedSender<Event>);

impl EventSink {
    /// Starts a writer task. The previous log is kept next to the new one with
    /// the `.old` suffix. Await the handle after dropping every sink clone to
    /// be sure the last events reached the disk.
    pub async fn to_file(path: &Path) -> io::Result<(Self, tokio::task::JoinHandle<()>)> {
        let mut file = create(path).await?;
        let path = path.to_owned();
        let (tx, mut rx) = mpsc::unbounded_channel::<Event>();
        let task = tokio::spawn(async move {
            let mut written = 0u64;
            let mut batch = Vec::new();
            while rx.recv_many(&mut batch, 256).await > 0 {
                let mut text = Vec::new();
                for e in batch.drain(..) {
                    if serde_json::to_writer(&mut text, &e).is_ok() {
                        text.push(b'\n');
                    }
                }
                if written + text.len() as u64 > MAX_BYTES
                    && let Ok(f) = create(&path).await
                {
                    (file, written) = (f, 0);
                }
                // A full disk must not take the network down with it.
                if file.write_all(&text).await.is_ok() && file.flush().await.is_ok() {
                    written += text.len() as u64;
                }
            }
        });
        Ok((Self(tx), task))
    }

    /// A sink whose events are read back by the caller.
    pub fn channel() -> (Self, mpsc::UnboundedReceiver<Event>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Self(tx), rx)
    }

    pub fn emit(&self, event: Event) {
        let _ = self.0.send(event);
    }
}

async fn create(path: &Path) -> io::Result<tokio::fs::File> {
    if let Some(dir) = path.parent() {
        tokio::fs::create_dir_all(dir).await?;
    }
    // Windows refuses to rename a file another process keeps open; the log is
    // then truncated in place instead of being rotated.
    let _ = tokio::fs::rename(path, old_log(path)).await;
    let mut opts = tokio::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    opts.mode(0o600);
    opts.open(path).await
}

pub fn old_log(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".old");
    name.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn writes_json_lines_and_keeps_the_previous_log() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s/bridge.jsonl");
        for id in [1, 2] {
            let (sink, task) = EventSink::to_file(&path).await.unwrap();
            let mut e = Event::new(id, Kind::Open);
            e.route = Some(Route::Proxy);
            e.target = "example.com:443".into();
            sink.emit(e);
            drop(sink);
            task.await.unwrap();
        }
        let read = |p: &Path| serde_json::from_str::<Event>(std::fs::read_to_string(p).unwrap().trim()).unwrap();
        assert_eq!((read(&path).id, read(&old_log(&path)).id), (2, 1));
        assert_eq!(read(&path).kind, Kind::Open);
    }
}
