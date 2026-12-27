//! `cage doctor`: diagnose the environment. Changes nothing.

use std::{fmt::Display, net::TcpListener, process::ExitCode};

use cage_clip::{ClipError, HostClipboard, ImageSource};
use cage_core::{
    Config, Router,
    state::{self, ProfileState},
    store,
    validate::{self, Severity},
};
use cage_docker::{Docker, EngineInfo};

use crate::{
    App, pick,
    preflight::{self, ImageState},
    session, ui,
};

#[derive(Default)]
struct Report {
    failed: usize,
    warned: usize,
}

impl Report {
    fn ok(&mut self, msg: impl Display) {
        ui::ok(msg);
    }

    fn warn(&mut self, msg: impl Display) {
        self.warned += 1;
        ui::warn(msg);
    }

    fn fail(&mut self, msg: impl Display) {
        self.failed += 1;
        ui::fail(msg);
    }
}

pub async fn run(app: &App) -> anyhow::Result<ExitCode> {
    let mut r = Report::default();
    ui::title(format!(
        "cage {}, {} {}, profile {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        app.profile
    ));

    ui::title("Docker");
    let docker = check_docker(&mut r).await;

    ui::title("Config");
    let cfg = check_config(app, docker.as_ref().map(|(_, info)| info), &mut r);

    if let Some(cfg) = cfg {
        ui::title("Files and ports");
        check_files(app, &cfg, &mut r);
        let running = session::is_alive(app, &cfg).await;
        match &running {
            Some(s) => r.ok(format!("a session is running, process {}, bridge port {}", s.pid, s.proxy_port)),
            None => check_ports(&cfg, &mut r),
        }

        if let Some((docker, _)) = &docker {
            ui::title("Image and container");
            check_image(app, &cfg, docker, running.is_some(), &mut r).await;
        }

        ui::title("Proxy");
        check_proxy(app, &cfg, &mut r).await;

        ui::title("Clipboard");
        check_clipboard(&cfg, &mut r);
    }

    println!();
    match (r.failed, r.warned) {
        (0, 0) => ui::ok("everything is in order"),
        (0, w) => ui::warn(format!("cage can be used, warnings: {w}")),
        (f, w) => ui::fail(format!("problems: {f}, warnings: {w}")),
    }
    Ok(if r.failed == 0 { ExitCode::SUCCESS } else { ExitCode::FAILURE })
}

async fn check_docker(r: &mut Report) -> Option<(Docker, EngineInfo)> {
    let docker = match Docker::locate() {
        Ok(d) => d,
        Err(e) => {
            r.fail(e);
            return None;
        }
    };
    r.ok(format!("docker command: {}", docker.bin.display()));
    match docker.info().await {
        Ok(i) => {
            r.ok(format!(
                "{}, Docker {}, Compose {}, cores: {}, memory: {}",
                i.platform,
                i.server_version,
                i.compose_version,
                i.cpus,
                ui::bytes(i.memory_bytes)
            ));
            Some((docker, i))
        }
        Err(e) => {
            r.fail(e);
            None
        }
    }
}

fn check_config(app: &App, engine: Option<&EngineInfo>, r: &mut Report) -> Option<Config> {
    let path = app.paths.profile_file(&app.profile);
    let cfg = match store::load(&path) {
        Ok(c) => c,
        Err(e) => {
            r.fail(e);
            if !path.exists() {
                ui::note(format!("create a profile: cage init --profile {}", app.profile));
            }
            return None;
        }
    };
    r.ok(format!("loaded: {}", path.display()));
    let mut issues = validate::validate(&cfg, &app.paths);
    if let Some(engine) = engine {
        issues.extend(preflight::engine_problems(&cfg, engine));
    }
    for i in &issues {
        match i.severity {
            Severity::Error => r.fail(i),
            Severity::Warning => r.warn(i),
        }
    }
    if issues.is_empty() {
        r.ok("no errors");
    }
    Some(cfg)
}

