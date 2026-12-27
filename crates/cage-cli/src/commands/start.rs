//! `cage start`: pick a proxy, raise the bridges, run a session, clean up.

use std::{path::Path, process::ExitCode};

use cage_core::{
    Config, Router,
    state::{self, ProfileState},
    validate,
};
use cage_docker::Docker;

use super::build;
use crate::{
    App, StartArgs,
    keys::{self, Answer},
    pick::{self, Picked},
    preflight::{self, ImageState},
    session::{self, Session},
    signals::{Signal, Signals},
    ui,
};

pub async fn run(app: &App, args: StartArgs) -> anyhow::Result<ExitCode> {
    ui::require_terminal()?;
    let cfg = preflight::checked_config(app)?;
    let docker = Docker::locate()?;
    let engine = docker.info().await?;
    let problems = preflight::engine_problems(&cfg, &engine);
    preflight::print_issues(&problems);
    if validate::has_errors(&problems) {
        anyhow::bail!("поправь лимиты: cage configure --profile {}", app.profile);
    }

    refuse_second_session(app, &cfg).await?;
    if docker.is_running(&app.profile).await? {
        ui::warn("найден контейнер от прерванной сессии, удаляю его");
        docker.down(&app.profile).await?;
    }
    if !ensure_image(app, &cfg, &docker).await? {
        return Ok(ExitCode::SUCCESS);
    }

    let state_file = app.paths.state_file(&app.profile);
    let picked = if Router::new(&cfg.routing)?.uses_proxy() {
        let known: ProfileState = state::read(&state_file).unwrap_or_default();
        match pick::pick(&cfg, &known, args.check).await? {
            Some(p) => Some(p),
            None => return Ok(ExitCode::SUCCESS),
        }
    } else {
        ui::note("по правилам маршрутизации прокси не используется: весь трафик идёт напрямую через хост");
        if keys::ask("Запустить?", "запустить", None, "выход")? != Answer::Yes {
            return Ok(ExitCode::SUCCESS);
        }
        None
    };
    remember(&state_file, picked.as_ref());

    // Every tunnel needs two descriptors, and macOS terminals allow only 256.
    #[cfg(unix)]
    let _ = rlimit::increase_nofile_limit(8192);

    // The questions above may have waited for an answer for hours.
    refuse_second_session(app, &cfg).await?;
    let mut signals = Signals::listen()?;
    ui::title("Запуск");
    let session = Session::open(app, &docker, &cfg, picked.as_ref()).await?;
    let result = run_session(app, &cfg, &docker, &session, &mut signals, args.command).await;
    ui::note("останавливаю контейнер и мосты");
    session.close().await;
    let code = result?;
    ui::ok("сессия завершена, контейнер и мосты остановлены");
    Ok(code)
}

/// A second session of the same profile would replace the container of the
/// first one.
async fn refuse_second_session(app: &App, cfg: &Config) -> anyhow::Result<()> {
    if session::is_alive(app, cfg).await.is_some() {
        anyhow::bail!("профиль `{0}` уже запущен, второй терминал открывает cage attach --profile {0}", app.profile);
    }
    Ok(())
}

/// Offers to build a missing or outdated image. `false` means the user
/// refused and there is nothing to run.
async fn ensure_image(app: &App, cfg: &Config, docker: &Docker) -> anyhow::Result<bool> {
    let wanted = preflight::write_artifacts(app, cfg)?;
    let (question, no) = match preflight::image_state(docker, app, &wanted).await? {
        ImageState::Fresh => return Ok(true),
        ImageState::Missing => ("Образ ещё не собран. Собрать сейчас?", "выход"),
        ImageState::Outdated => ("Состав образа в конфиге изменился. Пересобрать?", "запустить старый"),
    };
    let missing = no == "выход";
    match keys::ask(question, "собрать", None, no)? {
        Answer::Yes => {
            build::build(docker, app, false).await?;
            Ok(true)
        }
        _ => Ok(!missing),
    }
}

/// The last proxy is a convenience: failing to save it must not stop anyone.
fn remember(path: &Path, picked: Option<&Picked>) {
    let Some(p) = picked else { return };
    let new = ProfileState { last_proxy: Some(p.proxy.fingerprint()), last_ip: p.ip };
    if let Err(e) = state::write(path, &new) {
        ui::warn(format!("не удалось запомнить прокси: {e}"));
    }
}

async fn run_session(
    app: &App,
    cfg: &Config,
    docker: &Docker,
    session: &Session<'_>,
    signals: &mut Signals,
    command: Vec<String>,
) -> anyhow::Result<ExitCode> {
    session.describe();
    let build_dir = app.paths.build_dir(&app.profile);
    tokio::select! {
        up = async {
            session.up(&build_dir).await?;
            preflight::check_isolation(docker, app, cfg).await
        } => up?,
        _ = signals.next() => anyhow::bail!("запуск прерван"),
    }
    ui::ok(format!("контейнер {} работает", app.profile.project()));
    ui::note("ещё один терминал: cage attach    журнал сети: cage logs --live");
    println!();

    let argv = if command.is_empty() { vec![cfg.container.shell.clone()] } else { command };
    let status = tokio::select! {
        s = docker.exec(&app.profile, &argv) => s?,
        () = signals.terminated() => anyhow::bail!("терминал закрыт"),
    };
    wait_for_other_terminals(app, docker, signals).await?;
    Ok(exit_code(status))
}

/// Closing the first terminal must not silently kill work in the others.
async fn wait_for_other_terminals(app: &App, docker: &Docker, signals: &mut Signals) -> anyhow::Result<()> {
    let open = docker.open_terminals(&app.profile).await.unwrap_or(0);
    if open == 0 {
        return Ok(());
    }
    ui::warn(format!("в контейнере ещё открыто терминалов: {open}"));
    if keys::ask("Завершить сессию?", "завершить всё", None, "дождаться их закрытия")? == Answer::Yes
    {
        return Ok(());
    }
    ui::note("жду закрытия остальных терминалов, Ctrl+C завершит сессию сразу");
    loop {
        tokio::select! {
            s = signals.next() => {
                if s == Signal::Terminate {
                    anyhow::bail!("терминал закрыт");
                }
                return Ok(());
            }
            () = tokio::time::sleep(std::time::Duration::from_secs(2)) => {
                if docker.open_terminals(&app.profile).await.unwrap_or(0) == 0 {
                    return Ok(());
                }
            }
        }
    }
}

/// Passes the exit code of the program in the container on to the caller.
pub fn exit_code(status: std::process::ExitStatus) -> ExitCode {
    status.code().and_then(|c| u8::try_from(c).ok()).map_or(ExitCode::FAILURE, ExitCode::from)
}
