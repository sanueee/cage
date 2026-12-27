//! Small JSON files that survive between runs. No secrets are stored here.

use std::{io, path::Path};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::store::write_private;

/// What cage remembers about a profile between sessions.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProfileState {
    /// [`crate::ProxyEndpoint::fingerprint`] of the last proxy in use.
    pub last_proxy: Option<String>,
    /// External IP seen through that proxy.
    pub last_ip: Option<std::net::IpAddr>,
}

/// Present while `cage start` is running.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub pid: u32,
    pub proxy_port: u16,
    pub clipboard_port: Option<u16>,
    /// Unix time in seconds.
    pub started_at: i64,
}

/// `None` when the file is absent or unreadable: both files can be recreated.
pub fn read<T: DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

pub fn write<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    write_private(path, &serde_json::to_vec_pretty(value).map_err(io::Error::other)?)
}
