//! Building blocks of `cage init` and `cage configure`: pure logic that can be
//! tested, and thin section editors that only ask questions.

use std::process::ExitCode;

use cage_core::{
    Config, Paths, ProfileName,
    validate::{Severity, validate_static},
};

use crate::{App, BuildArgs, commands, ui};

pub mod paths;
pub mod presets;
pub mod prompt;
pub mod secrets;
pub mod sections;
pub mod summary;
pub mod text;

/// Everything an editor needs besides the draft of the config.
pub struct Wizard<'a> {
    pub paths: &'a Paths,
    pub profile: &'a ProfileName,
    pub pending: secrets::Pending,
}

impl<'a> Wizard<'a> {
    pub fn new(app: &'a App) -> Self {
        Self { paths: &app.paths, profile: &app.profile, pending: Default::default() }
    }
}

/// Ends a command that was left before saving. Real errors pass through.
pub fn cancelled(result: anyhow::Result<()>) -> anyhow::Result<ExitCode> {
    match result {
        Err(e) if !e.is::<prompt::Interrupted>() => Err(e),
        _ => {
            ui::note("nothing was saved");
            Ok(ExitCode::from(130))
        }
    }
}

/// The profile is saved by now, so neither Esc nor a failed build is an error
/// of the wizard itself.
pub async fn offer_build(app: &App, why: &str) -> anyhow::Result<ExitCode> {
    prompt::say(why);
    let build = prompt::confirm("Build the image now?", true)
        .or_else(|e| if e.is::<prompt::Interrupted>() { Ok(None) } else { Err(e) })?;
    if build == Some(true) {
        let result = commands::build::run(app, BuildArgs::default()).await;
        if result.is_err() {
            ui::note(format!("the profile is saved, the build can be repeated: cage build --profile {}", app.profile));
        }
        return result;
    }
    ui::note(format!("build the image: cage build --profile {}", app.profile));
    ui::note(format!("start working: cage start --profile {}", app.profile));
    Ok(ExitCode::SUCCESS)
}

/// Applies `change` to a copy and asks the shared rules about `key`, so that a
/// prompt never accepts what saving would refuse.
pub fn check_draft(cfg: &Config, key: &str, change: impl FnOnce(&mut Config)) -> Result<(), String> {
    let mut draft = cfg.clone();
    change(&mut draft);
    let error = validate_static(&draft).into_iter().find(|i| i.severity == Severity::Error && i.key == key);
    error.map_or(Ok(()), |i| Err(i.message))
}
