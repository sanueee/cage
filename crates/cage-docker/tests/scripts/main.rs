//! Runs the generated scripts with the real bash. The tools they call are
//! small fakes, the paths inside the image are redirected to a temporary
//! folder.
#![cfg(target_os = "linux")]

mod clipboard;
mod gh;
mod git;
mod run_agent;

use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{Command, Output, Stdio},
    sync::{Arc, Mutex, PoisonError},
};

use cage_core::{
    Config, Route,
    config::{Agent, AgentMode, Module},
};
use cage_docker::{HostIds, render};

/// A child forked while another test writes a script inherits the open file,
/// and the kernel then refuses to run that script ("text file busy").
static EXEC: Mutex<()> = Mutex::new(());

struct Image {
    root: tempfile::TempDir,
}

impl Image {
    fn new(change: impl FnOnce(&mut Config)) -> Self {
        let mut c = Config::default();
        c.routing.default = Route::Direct;
        c.environment.modules = vec![Module::Gh];
        c.git.per_repo_tokens = true;
        c.agents = vec![
            Agent { command: "claude".into(), mode: AgentMode::Block, alias: Some("ai".into()) },
            Agent { command: "codex".into(), mode: AgentMode::Wrap, alias: None },
            Agent { command: "lonely".into(), mode: AgentMode::Block, alias: None },
        ];
        change(&mut c);
        let image = Self { root: tempfile::tempdir().unwrap() };
        fs::create_dir(image.path("home")).unwrap();
        for (path, text) in render(&"t".parse().unwrap(), &c, HostIds::default()).unwrap().files {
            if let Some(name) = path.strip_prefix("sandbox/bin/") {
                image.script(&format!("wrappers/{name}"), &text);
            } else if let Some(name @ ("run-agent" | "gh" | "gitconfig")) = path.strip_prefix("sandbox/") {
                image.script(&format!("local/{name}"), &text);
            }
        }
        image
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.root.path().join(relative)
    }

    /// Installs an executable, with the image's paths redirected.
    fn script(&self, relative: &str, text: &str) {
        let at = |dir: &str| self.path(dir).to_str().unwrap().to_owned();
        let text = text
            .replace("/opt/cage/bin", &at("wrappers"))
            .replace("/usr/local/bin", &at("local"))
            .replace("/usr/bin/gh", &at("usr/gh"));
        let path = self.path(relative);
        let _guard = EXEC.lock().unwrap_or_else(PoisonError::into_inner);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// A program started by name, as in the sandbox: wrappers come first.
    fn command(&self, program: &str) -> Command {
        let dirs = ["wrappers", "home/.local/bin", "local", "usr"].map(|d| self.path(d));
        let system = std::env::split_paths("/usr/bin:/bin").collect::<Vec<_>>();
        let path = std::env::join_paths(dirs.iter().chain(&system)).unwrap();
        let found = dirs.iter().chain(&system).map(|d| d.join(program)).find(|p| p.exists()).unwrap();
        let mut cmd = Command::new(found);
        cmd.env_clear().env("PATH", path).env("HOME", self.path("home")).env("LANG", "C.UTF-8");
        cmd.current_dir(self.path("home")).stdin(Stdio::null());
        cmd
    }
}

fn run(cmd: &mut Command) -> Output {
    let child = {
        let _guard = EXEC.lock().unwrap_or_else(PoisonError::into_inner);
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap()
    };
    child.wait_with_output().unwrap()
}

fn stdout(out: &Output) -> &str {
    std::str::from_utf8(&out.stdout).unwrap()
}

fn stderr(out: &Output) -> &str {
    std::str::from_utf8(&out.stderr).unwrap()
}

/// HTTP server that answers every request with the same bytes and remembers
/// the request lines.
struct Server {
    port: u16,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Server {
    fn new(answer: impl Into<Vec<u8>>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (answer, requests) = (answer.into(), Arc::new(Mutex::new(Vec::new())));
        let log = requests.clone();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut head = Vec::new();
                let mut byte = [0];
                while !head.ends_with(b"\r\n\r\n") && matches!(stream.read(&mut byte), Ok(1)) {
                    head.push(byte[0]);
                }
                // The TCP probe of the pre-flight sends nothing.
                if let Some(line) = String::from_utf8_lossy(&head).lines().next() {
                    log.lock().unwrap().push(line.to_owned());
                    let _ = stream.write_all(&answer);
                }
            }
        });
        Self { port, requests }
    }

    fn ok(body: impl AsRef<[u8]>) -> Self {
        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.as_ref().len());
        Self::new([head.as_bytes(), body.as_ref()].concat())
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}
