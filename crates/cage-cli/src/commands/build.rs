//! `cage build`: generate artefacts and build the image.

use std::{process::ExitCode, time::Instant};

use cage_docker::Docker;

use crate::{App, BuildArgs, preflight, ui};

pub async fn run(app: &App, args: BuildArgs) -> anyhow::Result<ExitCode> {
    let cfg = preflight::checked_config(app)?;
    preflight::write_artifacts(app, &cfg)?;
    let dir = app.paths.build_dir(&app.profile);
    if args.dry_run {
        ui::ok(format!("файлы сгенерированы: {}", dir.display()));
        return Ok(ExitCode::SUCCESS);
    }
    let docker = Docker::locate()?;
    docker.info().await?;
    build(&docker, app, args.no_cache).await?;
    ui::note(format!("запуск: cage start --profile {}", app.profile));
    Ok(ExitCode::SUCCESS)
}

/// Builds from the artefacts already written to the build directory.
pub async fn build(docker: &Docker, app: &App, no_cache: bool) -> anyhow::Result<()> {
    ui::title(format!("Сборка образа для профиля {}", app.profile));
    let started = Instant::now();
    docker.build(&app.profile, &app.paths.build_dir(&app.profile), no_cache).await?;
    ui::ok(format!("образ собран за {}", ui::duration(started.elapsed())));
    Ok(())
}
