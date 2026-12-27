//! Thin async wrapper around the `docker` CLI.

use std::{
    io::{self, IsTerminal},
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
};

use cage_core::{ProfileName, paths::home_dir};
use cage_net::GateToken;
use serde::Deserialize;
use tokio::process::Command;

use crate::HASH_LABEL;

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

/// Lines of stderr worth showing: compose prints its progress there too.
const MESSAGE_LINES: usize = 8;

impl Docker {
    /// Finds the CLI in `PATH` and in the usual install locations.
    pub fn locate() -> Result<Self, EngineError> {
        let name = if cfg!(windows) { "docker.exe" } else { "docker" };
        let path = std::env::var_os("PATH").unwrap_or_default();
        std::env::split_paths(&path)
            // A relative entry would pick up a program planted in the current folder.
            .filter(|dir| dir.is_absolute())
            .chain(install_dirs())
            .map(|dir| dir.join(name))
            .find(|bin| bin.is_file())
            .map(|bin| Self { bin })
            .ok_or(EngineError::NotInstalled)
    }

    /// Checks that the engine runs Linux containers and has compose v2.
    pub async fn info(&self) -> Result<EngineInfo, EngineError> {
        #[derive(Deserialize, Default)]
        #[serde(default, rename_all = "PascalCase")]
        struct Info {
            server_version: String,
            operating_system: String,
            #[serde(rename = "OSType")]
            os_type: String,
            #[serde(rename = "NCPU")]
            ncpu: u32,
            mem_total: u64,
            server_errors: Option<Vec<String>>,
        }
        let json = self.run("info", self.command(["info", "--format", "{{json .}}"]), None).await?;
        let info: Info = serde_json::from_str(&json)
            .map_err(|e| EngineError::Failed { command: "info".into(), message: e.to_string() })?;
        if let Some(errors) = info.server_errors.filter(|e| !e.is_empty()) {
            return Err(classify("info", &errors.join("\n")));
        }
        if info.os_type == "windows" {
            return Err(EngineError::WindowsContainers);
        }
        let version = self.run("compose version", self.command(["compose", "version", "--short"]), None).await;
        let compose_version = version.map_err(|_| EngineError::NoCompose)?.trim().trim_start_matches('v').to_owned();
        Ok(EngineInfo {
            server_version: info.server_version,
            compose_version,
            platform: info.operating_system,
            cpus: info.ncpu,
            memory_bytes: info.mem_total,
        })
    }

