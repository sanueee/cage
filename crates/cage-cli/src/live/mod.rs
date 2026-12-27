//! `cage logs --live`: the sandbox's network in real time.
//!
//! `tail` reads the log, `model` turns events into numbers and rows, `view`
//! with `chart` and `panels` draws them, `input` holds what the user chose.

mod chart;
mod input;
mod model;
mod panels;
pub mod tail;
pub mod text;
mod view;

use std::{
    net::{IpAddr, Ipv4Addr, TcpListener},
    path::PathBuf,
    process::ExitCode,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use anyhow::Context;
use cage_core::state::{self, Session};
use chrono::{Local, Utc};
use crossterm::event::{self, Event};
use ratatui::DefaultTerminal;

use crate::{App, signals::Signals};
use input::Ui;
use model::Model;
use tail::{Follower, Item};
use view::Screen;

const TICK: Duration = Duration::from_millis(200);
const PORT_CHECK: Duration = Duration::from_secs(5);
const EXIT_LIMIT: Duration = Duration::from_secs(1);

pub fn run(app: &App, failed_only: bool) -> anyhow::Result<ExitCode> {
    let mut signals = Signals::listen()?;
    let stop = Arc::new(AtomicBool::new(false));
    let task = tokio::spawn({
        let stop = stop.clone();
        async move {
            signals.next().await;
            stop.store(true, Relaxed);
            // `watch` stops by itself unless its terminal is gone: crossterm
            // then spins inside `poll` forever.
            tokio::time::sleep(EXIT_LIMIT).await;
            std::process::exit(1);
        }
    });
    // Read before the screen is taken over: a log can be large or unreadable.
    let mut source = Source::new(app);
    source.update()?;

    // `try_init` also installs a panic hook that restores the terminal.
    let result = ratatui::try_init()
        .context("failed to prepare the terminal")
        .and_then(|mut terminal| watch(&mut terminal, app, &mut source, Ui::new(failed_only), &stop));
    ratatui::restore();
    task.abort();
    result.map(|()| ExitCode::SUCCESS)
}

fn watch(
    terminal: &mut DefaultTerminal,
    app: &App,
    source: &mut Source,
    mut ui: Ui,
    stop: &AtomicBool,
) -> anyhow::Result<()> {
    let mut clock = Utc::now();
    while !stop.load(Relaxed) {
        if !ui.paused {
            source.update()?;
            clock = Utc::now();
        }
        let screen = Screen {
            profile: app.profile.as_str(),
            model: &source.model,
            now: source.model.moment(clock),
            clock: |t| t.with_timezone(&Local).naive_local(),
        };
        terminal.draw(|frame| view::draw(frame, &mut ui, &screen))?;

        let mut wait = TICK;
        while event::poll(wait)? {
            if let Event::Key(key) = event::read()?
                && ui.key(key).is_break()
            {
                return Ok(());
            }
            // Take everything that is ready, then draw once.
            wait = Duration::ZERO;
        }
    }
    Ok(())
}

/// Keeps the model up to date with the files of one profile.
struct Source {
    log: PathBuf,
    follower: Follower,
    sessions: SessionFile,
    model: Model,
}

impl Source {
    fn new(app: &App) -> Self {
        let log = app.paths.log_file(&app.profile);
        let bind = app.load().map_or(Ipv4Addr::LOCALHOST.into(), |cfg| cfg.network.bind);
        let sessions =
            SessionFile { path: app.paths.session_file(&app.profile), bind, last_check: None, abandoned: None };
        Self { follower: Follower::from_start(&log), log, sessions, model: Model::default() }
    }

    fn update(&mut self) -> anyhow::Result<()> {
        let Self { log, follower, sessions, model } = self;
        model.set_session(sessions.current());
        follower
            .poll(|item| match item {
                Item::Line(line) => {
                    if let Ok(event) = serde_json::from_slice(line) {
                        model.apply(&event);
                    }
                }
                Item::Restarted => {
                    model.set_session(sessions.current());
                    model.log_restarted();
                }
            })
            .with_context(|| format!("failed to read the log {}", log.display()))
    }
}

struct SessionFile {
    path: PathBuf,
    bind: IpAddr,
    last_check: Option<Instant>,
    /// Left behind by a `cage start` that was killed.
    abandoned: Option<Session>,
}

impl SessionFile {
    fn current(&mut self) -> Option<Session> {
        let session: Session = state::read(&self.path)?;
        if self.last_check.is_none_or(|t| t.elapsed() >= PORT_CHECK) {
            self.last_check = Some(Instant::now());
            // The bridge would log a connection without a token as a failure,
            // which would then show up right here. Taking its port instead
            // succeeds only when the bridge is gone, and leaves no trace.
            if TcpListener::bind((self.bind, session.proxy_port)).is_ok() {
                self.abandoned = Some(session.clone());
            }
        }
        (self.abandoned.as_ref() != Some(&session)).then_some(session)
    }
}
