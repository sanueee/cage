//! `cage profile`: list, select and remove profiles.

use std::{io::Write, process::ExitCode};

use anyhow::{Context, bail};
use cage_core::{
    Config, Paths, ProfileName,
    store::{self, Settings, StoreError},
};
use cage_docker::{Docker, EngineError};
use unicode_width::UnicodeWidthStr;

use crate::{
    App, ProfileCommand, session, ui,
    wizard::{
        prompt,
        secrets::{delete_entries, unused_entries},
        summary::route_name,
        text::{pad, plural},
    },
};

pub async fn run(app: &App, args: ProfileCommand) -> anyhow::Result<ExitCode> {
    match args {
        ProfileCommand::List => list(&app.paths),
        ProfileCommand::Use { name } => select(&app.paths, &name),
        ProfileCommand::Remove { name } => {
            ui::require_terminal()?;
            ui::setup_prompts();
            let target = App { paths: app.paths.clone(), profile: name };
            match remove(&target).await {
                Ok(true) => Ok(ExitCode::SUCCESS),
                Ok(false) => {
                    ui::note("nothing was removed");
                    Ok(ExitCode::from(130))
                }
                Err(e) if e.is::<prompt::Interrupted>() => {
                    ui::note("nothing was removed");
                    Ok(ExitCode::from(130))
                }
                Err(e) => Err(e),
            }
        }
    }
}

/// The profile used without `--profile`.
fn default_name(paths: &Paths) -> anyhow::Result<String> {
    let saved = Settings::load(paths)?.default_profile;
    Ok(saved.unwrap_or_else(|| ProfileName::default().to_string()))
}

fn short_summary(cfg: &Config) -> String {
    let folders = match cfg.mounts.len() {
        0 => "no folders".to_owned(),
        n => plural(n, ["folder", "folders"]),
    };
    let proxy = if cfg.proxy.source.is_none() { "no proxy" } else { route_name(cfg.routing.default) };
    let agents: Vec<_> = cfg.agents.iter().map(|a| a.command.as_str()).collect();
    let agents = if agents.is_empty() { "no agents".to_owned() } else { agents.join(", ") };
    format!("{folders}, {proxy}, {agents}")
}

/// A saved profile as lists show it.
pub struct Row {
    pub name: ProfileName,
    pub default: bool,
    pub summary: Result<String, StoreError>,
}

pub fn rows(paths: &Paths) -> anyhow::Result<Vec<Row>> {
    let default = default_name(paths)?;
    let row = |name: ProfileName| Row {
        default: name.as_str() == default,
        summary: store::load(&paths.profile_file(&name)).map(|cfg| short_summary(&cfg)),
        name,
    };
    Ok(store::list_profiles(paths)?.into_iter().map(row).collect())
}