    /// Hash label of the built sandbox image, `None` when it does not exist.
    /// The gate carries the same label; an empty string means that the two
    /// images come from different builds.
    pub async fn image_hash(&self, p: &ProfileName) -> Result<Option<String>, EngineError> {
        let format = format!("{{{{index .Config.Labels \"{HASH_LABEL}\"}}}}");
        let [sandbox, gate] = images(p);
        let cmd = self.command(["image", "inspect", "--format", &format, &sandbox, &gate]);
        match self.run("image inspect", cmd, None).await {
            Ok(out) => {
                let mut hashes = out.lines().map(str::trim);
                let (sandbox, gate) = (hashes.next().unwrap_or_default(), hashes.next().unwrap_or_default());
                Ok(Some(if sandbox == gate { sandbox.into() } else { String::new() }))
            }
            Err(e) if is_missing(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Builds both images; the output goes straight to the terminal.
    pub async fn build(&self, p: &ProfileName, dir: &Path, no_cache: bool) -> Result<(), EngineError> {
        let mut cmd = self.compose(p, Some(dir));
        cmd.arg("build");
        if no_cache {
            // From scratch includes the base images: they get updates too.
            cmd.args(["--no-cache", "--pull"]);
        }
        let status = cmd.status().await.map_err(start_error)?;
        if status.success() {
            return Ok(());
        }
        let message = match status.code() {
            Some(code) => format!("сборка не удалась (код {code}), причина выше"),
            None => "сборка прервана".into(),
        };
        Err(EngineError::Failed { command: "compose build".into(), message })
    }

    /// Recreates and starts the containers in the background. Dropping the
    /// future stops the command, so that it cannot race with [`Docker::down`].
    pub async fn up(&self, p: &ProfileName, dir: &Path, env: &SessionEnv) -> Result<(), EngineError> {
        let mut cmd = self.compose(p, Some(dir));
        cmd.args(["--ansi", "never", "up", "--detach", "--wait", "--wait-timeout", "60"]);
        cmd.args(["--force-recreate", "--no-build", "--remove-orphans"]);
        cmd.env("CAGE_GATE_TOKEN", env.token.expose());
        cmd.env("CAGE_HOST_PROXY_PORT", env.proxy_port.to_string());
        let optional = [
            ("CAGE_HOST_CLIPBOARD_PORT", env.clipboard_port.map(|p| p.to_string())),
            ("CAGE_EXPECTED_IP", env.expected_ip.map(|ip| ip.to_string())),
        ];
        for (name, value) in optional {
            match value {
                Some(v) => cmd.env(name, v),
                None => cmd.env_remove(name),
            };
        }
        self.run("compose up", cmd, Some(&env.token)).await.map(drop)
    }

    /// Stops and removes containers and networks; the home volume stays.
    /// Succeeds when there is nothing to remove.
    pub async fn down(&self, p: &ProfileName) -> Result<(), EngineError> {
        let mut cmd = self.compose(p, None);
        cmd.args(["--ansi", "never", "down", "--remove-orphans", "--timeout", "2"]);
        self.run("compose down", cmd, None).await.map(drop)
    }

    pub async fn is_running(&self, p: &ProfileName) -> Result<bool, EngineError> {
        let project = format!("label=com.docker.compose.project={}", p.project());
        let service = "label=com.docker.compose.service=sandbox";
        let cmd = self.command(["ps", "--quiet", "--filter", &project, "--filter", service]);
        Ok(!self.run("ps", cmd, None).await?.trim().is_empty())
    }

    /// Whether the sandbox has a route to somewhere besides its own network.
    /// Reads the tables of the kernel, so nothing is sent anywhere.
    pub async fn has_default_route(&self, p: &ProfileName) -> Result<bool, EngineError> {
        // Without IPv6 there is no second file.
        let script = "cat /proc/net/route && { cat /proc/net/ipv6_route 2>/dev/null || true; }";
        let cmd = self.command(["exec", &p.project(), "/bin/bash", "-c", script]);
        Ok(self.run("exec", cmd, None).await?.lines().any(is_default_route))
    }

    /// Interactive sessions currently open in the sandbox.
    pub async fn open_terminals(&self, p: &ProfileName) -> Result<usize, EngineError> {
        let cmd = self.command(["container", "inspect", "--format", "{{json .ExecIDs}}", &p.project()]);
        match self.run("container inspect", cmd, None).await {
            // `null` when there were none.
            Ok(out) => Ok(serde_json::from_str::<Option<Vec<String>>>(&out).ok().flatten().map_or(0, |ids| ids.len())),
            Err(e) if is_missing(&e) => Ok(0),
            Err(e) => Err(e),
        }
    }

    /// Runs `argv` in the sandbox attached to this terminal. A TTY is
    /// allocated only when stdin and stdout are terminals.
    pub async fn exec(&self, p: &ProfileName, argv: &[String]) -> Result<ExitStatus, EngineError> {
        // Docker holds back the first key of the detach sequence, by default
        // Ctrl+P, which shells and agents use all the time.
        let mut cmd = self.command(["exec", "--interactive", "--detach-keys", "ctrl-^,ctrl-^"]);
        if io::stdin().is_terminal() && io::stdout().is_terminal() {
            cmd.arg("--tty");
            // Windows has no TERM, and Docker's own default lacks colours.
            let term = std::env::var("TERM").unwrap_or_else(|_| "xterm-256color".into());
            cmd.arg("--env").arg(format!("TERM={term}"));
            if let Ok(color) = std::env::var("COLORTERM") {
                cmd.arg("--env").arg(format!("COLORTERM={color}"));
            }
        }
        cmd.arg(p.project()).args(argv).status().await.map_err(start_error)
    }

    /// Deletes images and, when asked, the home volume.
    pub async fn remove(&self, p: &ProfileName, home_volume: Option<&str>) -> Result<(), EngineError> {
        // Images and volumes of existing containers cannot be deleted.
        self.down(p).await?;
        let [sandbox, gate] = images(p);
        // `--force` also makes a missing image or volume a success.
        self.run("image rm", self.command(["image", "rm", "--force", &sandbox, &gate]), None).await?;
        if let Some(volume) = home_volume {
            self.run("volume rm", self.command(["volume", "rm", "--force", volume]), None).await?;
        }
        Ok(())
    }

    fn command<'a>(&self, args: impl IntoIterator<Item = &'a str>) -> Command {
        let mut cmd = Command::new(&self.bin);
        cmd.args(args);
        // It would replace the project of `down`, which names no file.
        cmd.env_remove("COMPOSE_FILE");
        // The CLI looks for its credential helpers in PATH, and they lie next
        // to it even when that folder is not listed there.
        let path = std::env::var_os("PATH").unwrap_or_default();
        let dirs = std::env::split_paths(&path).chain(self.bin.parent().map(Path::to_owned));
        if let Ok(path) = std::env::join_paths(dirs) {
            cmd.env("PATH", path);
        }
        cmd
    }

    fn compose(&self, p: &ProfileName, dir: Option<&Path>) -> Command {
        let mut cmd = self.command(["compose", "--project-name", &p.project()]);
        if let Some(dir) = dir {
            cmd.arg("--project-directory").arg(dir).arg("--file").arg(dir.join("compose.yaml"));
        }
        cmd
    }

    /// Runs a command without a terminal and returns its stdout.
    async fn run(&self, name: &str, mut cmd: Command, secret: Option<&GateToken>) -> Result<String, EngineError> {
        let out = cmd.stdin(Stdio::null()).kill_on_drop(true).output().await.map_err(start_error)?;
        if out.status.success() {
            return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
        }
        let mut stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        if let Some(token) = secret {
            stderr = stderr.replace(token.expose(), "***");
        }
        Err(classify(name, &stderr))
    }
}

/// Sandbox and gate.
fn images(p: &ProfileName) -> [String; 2] {
    [p.project(), format!("{}:gate", p.project())]
}

fn install_dirs() -> Vec<PathBuf> {
    if cfg!(windows) {
        let root = std::env::var_os("ProgramFiles").map(PathBuf::from);
        root.map(|r| r.join("Docker/Docker/resources/bin")).into_iter().collect()
    } else if cfg!(target_os = "macos") {
        let home = home_dir().unwrap_or_default();
        vec![
            "/usr/local/bin".into(),
            "/opt/homebrew/bin".into(),
            home.join(".orbstack/bin"),
            home.join(".docker/bin"),
            "/Applications/Docker.app/Contents/Resources/bin".into(),
        ]
    } else {
        Vec::new()
    }
}

fn start_error(e: io::Error) -> EngineError {
    if e.kind() == io::ErrorKind::NotFound { EngineError::NotInstalled } else { EngineError::Io(e) }
}

/// Turns stderr of a failed command into an error the user can act on.
fn classify(command: &str, stderr: &str) -> EngineError {
    let text = stderr.to_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| text.contains(n));
    if has(&[
        "cannot connect to the docker daemon",
        "failed to connect to the docker api",
        "error during connect",
        "docker daemon is not running",
        "docker desktop is unable to start",
    ]) {
        return EngineError::NotRunning;
    }
    // The last one is what a CLI without the plugin makes of `--project-name`.
    if has(&["'compose' is not a docker command", "unknown command: docker compose", "unknown flag: --project-name"]) {
        return EngineError::NoCompose;
    }
    let lines: Vec<_> = stderr.lines().map(str::trim_end).filter(|l| !l.is_empty()).collect();
    let tail = lines[lines.len().saturating_sub(MESSAGE_LINES)..].join("\n");
    let message = if tail.is_empty() {
        "команда завершилась с ошибкой без пояснений".into()
    } else {
        tail
    };
    EngineError::Failed { command: command.into(), message }
}

/// A line of `/proc/net/route` or `/proc/net/ipv6_route` that leads anywhere.
fn is_default_route(line: &str) -> bool {
    const REJECT: u32 = 0x200;
    let fields: Vec<_> = line.split_whitespace().collect();
    let (default, flags) = match fields[..] {
        // Destination, prefix, source, its prefix, next hop, metric, two
        // counters, flags, device.
        [dst, prefix, _, _, _, _, _, _, flags, _] => (dst.len() == 32 && prefix == "00", flags),
        // Device, destination, gateway, flags, three counters, mask, ...
        [_, _, _, flags, _, _, _, mask, ..] => (mask == "00000000", flags),
        _ => (false, ""),
    };
    // The kernel keeps an IPv6 default route that refuses everything.
    default && u32::from_str_radix(flags, 16).is_ok_and(|f| f & REJECT == 0)
}

fn is_missing(e: &EngineError) -> bool {
    matches!(e, EngineError::Failed { message, .. } if message.to_lowercase().contains("no such"))
}