fn check_files(app: &App, cfg: &Config, r: &mut Report) {
    let state_dir = app.paths.profile_state_dir(&app.profile);
    let writable = std::fs::create_dir_all(&state_dir).and_then(|()| {
        let probe = state_dir.join(".doctor");
        std::fs::write(&probe, "")?;
        std::fs::remove_file(probe)
    });
    match writable {
        Ok(()) => r.ok(format!("the state folder is writable: {}", state_dir.display())),
        Err(e) => r.fail(format!("cannot write to {}: {e}", state_dir.display())),
    }
    for secret in [&cfg.proxy.source, &cfg.reputation.api_key] {
        #[cfg(unix)]
        if let Some(path) = secret.file_path() {
            use std::os::unix::fs::PermissionsExt;
            match std::fs::metadata(&path) {
                Ok(m) if m.permissions().mode() & 0o077 != 0 => {
                    r.warn(format!("other users can read a file with secrets, fix it: chmod 600 '{}'", path.display()))
                }
                Ok(_) => r.ok(format!("other users cannot read the file with secrets: {}", path.display())),
                Err(e) => r.fail(format!("{}: {e}", path.display())),
            }
        }
        #[cfg(not(unix))]
        if let Some(path) = secret.file_path().filter(|p| !p.exists()) {
            r.fail(format!("file not found: {}", path.display()));
        }
    }
}

fn check_ports(cfg: &Config, r: &mut Report) {
    for (name, port) in [("proxy_port", cfg.network.proxy_port), ("clipboard_port", cfg.network.clipboard_port)] {
        match TcpListener::bind((cfg.network.bind, port)) {
            Ok(_) if port == 0 => r.ok(format!("network.{name}: the port is picked at startup")),
            Ok(_) => r.ok(format!("network.{name}: port {port} is free")),
            Err(e) => r.fail(format!("network.{name}: port {port} is unavailable ({e})")),
        }
    }
}

async fn check_image(app: &App, cfg: &Config, docker: &Docker, session_alive: bool, r: &mut Report) {
    match cage_docker::render(&app.profile, cfg, preflight::host_ids()) {
        // The reasons were already listed under "Config".
        Err(_) => r.warn("the image was not checked: fix the config first"),
        Ok(wanted) => match preflight::image_state(docker, app, &wanted).await {
            Ok(ImageState::Fresh) => r.ok("the image is built and matches the config"),
            Ok(ImageState::Outdated) => {
                r.warn("the image was built from an older version of the config, update it: cage build")
            }
            Ok(ImageState::Missing) => r.warn("the image is not built yet: cage build"),
            Err(e) => r.fail(e),
        },
    }
    match docker.is_running(&app.profile).await {
        Ok(true) if !session_alive => {
            r.warn("a container is left from an interrupted session, the next cage start will remove it");
        }
        Ok(true) => match preflight::check_isolation(docker, app, cfg).await {
            Ok(()) => r.ok("the container is running"),
            Err(e) => r.fail(e),
        },
        Ok(false) => r.ok("the container is not running"),
        Err(e) => r.fail(e),
    }
}

async fn check_proxy(app: &App, cfg: &Config, r: &mut Report) {
    if !Router::new(&cfg.routing).is_ok_and(|router| router.uses_proxy()) {
        r.ok("the routing rules do not need one");
        return;
    }
    let list = match pick::load_list(cfg) {
        Ok(l) => l,
        Err(e) => return r.fail(format!("{e:#}")),
    };
    for (line, why) in &list.errors {
        r.warn(format!("line {line}: {why}"));
    }
    if list.proxies.is_empty() {
        return r.fail("the list has no proxies");
    }
    r.ok(format!("proxies in the list: {}", list.proxies.len()));
    let known: ProfileState = state::read(&app.paths.state_file(&app.profile)).unwrap_or_default();
    let last = list.proxies.iter().find(|p| Some(p.fingerprint()) == known.last_proxy);
    let (name, proxy) = match last {
        Some(p) => ("the last one used", p),
        None => ("the first in the list", &list.proxies[0]),
    };
    let opts = match pick::options(cfg) {
        Ok(o) => o,
        Err(e) => return r.fail(format!("{e:#}")),
    };
    match cage_check::check_one(proxy, &opts).await {
        Ok(d) => r.ok(format!("{name}, {proxy}: responds in {}", ui::duration(d))),
        Err(e) => r.warn(format!("{name}, {proxy}: {e}. To check the whole list: cage start --check")),
    }
}

fn check_clipboard(cfg: &Config, r: &mut Report) {
    if !cfg.clipboard.enabled {
        return r.ok("turned off in the config");
    }
    match HostClipboard.has_image() {
        Ok(true) => r.ok("available, there is an image in it now"),
        Ok(false) => r.ok("available, there is no image in it now"),
        Err(e @ ClipError::Unsupported) => r.warn(e),
        Err(e) => r.fail(e),
    }
}
