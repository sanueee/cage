//! `cage attach`: one more terminal in a running sandbox.

use std::process::ExitCode;

use cage_docker::Docker;

use super::start::exit_code;
use crate::{App, AttachArgs, session, ui};

pub async fn run(app: &App, args: AttachArgs) -> anyhow::Result<ExitCode> {
    let cfg = app.load()?;
    let docker = Docker::locate()?;
    if !docker.is_running(&app.profile).await? {
        anyhow::bail!("profile `{0}` is not running, start it first: cage start --profile {0}", app.profile);
    }
    if session::is_alive(app, &cfg).await.is_none() {
        ui::warn("the window with cage start is closed, so the container has no network; restart it: cage start");
    }
    let argv = if args.command.is_empty() { vec![cfg.container.shell] } else { args.command };
    // Ctrl+C belongs to the program in the container, not to this process.
    let _signals = crate::signals::Signals::listen()?;
    Ok(exit_code(docker.exec(&app.profile, &argv).await?))
}