fn list(paths: &Paths) -> anyhow::Result<ExitCode> {
    let rows = rows(paths)?;
    if rows.is_empty() {
        ui::note("no profiles yet, create the first one: cage init");
        return Ok(ExitCode::SUCCESS);
    }
    let column = rows.iter().map(|r| r.name.as_str().width()).max().unwrap_or(0) + 2;
    for Row { name, default, summary } in &rows {
        let marker = if *default { ui::paint(ui::DIM, "  (default)") } else { String::new() };
        match summary {
            Ok(summary) => {
                // A closed pipe (`cage profile list | head -1`) is not an error.
                let _ = writeln!(anstream::stdout(), "{}{summary}{marker}", pad(name.as_str(), column));
            }
            // The file is in the message, so it can be opened and fixed.
            Err(e) => ui::fail(format!("{name}{marker}: {}", e.to_string().trim_end())),
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn select(paths: &Paths, name: &ProfileName) -> anyhow::Result<ExitCode> {
    if !paths.profile_file(name).exists() {
        bail!("there is no profile `{name}`. To list the profiles: cage profile list");
    }
    Settings::update(paths, |s| s.default_profile = Some(name.to_string()))?;
    ui::ok(format!("profile {name} is now the default"));
    Ok(ExitCode::SUCCESS)
}

fn home_volume(profile: &ProfileName, cfg: Option<&Config>) -> String {
    match cfg {
        Some(c) if !c.volumes.home.is_empty() => c.volumes.home.clone(),
        _ => format!("{}-home", profile.project()),
    }
}

/// Another profile can point to the same volume by name.
fn volume_users(paths: &Paths, volume: &str, except: &ProfileName) -> Vec<String> {
    let names = store::list_profiles(paths).unwrap_or_default();
    names
        .into_iter()
        .filter(|n| n != except)
        .filter(|n| home_volume(n, store::load(&paths.profile_file(n)).ok().as_ref()) == volume)
        .map(|n| n.to_string())
        .collect()
}

/// Who becomes the default after `removed`; `None` when nobody is left.
fn next_default(removed: &ProfileName, left: &[ProfileName]) -> Option<String> {
    let fallback = ProfileName::default();
    let mut left = left.iter().filter(|n| *n != removed);
    left.clone().find(|n| **n == fallback).or(left.next()).map(ToString::to_string)
}

/// Docker is optional here: a profile can be removed without it.
async fn docker() -> Result<Docker, EngineError> {
    let docker = Docker::locate()?;
    docker.info().await?;
    Ok(docker)
}

/// `false` when the user changed their mind; nothing is touched before the
/// last question is answered.
async fn remove(app: &App) -> anyhow::Result<bool> {
    let name = &app.profile;
    let file = app.paths.profile_file(name);
    if !file.exists() {
        bail!("there is no profile `{name}`. To list the profiles: cage profile list");
    }
    // A broken profile can be removed too.
    let cfg = store::load(&file).ok();
    let docker = docker().await;

    let has_session = app.paths.session_file(name).exists();
    let running = match &docker {
        Ok(d) if has_session => d.is_running(name).await?,
        _ => false,
    };
    if running || session::is_alive(app, &cfg.clone().unwrap_or_default()).await.is_some() {
        bail!(
            "a session of profile `{name}` is still open: exit the container, wait until cage start ends and try again"
        );
    }

    ui::title(format!("Removing profile {name}"));
    prompt::say(
        "This deletes the profile file, the network log and the Docker images. The mounted folders of this computer do not change.",
    );
    if prompt::confirm(&format!("Remove profile {name}?"), false)? != Some(true) {
        return Ok(false);
    }

    let volume = home_volume(name, cfg.as_ref());
    let users = volume_users(&app.paths, &volume, name);
    let mut doomed = None;
    if let Err(e) = &docker {
        ui::warn(format!("{e}. The images and the volume {volume} stay"));
    } else if !users.is_empty() {
        ui::note(format!("the volume {volume} stays, profiles that use it: {}", users.join(", ")));
    } else {
        prompt::say(&format!(
            "The home folder of the container is kept in the volume {volume}: agent sessions, account logins, history \
             and caches. Once deleted, they cannot be restored.",
        ));
        match prompt::confirm(&format!("Delete the volume {volume} as well?"), false)? {
            Some(true) => doomed = Some(volume.as_str()),
            Some(false) => ui::note(format!("the volume {volume} stays, a new profile {name} will pick it up")),
            None => return Ok(false),
        }
    }

    // Docker goes first: if it fails, the profile is still there for a retry.
    if let Ok(d) = &docker {
        d.down(name).await?;
        d.remove(name, doomed).await?;
    }
    if let Err(e) = delete_entries(&unused_entries(&app.paths, name, None)) {
        ui::warn(format!("an entry is left in the system password store: {e}"));
    }
    let state = app.paths.profile_state_dir(name);
    if state.exists() {
        std::fs::remove_dir_all(&state).with_context(|| format!("failed to delete {}", state.display()))?;
    }
    std::fs::remove_file(&file).with_context(|| format!("failed to delete {}", file.display()))?;
    ui::ok(format!("profile {name} removed"));

    let left = store::list_profiles(&app.paths)?;
    if default_name(&app.paths)? == name.as_str() {
        let next = next_default(name, &left);
        if let Some(next) = &next {
            ui::note(format!("the default profile is now {next}"));
        }
        Settings::update(&app.paths, |s| s.default_profile = next)?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(s: &str) -> ProfileName {
        s.parse().unwrap()
    }

    #[test]
    fn another_profile_becomes_the_default() {
        assert_eq!(next_default(&name("work"), &[name("a"), name("default")]).as_deref(), Some("default"));
        assert_eq!(next_default(&name("default"), &[name("a"), name("b")]).as_deref(), Some("a"));
        assert_eq!(next_default(&name("default"), &[]), None);
    }

    #[test]
    fn a_shared_home_volume_is_noticed() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        let mut shared = Config::default();
        shared.volumes.home = "cage-work-home".into();
        store::save(&paths.profile_file(&name("other")), &shared).unwrap();
        store::save(&paths.profile_file(&name("work")), &Config::default()).unwrap();
        assert_eq!(home_volume(&name("work"), None), "cage-work-home");
        assert_eq!(volume_users(&paths, "cage-work-home", &name("work")), ["other"]);
        assert!(volume_users(&paths, "cage-x-home", &name("work")).is_empty());
    }

    #[test]
    fn summary_is_one_short_line() {
        assert_eq!(short_summary(&Config::default()), "no folders, no proxy, no agents");
    }

    #[test]
    fn only_an_existing_profile_can_be_the_default() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        assert!(select(&paths, &name("work")).is_err());
        assert_eq!(default_name(&paths).unwrap(), "default");
        store::save(&paths.profile_file(&name("work")), &Config::default()).unwrap();
        let _ = select(&paths, &name("work")).unwrap();
        assert_eq!(default_name(&paths).unwrap(), "work");
    }
}
