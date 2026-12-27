//! `cage configure`: a menu over every section of the profile. Edits stay in
//! memory until the user has seen the list of changes.

use std::process::ExitCode;

use cage_core::{Config, store, validate};

use crate::{
    App, preflight, session, ui,
    wizard::{
        self, Wizard, prompt,
        secrets::{delete_entries, refers, unused_entries},
        sections,
        summary::{Section, brief, changes, needs_rebuild},
    },
};

pub async fn run(app: &App) -> anyhow::Result<ExitCode> {
    ui::require_terminal()?;
    ui::setup_prompts();
    let old = app.load()?;
    ui::title(format!("Profile {}", app.profile));
    if session::is_alive(app, &old).await.is_some() {
        ui::warn("a session of this profile is open now: the changes take effect from the next cage start");
    }
    match edit(app, &old) {
        Ok(Outcome::Unchanged) => {
            ui::note("no changes");
            Ok(ExitCode::SUCCESS)
        }
        Ok(Outcome::Saved(new)) if needs_rebuild(&app.profile, &old, &new) => {
            wizard::offer_build(app, "What the image contains has changed, it needs a rebuild.").await
        }
        Ok(Outcome::Saved(_)) => Ok(ExitCode::SUCCESS),
        Ok(Outcome::Discarded) => wizard::cancelled(Ok(())),
        Err(e) => wizard::cancelled(Err(e)),
    }
}

enum Outcome {
    Unchanged,
    Saved(Box<Config>),
    Discarded,
}

#[derive(Clone, Copy)]
enum Item {
    Section(Section),
    File,
    Done,
}

fn edit(app: &App, old: &Config) -> anyhow::Result<Outcome> {
    let mut cfg = old.clone();
    let mut wiz = Wizard::new(app);
    let mut start = 0;
    loop {
        let mut menu: Vec<_> =
            Section::ALL.iter().map(|s| (Item::Section(*s), s.title().to_owned(), brief(*s, &cfg))).collect();
        menu.push((Item::File, "Profile file".into(), "show the path for editing by hand".into()));
        menu.push((Item::Done, "Done".into(), "check and save".into()));
        match prompt::choose("What to change?", menu, start)? {
            Some(Item::Section(section)) => {
                start = Section::ALL.iter().position(|s| *s == section).unwrap_or(0);
                sections::edit(section, &mut cfg, &mut wiz)?;
            }
            Some(Item::File) => {
                prompt::say(&app.paths.profile_file(&app.profile).display().to_string());
                prompt::say(
                    "Finish this menu first, then open the file: otherwise some edits will overwrite the others.",
                );
            }
            Some(Item::Done) | None => {
                if let Some(outcome) = finish(app, old, &cfg, &wiz)? {
                    return Ok(outcome);
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Final {
    Save,
    Back,
    Leave,
}

/// `None` returns to the menu with every edit in place.
fn finish(app: &App, old: &Config, cfg: &Config, wiz: &Wizard) -> anyhow::Result<Option<Outcome>> {
    let mut rows: Vec<(String, String)> = Vec::new();
    let mut last = None;
    for (section, text) in changes(old, cfg) {
        let title = if last == Some(section) { "" } else { section.title() };
        rows.push((title.into(), text));
        last = Some(section);
    }
    rows.extend(wiz.pending.planned(cfg, &app.paths).into_iter().map(|p| ("To be written".into(), p)));
    if rows.is_empty() {
        return Ok(Some(Outcome::Unchanged));
    }
    ui::title("Changes");
    prompt::show_table(&rows);

    let issues = validate::validate(cfg, &app.paths);
    preflight::print_issues(&issues);
    let mut options = Vec::new();
    if validate::has_errors(&issues) {
        prompt::say(
            "The profile cannot be saved with these errors. Your edits are not lost: go back to the menu and fix the section.",
        );
    } else {
        options.push((Final::Save, "Save".to_owned(), String::new()));
    }
    options.push((Final::Back, "Back to the menu".into(), String::new()));
    options.push((Final::Leave, "Leave without saving".into(), String::new()));
    match prompt::choose("What next?", options, 0)? {
        Some(Final::Save) => match save(app, old, cfg, wiz) {
            Ok(true) => Ok(Some(Outcome::Saved(Box::new(cfg.clone())))),
            Ok(false) => Ok(None),
            Err(e) if e.is::<prompt::Interrupted>() => Err(e),
            Err(e) => {
                ui::fail(format!("profile not saved: {e:#}"));
                Ok(None)
            }
        },
        Some(Final::Leave) => Ok(Some(Outcome::Discarded)),
        Some(Final::Back) | None => Ok(None),
    }
}

/// `false` when the user prefers the edits made in the file meanwhile.
fn save(app: &App, old: &Config, cfg: &Config, wiz: &Wizard) -> anyhow::Result<bool> {
    let file = app.paths.profile_file(&app.profile);
    if store::load(&file).is_ok_and(|now| now != *old) {
        ui::warn("the profile file changed while the menu was open");
        if prompt::confirm("Replace those edits with yours?", false)? != Some(true) {
            return Ok(false);
        }
    }
    let created = wiz.pending.commit(cfg, &app.paths)?;
    store::save(&file, cfg)?;
    ui::ok(format!("profile saved: {}", file.display()));
    if let Some(list) = created {
        ui::warn(format!("write your proxies into the file {}, cage start does not run without them", list.display()));
    }
    let mut stale = unused_entries(&app.paths, &app.profile, Some(cfg));
    stale.retain(|name| refers(old, name));
    if let Err(e) = delete_entries(&stale) {
        ui::warn(format!("an old entry is left in the system password store: {e}"));
    }
    Ok(true)
}
