//! `cage init`: the step-by-step wizard.

use std::process::ExitCode;

use anyhow::Context;
use cage_core::{
    Config,
    store::{self, Settings},
    validate,
};

use crate::{
    App, InitArgs, preflight, ui,
    wizard::{
        self, Wizard, prompt,
        sections::{self, for_this_machine, routing_first_run},
        summary::{Section, brief, overview},
        text::wrap,
    },
};

const STEPS: [(Section, &str); 6] = [
    (
        Section::Folders,
        "The container sees only the folders of this computer that you mount here. It has no access to anything else.",
    ),
    (Section::Tools, "What to install into the image. The programs survive a restart of the container."),
    (
        Section::Proxy,
        "Which SOCKS5 proxies to reach the internet through. The list stays on this computer, the container does not see it.",
    ),
    (Section::Routing, "Which sites to open through the proxy and which directly."),
    (
        Section::Reputation,
        "At startup cage can ask an external service whether the IP of the proxy is on any blocklists.",
    ),
    (Section::Limits, "How much of this computer's resources the container may use."),
];

pub async fn run(app: &App, args: InitArgs) -> anyhow::Result<ExitCode> {
    ui::require_terminal()?;
    ui::setup_prompts();
    let file = app.paths.profile_file(&app.profile);
    if file.exists() && !args.force {
        anyhow::bail!(
            "profile `{0}` already exists: {1}\nChange it: cage configure --profile {0}\nCreate it again: cage init --force --profile {0}",
            app.profile,
            file.display()
        );
    }
    match create(app) {
        Ok(true) => wizard::offer_build(app, "The first build takes a few minutes.").await,
        other => wizard::cancelled(other.map(drop)),
    }
}

/// `true` when the profile has been saved.
fn create(app: &App) -> anyhow::Result<bool> {
    ui::title(format!("New profile {}", app.profile));
    prompt::say(
        "Six short steps: folders, tools, proxy, routes, IP check and limits. On the seventh you see the summary \
         and decide whether to save it. Nothing is written before that: Esc goes one step back or leaves the \
         wizard, Ctrl+C leaves at once.",
    );
    let mut cfg = Config { resources: for_this_machine(), ..Config::default() };
    let mut wiz = Wizard::new(app);

    let mut n = 0;
    while let Some((section, about)) = STEPS.get(n) {
        ui::step(n + 1, STEPS.len() + 1, section.title(), &wrap(about, prompt::width()));
        let done = match section {
            Section::Routing => routing_first_run(&mut cfg)?,
            _ => sections::edit(*section, &mut cfg, &mut wiz)?,
        };
        if done {
            n += 1;
        } else {
            match ask_way_out(n)? {
                Some(next) => n = next,
                None => return Ok(false),
            }
        }
    }
    confirm_and_save(app, &mut cfg, &mut wiz)
}

/// The step to continue with after Esc, `None` to leave the wizard.
fn ask_way_out(n: usize) -> anyhow::Result<Option<usize>> {
    let mut options = vec![(Some(n), "Continue this step".into(), String::new())];
    if n > 0 {
        options.push((Some(n - 1), "Go one step back".into(), STEPS[n - 1].0.title().into()));
    }
    options.push((None, "Leave without saving".into(), String::new()));
    Ok(prompt::choose("What next?", options, 0)?.flatten())
}

#[derive(Clone, Copy)]
enum Final {
    Save,
    Fix,
    Leave,
}

fn confirm_and_save(app: &App, cfg: &mut Config, wiz: &mut Wizard) -> anyhow::Result<bool> {
    loop {
        let total = STEPS.len() + 1;
        ui::step(total, total, "Summary", "Any section can be changed now or later.");
        prompt::show_table(&overview(cfg, &STEPS.map(|s| s.0)));
        let issues = validate::validate(cfg, &app.paths);
        preflight::print_issues(&issues);

        let mut options = Vec::new();
        if !validate::has_errors(&issues) {
            options.push((Final::Save, "Save".to_owned(), String::new()));
        }
        options.push((Final::Fix, "Fix a section".into(), String::new()));
        options.push((Final::Leave, "Leave without saving".into(), String::new()));
        match prompt::choose("What next?", options, 0)? {
            Some(Final::Save) => match save(app, cfg, wiz) {
                Ok(()) => return Ok(true),
                Err(e) => ui::fail(format!("profile not saved: {e:#}")),
            },
            Some(Final::Fix) => {
                let menu = STEPS.iter().map(|(s, _)| (*s, s.title().into(), brief(*s, cfg))).collect();
                if let Some(section) = prompt::choose("Section:", menu, 0)? {
                    sections::edit(section, cfg, wiz)?;
                }
            }
            None if prompt::confirm("Leave without saving?", false)? == Some(false) => {}
            Some(Final::Leave) | None => return Ok(false),
        }
    }
}

fn save(app: &App, cfg: &Config, wiz: &Wizard) -> anyhow::Result<()> {
    let created = wiz.pending.commit(cfg, &app.paths)?;
    let file = app.paths.profile_file(&app.profile);
    // `store::save` would merge into the file that `--force` must replace.
    store::write_private(&file, store::render_new(cfg).as_bytes())
        .with_context(|| format!("failed to write {}", file.display()))?;
    ui::ok(format!("profile saved: {}", file.display()));
    if let Some(list) = created {
        ui::warn(format!("write your proxies into the file {}, cage start does not run without them", list.display()));
    }
    let first = store::list_profiles(&app.paths)?.iter().all(|p| *p == app.profile);
    if first {
        Settings::update(&app.paths, |s| s.default_profile = Some(app.profile.to_string()))?;
    }
    Ok(())
}
