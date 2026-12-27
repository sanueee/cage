//! `cage build`: generate artefacts and build the image.

use std::{process::ExitCode, time::Instant};

use cage_docker::Docker;

use crate::{App, BuildArgs, preflight, ui};

pub async fn run(app: &App, args: BuildArgs) -> anyhow::Result<ExitCode> {
    let cfg = preflight::checked_config(app)?;
    preflight::write_artifacts(app, &cfg)?;
    let dir = app.paths.build_dir(&app.profile);
    if args.dry_run {
        ui::ok(format!("files generated: {}", dir.display()));
        return Ok(ExitCode::SUCCESS);
    }
    let docker = Docker::locate()?;
    docker.info().await?;
    build(&docker, app, args.no_cache).await?;
    ui::note(format!("start it: cage start --profile {}", app.profile));
    Ok(ExitCode::SUCCESS)
}

/// Builds from the artefacts already written to the build directory.
pub async fn build(docker: &Docker, app: &App, no_cache: bool) -> anyhow::Result<()> {
    ui::title(format!("Building the image for profile {}", app.profile));
    let started = Instant::now();
    docker.build(&app.profile, &app.paths.build_dir(&app.profile), no_cache).await?;
    ui::ok(format!("image built in {}", ui::duration(started.elapsed())));
    Ok(())
}
