//! `cage init`: the step-by-step wizard.

use std::process::ExitCode;

use anyhow::Context;
use cage_core::{
    Config, ProfileName,
    store::{self, Settings},
    validate,
};

use crate::{
    App, InitArgs, preflight, ui,
    wizard::{
        self, Wizard, prompt,
        sections::{self, container_first_run, for_this_machine, routing_first_run},
        summary::{Section, brief, overview},
        text::wrap,
    },
};

const STEPS: [(Section, &str); 7] = [
    // Comes first: the paths of the folders start with the home folder of the user.
    (
        Section::Container,
        "The user name and the host name inside the container. Every prompt there starts with them: user@host.",
    ),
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

/// The steps and the summary after them.
const PAGES: usize = STEPS.len() + 1;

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
    let mut cfg = Config { resources: for_this_machine(), ..Config::default() };
    let mut wiz = Wizard::new(app);

    let mut n = 0;
    while n < STEPS.len() {
        if run_step(n, true, &mut cfg, &mut wiz)? {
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

/// Shows the page of a step and asks its questions; `false` means Esc. On the
/// first run some steps ask in a guided order, later they are plain menus.
fn run_step(n: usize, first_run: bool, cfg: &mut Config, wiz: &mut Wizard) -> anyhow::Result<bool> {
    let (section, about) = STEPS[n];
    turn_page(wiz.profile)?;
    if first_run && n == 0 {
        prompt::say(
            "The wizard goes through a few short steps and ends with a summary, where you decide whether to save the \
             profile. Nothing is written before that: Esc goes one step back or leaves the wizard, Ctrl+C leaves at \
             once.",
        );
    }
    ui::step(n + 1, PAGES, section.title(), &wrap(about, prompt::width()));
    let done = match section {
        Section::Container if first_run => container_first_run(cfg)?,
        Section::Routing if first_run => routing_first_run(cfg)?,
        _ => sections::edit(section, cfg, wiz)?,
    };
    if section == Section::Routing && cfg.proxy.source.is_none() {
        // The page says that there is nothing to choose and asks no question,
        // so nothing else would keep it on the screen.
        wait_for_enter()?;
    }
    Ok(done)
}

/// The next page must not take away a warning that nobody had time to read.
fn turn_page(profile: &ProfileName) -> anyhow::Result<()> {
    if ui::has_unread() {
        wait_for_enter()?;
    }
    ui::page(format!("New profile {profile}"));
    Ok(())
}

fn wait_for_enter() -> anyhow::Result<()> {
    prompt::text("Press Enter to continue", "", "", |_| Ok(())).map(drop)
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
        turn_page(wiz.profile)?;
        ui::step(PAGES, PAGES, "Summary", "Any section can be changed now or later.");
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
                let menu = STEPS.iter().enumerate().map(|(n, (s, _))| (n, s.title().into(), brief(*s, cfg))).collect();
                if let Some(n) = prompt::choose("Section:", menu, 0)? {
                    run_step(n, false, cfg, wiz)?;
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
