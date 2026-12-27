//! Thin async wrapper around the `docker` CLI.

use std::{
    io,
    path::{Path, PathBuf},
    process::ExitStatus,
};

use cage_core::ProfileName;
use cage_net::GateToken;

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("команда docker не найдена: установи Docker Desktop или OrbStack")]
    NotInstalled,
    #[error("Docker не запущен: открой Docker Desktop или OrbStack и повтори")]
    NotRunning,
    #[error("нужен Docker Compose v2 (команда `docker compose`)")]
    NoCompose,
    #[error("Docker работает с Windows-контейнерами, переключи его на Linux-контейнеры")]
    WindowsContainers,
    /// The tail of stderr of a failed command.
    #[error("docker {command}: {message}")]
    Failed { command: String, message: String },
    #[error(transparent)]
    Io(#[from] io::Error),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineInfo {
    pub server_version: String,
    pub compose_version: String,
    /// For example `Docker Desktop` or `OrbStack`.
    pub platform: String,
    pub cpus: u32,
    pub memory_bytes: u64,
}

/// Values handed to compose through the process environment, never through
/// arguments (visible in `ps`) or files.
#[derive(Debug, Clone)]
pub struct SessionEnv {
    pub token: GateToken,
    pub proxy_port: u16,
    pub clipboard_port: Option<u16>,
    /// External IP confirmed by the host, compared by the pre-flight.
    pub expected_ip: Option<std::net::IpAddr>,
}

/// One profile's compose project.
#[derive(Debug, Clone)]
pub struct Docker {
    pub bin: PathBuf,
}

impl Docker {
    /// Finds the CLI in `PATH` and in the usual install locations.
    pub fn locate() -> Result<Self, EngineError> {
        todo!()
    }

    /// Checks that the engine runs Linux containers and has compose v2.
    pub async fn info(&self) -> Result<EngineInfo, EngineError> {
        todo!()
    }

    /// Hash label of the built sandbox image, `None` when it does not exist.
    pub async fn image_hash(&self, _p: &ProfileName) -> Result<Option<String>, EngineError> {
        todo!()
    }

    /// Builds both images; the output goes straight to the terminal.
    pub async fn build(&self, _p: &ProfileName, _dir: &Path, _no_cache: bool) -> Result<(), EngineError> {
        todo!()
    }

    /// Recreates and starts the containers in the background.
    pub async fn up(&self, _p: &ProfileName, _dir: &Path, _env: &SessionEnv) -> Result<(), EngineError> {
        todo!()
    }

    /// Stops and removes containers and networks; the home volume stays.
    /// Succeeds when there is nothing to remove.
    pub async fn down(&self, _p: &ProfileName) -> Result<(), EngineError> {
        todo!()
    }

    pub async fn is_running(&self, _p: &ProfileName) -> Result<bool, EngineError> {
        todo!()
    }

    /// Interactive sessions currently open in the sandbox.
    pub async fn open_terminals(&self, _p: &ProfileName) -> Result<usize, EngineError> {
        todo!()
    }

    /// Runs `argv` in the sandbox attached to this terminal. A TTY is
    /// allocated only when stdin and stdout are terminals.
    pub async fn exec(&self, _p: &ProfileName, _argv: &[String]) -> Result<ExitStatus, EngineError> {
        todo!()
    }

    /// Deletes images and, when asked, the home volume.
    pub async fn remove(&self, _p: &ProfileName, _home_volume: Option<&str>) -> Result<(), EngineError> {
        todo!()
    }
}
