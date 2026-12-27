//! The declarative profile: everything the user can change lives here.
//! Unknown keys are rejected so a typo cannot silently weaken the sandbox.

use std::{collections::BTreeMap, fmt};

use serde::{Deserialize, Serialize};

use crate::{routing::Route, secret::SecretRef};

pub const CONFIG_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub version: u32,
    pub container: Container,
    pub environment: Environment,
    pub mounts: Vec<Mount>,
    pub volumes: Volumes,
    pub routing: Routing,
    pub network: Network,
    pub proxy: ProxySource,
    pub reputation: Reputation,
    pub clipboard: Clipboard,
    pub security: Security,
    pub resources: Resources,
    pub git: Git,
    pub agents: Vec<Agent>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            container: Container::default(),
            environment: Environment::default(),
            mounts: Vec::new(),
            volumes: Volumes::default(),
            routing: Routing::default(),
            network: Network::default(),
            proxy: ProxySource::default(),
            reputation: Reputation::default(),
            clipboard: Clipboard::default(),
            security: Security::default(),
            resources: Resources::default(),
            git: Git::default(),
            agents: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Container {
    /// Non-root account inside the container; its home is `/home/<user>`.
    pub user: String,
    pub hostname: String,
    /// Directory the session starts in; empty means the home directory.
    pub workdir: String,
    /// Shell for `start` and `attach`.
    pub shell: String,
}

impl Default for Container {
    fn default() -> Self {
        Self { user: "dev".into(), hostname: "cage".into(), workdir: String::new(), shell: "bash".into() }
    }
}

impl Container {
    pub fn home(&self) -> String {
        format!("/home/{}", self.user)
    }

