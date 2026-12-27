//! Turns a profile into Docker artefacts and drives the `docker` CLI.

mod compose;
mod dockerfile;
pub mod engine;
mod output;
mod quote;
mod render;

use std::{collections::BTreeMap, io, path::Path};

use cage_core::{Config, ProfileName, validate::Issue};

pub use engine::{Docker, EngineError, EngineInfo, SessionEnv};

/// Names and ports used inside the sandbox network.
pub const GATE_HOST: &str = "gate";
pub const GATE_PROXY_PORT: u16 = 18080;
pub const GATE_CLIPBOARD_PORT: u16 = 18081;
/// Image label holding [`Artifacts::image_hash`].
pub const HASH_LABEL: &str = "io.github.cage.hash";

/// Owner of files in the container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostIds {
    pub uid: u32,
    pub gid: u32,
}

impl Default for HostIds {
    /// Docker Desktop and OrbStack map ownership themselves.
    fn default() -> Self {
        Self { uid: 1000, gid: 1000 }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RenderError {
    #[error("в конфиге есть ошибки")]
    Invalid(Vec<Issue>),
}

/// Everything `docker compose` needs, as relative path -> LF-only text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artifacts {
    pub files: BTreeMap<String, String>,
    /// Changes only when the images have to be rebuilt; mounts, limits and
    /// other runtime settings do not affect it.
    pub image_hash: String,
}

/// Pure function of its arguments. Refuses a config with validation errors.
pub fn render(profile: &ProfileName, cfg: &Config, ids: HostIds) -> Result<Artifacts, RenderError> {
    render::render(profile, cfg, ids)
}

impl Artifacts {
    /// Replaces the contents of `dir` with these files.
    ///
    /// Refuses a folder that is neither empty nor written by an earlier call.
    pub fn write_to(&self, dir: &Path) -> io::Result<()> {
        output::write(&self.files, dir)
    }
}
