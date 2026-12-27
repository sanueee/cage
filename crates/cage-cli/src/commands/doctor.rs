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
        "cage {}, {} {}, профиль {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        app.profile
    ));

    ui::title("Docker");
    let docker = check_docker(&mut r).await;

    ui::title("Конфиг");
    let cfg = check_config(app, docker.as_ref().map(|(_, info)| info), &mut r);

    if let Some(cfg) = cfg {
        ui::title("Файлы и порты");
        check_files(app, &cfg, &mut r);
        let running = session::is_alive(app, &cfg).await;
        match &running {
            Some(s) => r.ok(format!("сессия запущена, процесс {}, порт моста {}", s.pid, s.proxy_port)),
            None => check_ports(&cfg, &mut r),
        }

        if let Some((docker, _)) = &docker {
            ui::title("Образ и контейнер");
            check_image(app, &cfg, docker, running.is_some(), &mut r).await;
        }

        ui::title("Прокси");
        check_proxy(app, &cfg, &mut r).await;

        ui::title("Буфер обмена");
        check_clipboard(&cfg, &mut r);
    }

    println!();
    match (r.failed, r.warned) {
        (0, 0) => ui::ok("всё в порядке"),
        (0, w) => ui::warn(format!("работать можно, предупреждений: {w}")),
        (f, w) => ui::fail(format!("проблем: {f}, предупреждений: {w}")),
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
    r.ok(format!("команда docker: {}", docker.bin.display()));
    match docker.info().await {
        Ok(i) => {
            r.ok(format!(
                "{}, Docker {}, Compose {}, ядер {}, память {}",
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
                ui::note(format!("создай профиль: cage init --profile {}", app.profile));
            }
            return None;
        }
    };
    r.ok(format!("прочитан: {}", path.display()));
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
        r.ok("ошибок нет");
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
        Ok(()) => r.ok(format!("служебная папка доступна для записи: {}", state_dir.display())),
        Err(e) => r.fail(format!("нет записи в {}: {e}", state_dir.display())),
    }
    for secret in [&cfg.proxy.source, &cfg.reputation.api_key] {
        #[cfg(unix)]
        if let Some(path) = secret.file_path() {
            use std::os::unix::fs::PermissionsExt;
            match std::fs::metadata(&path) {
                Ok(m) if m.permissions().mode() & 0o077 != 0 => r.warn(format!(
                    "файл с секретами читают другие пользователи, исправь: chmod 600 '{}'",
                    path.display()
                )),
                Ok(_) => r.ok(format!("файл с секретами закрыт от других: {}", path.display())),
                Err(e) => r.fail(format!("{}: {e}", path.display())),
            }
        }
        #[cfg(not(unix))]
        if let Some(path) = secret.file_path().filter(|p| !p.exists()) {
            r.fail(format!("файл не найден: {}", path.display()));
        }
    }
}

fn check_ports(cfg: &Config, r: &mut Report) {
    for (name, port) in [("proxy_port", cfg.network.proxy_port), ("clipboard_port", cfg.network.clipboard_port)] {
        match TcpListener::bind((cfg.network.bind, port)) {
            Ok(_) if port == 0 => r.ok(format!("network.{name}: порт выбирается при запуске")),
            Ok(_) => r.ok(format!("network.{name}: порт {port} свободен")),
            Err(e) => r.fail(format!("network.{name}: порт {port} недоступен ({e})")),
        }
    }
}

async fn check_image(app: &App, cfg: &Config, docker: &Docker, session_alive: bool, r: &mut Report) {
    match cage_docker::render(&app.profile, cfg, preflight::host_ids()) {
        // The reasons were already listed under "Конфиг".
        Err(_) => r.warn("образ не проверен: сначала исправь конфиг"),
        Ok(wanted) => match preflight::image_state(docker, app, &wanted).await {
            Ok(ImageState::Fresh) => r.ok("образ собран и соответствует конфигу"),
            Ok(ImageState::Outdated) => r.warn("образ собран по старой версии конфига, обнови: cage build"),
            Ok(ImageState::Missing) => r.warn("образ ещё не собран: cage build"),
            Err(e) => r.fail(e),
        },
    }
    match docker.is_running(&app.profile).await {
        Ok(true) if !session_alive => {
            r.warn("контейнер остался от прерванной сессии, следующий cage start его удалит");
        }
        Ok(true) => match preflight::check_isolation(docker, app, cfg).await {
            Ok(()) => r.ok("контейнер работает"),
            Err(e) => r.fail(e),
        },
        Ok(false) => r.ok("контейнер не запущен"),
        Err(e) => r.fail(e),
    }
}

async fn check_proxy(app: &App, cfg: &Config, r: &mut Report) {
    if !Router::new(&cfg.routing).is_ok_and(|router| router.uses_proxy()) {
        r.ok("по правилам маршрутизации не нужен");
        return;
    }
    let list = match pick::load_list(cfg) {
        Ok(l) => l,
        Err(e) => return r.fail(format!("{e:#}")),
    };
    for (line, why) in &list.errors {
        r.warn(format!("строка {line}: {why}"));
    }
    if list.proxies.is_empty() {
        return r.fail("в списке нет ни одного прокси");
    }
    r.ok(format!("прокси в списке: {}", list.proxies.len()));
    let known: ProfileState = state::read(&app.paths.state_file(&app.profile)).unwrap_or_default();
    let last = list.proxies.iter().find(|p| Some(p.fingerprint()) == known.last_proxy);
    let (name, proxy) = match last {
        Some(p) => ("последний", p),
        None => ("первый в списке", &list.proxies[0]),
    };
    let opts = match pick::options(cfg) {
        Ok(o) => o,
        Err(e) => return r.fail(format!("{e:#}")),
    };
    match cage_check::check_one(proxy, &opts).await {
        Ok(d) => r.ok(format!("{name}, {proxy}: отвечает за {}", ui::duration(d))),
        Err(e) => r.warn(format!("{name}, {proxy}: {e}. Весь список проверит cage start --check")),
    }
}

fn check_clipboard(cfg: &Config, r: &mut Report) {
    if !cfg.clipboard.enabled {
        return r.ok("отключён в конфиге");
    }
    match HostClipboard.has_image() {
        Ok(true) => r.ok("доступен, сейчас в нём изображение"),
        Ok(false) => r.ok("доступен, изображения сейчас нет"),
        Err(e @ ClipError::Unsupported) => r.warn(e),
        Err(e) => r.fail(e),
    }
}