    pub fn effective_workdir(&self) -> String {
        if self.workdir.is_empty() { self.home() } else { self.workdir.clone() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Environment {
    /// Debian or Ubuntu based image.
    pub base: String,
    pub modules: Vec<Module>,
    pub apt: Vec<String>,
    pub pip: Vec<String>,
    pub npm: Vec<String>,
    /// Raw Dockerfile instructions appended after all packages, run as root.
    pub dockerfile: String,
    pub versions: Versions,
    /// Variables visible inside the container. Not a place for host secrets.
    pub env: BTreeMap<String, String>,
}

impl Default for Environment {
    fn default() -> Self {
        Self {
            base: "debian:trixie-slim".into(),
            modules: vec![Module::Git],
            apt: Vec::new(),
            pip: Vec::new(),
            npm: Vec::new(),
            dockerfile: String::new(),
            versions: Versions::default(),
            env: BTreeMap::new(),
        }
    }
}

impl Environment {
    /// Selected modules plus the ones they need, in a stable order.
    pub fn resolved_modules(&self) -> Vec<Module> {
        let has = |m| self.modules.contains(&m);
        Module::ALL
            .into_iter()
            .filter(|m| {
                has(*m)
                    || match m {
                        Module::Git => has(Module::Gh),
                        Module::Python => has(Module::Pdf) || !self.pip.is_empty(),
                        Module::Node => !self.npm.is_empty(),
                        _ => false,
                    }
            })
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Module {
    Git,
    Gh,
    Node,
    Python,
    Rust,
    Go,
    Chromium,
    Pdf,
}

impl Module {
    pub const ALL: [Self; 8] =
        [Self::Git, Self::Gh, Self::Node, Self::Python, Self::Rust, Self::Go, Self::Chromium, Self::Pdf];

    pub fn name(self) -> &'static str {
        match self {
            Self::Git => "git",
            Self::Gh => "gh",
            Self::Node => "node",
            Self::Python => "python",
            Self::Rust => "rust",
            Self::Go => "go",
            Self::Chromium => "chromium",
            Self::Pdf => "pdf",
        }
    }

    pub fn summary(self) -> &'static str {
        match self {
            Self::Git => "git and the ssh client",
            Self::Gh => "GitHub CLI",
            Self::Node => "Node.js, npm, corepack",
            Self::Python => "Python 3, pip, venv",
            Self::Rust => "rustc, cargo, clippy and a C compiler",
            Self::Go => "Go compiler and tools",
            Self::Chromium => "headless Chromium and fonts",
            Self::Pdf => "poppler-utils, qpdf, pypdf, pdfplumber",
        }
    }
}

impl fmt::Display for Module {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Tags of the official images the toolchains are copied from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Versions {
    pub node: String,
    pub go: String,
    pub rust: String,
}

impl Default for Versions {
    fn default() -> Self {
        Self { node: "24".into(), go: "1".into(), rust: "1".into() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mount {
    /// Host path; `~` is expanded.
    pub host: String,
    /// Absolute path inside the container.
    pub container: String,
    #[serde(default)]
    pub mode: MountMode,
}

/// Read-only unless the user asks for more.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MountMode {
    #[default]
    Ro,
    Rw,
}

impl fmt::Display for MountMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Ro => "ro",
            Self::Rw => "rw",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Volumes {
    /// Docker volume for the home directory; empty means `cage-<profile>-home`.
    pub home: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Routing {
    pub default: Route,
    pub proxy: Vec<String>,
    pub direct: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Network {
    pub isolation: Isolation,
    /// Host address the bridges listen on. Docker Desktop and OrbStack reach
    /// the host's loopback, so nothing else has to be exposed.
    pub bind: std::net::IpAddr,
    /// 0 picks a free port for every session.
    pub proxy_port: u16,
    pub clipboard_port: u16,
    pub connect_timeout_secs: u64,
    pub ip_check_url: String,
    /// Must answer 204; used to measure proxy latency.
    pub liveness_url: String,
}

impl Default for Network {
    fn default() -> Self {
        Self {
            isolation: Isolation::Strict,
            bind: std::net::Ipv4Addr::LOCALHOST.into(),
            proxy_port: 0,
            clipboard_port: 0,
            connect_timeout_secs: 30,
            ip_check_url: "https://api.ipify.org".into(),
            liveness_url: "https://www.gstatic.com/generate_204".into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Isolation {
    /// The sandbox has no route to the outside except the host bridge.
    #[default]
    Strict,
    /// The sandbox also has a normal Docker network: programs that ignore
    /// `HTTP_PROXY` bypass the bridge.
    Soft,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProxySource {
    /// Where the SOCKS5 list lives on the host.
    pub source: SecretRef,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Reputation {
    pub provider: Provider,
    pub api_key: SecretRef,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Provider {
    #[default]
    #[serde(rename = "none")]
    None,
    /// <https://ipapi.is>. Without a key it reports the owner and the location
    /// but no risk flags.
    #[serde(rename = "ipapi.is")]
    IpapiIs,
    /// <https://proxycheck.io>, the key is optional.
    #[serde(rename = "proxycheck.io")]
    ProxycheckIo,
    /// <https://www.ipqualityscore.com>, the key is required.
    #[serde(rename = "ipqualityscore")]
    IpQualityScore,
    /// <https://cleanip.io>, the key is required.
    #[serde(rename = "cleanip.io")]
    CleanIp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Clipboard {
    pub enabled: bool,
    pub max_mb: u32,
}

impl Default for Clipboard {
    fn default() -> Self {
        Self { enabled: true, max_mb: 32 }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Security {
    pub read_only: bool,
    pub no_new_privileges: bool,
    pub cap_drop: Vec<String>,
    pub cap_add: Vec<String>,
    pub tmp_noexec: bool,
}

impl Default for Security {
    fn default() -> Self {
        Self {
            read_only: true,
            no_new_privileges: true,
            cap_drop: vec!["ALL".into()],
            cap_add: Vec::new(),
            tmp_noexec: true,
        }
    }
}

/// Sizes use the Docker syntax: a number with an optional `k`, `m` or `g`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Resources {
    pub memory: String,
    pub cpus: f64,
    pub pids_limit: u32,
    pub shm_size: String,
    pub tmp_size: String,
}

impl Default for Resources {
    fn default() -> Self {
        Self { memory: "4g".into(), cpus: 2.0, pids_limit: 1024, shm_size: "512m".into(), tmp_size: "512m".into() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Git {
    /// One fine-grained PAT per repository, kept in `~/.git-credentials`
    /// inside the home volume and picked up by the `gh` wrapper.
    pub per_repo_tokens: bool,
    pub user_name: String,
    pub user_email: String,
}

/// A command that must pass the network pre-flight before it runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Agent {
    pub command: String,
    #[serde(default)]
    pub mode: AgentMode,
    /// Extra short name that runs the command through the pre-flight.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentMode {
    /// Typing the command runs the pre-flight, then the real program.
    #[default]
    Wrap,
    /// Typing the command is refused; only `run-agent` or the alias works.
    Block,
}
