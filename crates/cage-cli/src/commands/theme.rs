//! `cage theme`: shows the colour themes and remembers the chosen one.

use std::{io::Write, process::ExitCode};

use anyhow::Context;
use cage_core::{Paths, store::Settings};

use crate::{
    theme::{self, Colors, Screen, THEMES},
    ui::{self, BOLD, DIM, fg, paint},
};

pub fn run(paths: &Paths, chosen: Option<&str>) -> anyhow::Result<ExitCode> {
    let screen = Screen::detect(true);
    let mut out = String::new();
    if let Some(name) = chosen {
        let theme = theme::find(name).with_context(|| format!("there is no theme `{name}`"))?;
        Settings::update(paths, |s| s.theme = Some(name.to_owned()))?;
        ui::ok(format!("the theme is now {name}"));
        out += &sample(screen.colors(theme));
    } else {
        let saved = Settings::load(paths)?.theme;
        let current = saved.as_deref().unwrap_or(theme::DEFAULT);
        for theme in &THEMES {
            let colors = screen.colors(theme);
            let mark = if theme.name == current { " (current)" } else { "" };
            out += &format!("{}{mark}  {}\n", paint(fg(colors.accent).bold(), theme.name), paint(DIM, theme.about));
            out += &sample(colors);
            out.push('\n');
        }
        out += &format!("Choose one: {}\n", paint(ui::accent(), "cage theme NAME"));
    }
    // A closed pipe (`cage theme | head -1`) is not an error.
    let _ = write!(anstream::stdout(), "{out}");
    Ok(ExitCode::SUCCESS)
}

/// What is painted most often: a step of the wizard, a command, messages and
/// two rows of the dashboard.
fn sample(c: Colors) -> String {
    let [accent, good, caution, bad] = [c.accent, c.good, c.caution, c.bad].map(fg);
    let bar = |filled: usize| paint(accent, "━".repeat(filled)) + &paint(DIM, "─".repeat(16 - filled));
    let rows = [
        format!("{}  {}      {}", paint(accent, "2/8"), paint(BOLD, "Tools"), paint(accent, "cage start")),
        format!(
            "{} proxy responds   {} the IP changed   {} no response",
            paint(good, "[ ok ]"),
            paint(caution, "[warn]"),
            paint(bad, "[fail]")
        ),
        format!("api.example.com  {}   {}  17.5 MB", paint(accent, "[PROXY] "), bar(12)),
        format!("pypi.org         {}   {}   2.3 MB", paint(caution, "[DIRECT]"), bar(3)),
    ];
    rows.map(|row| format!("  {row}\n")).concat()
}
