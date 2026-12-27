//! `cage theme`: shows the colour themes and remembers the chosen one. The
//! first launch of `cage` asks for it too.

use std::{io::Write, process::ExitCode};

use anstream::{AutoStream, ColorChoice};
use anyhow::Context;
use cage_core::{Paths, store::Settings};

use crate::{
    theme::{self, Colors, Screen, THEMES},
    ui::{self, BOLD, DIM, fg, paint},
    wizard::prompt,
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

/// Asks until a theme is chosen once; Esc puts it off until the next time.
/// Nothing is asked where nobody can answer or the themes would look the same.
pub fn ask_once(paths: &Paths) -> anyhow::Result<()> {
    let coloured = AutoStream::choice(&std::io::stdout()) != ColorChoice::Never;
    if Settings::load(paths)?.theme.is_some() || !coloured || ui::require_terminal().is_err() {
        return Ok(());
    }
    let screen = Screen::detect(true);
    if !screen.shows_themes() {
        return Ok(());
    }
    ui::setup_prompts();
    ui::title("Before you start, choose the colours");
    prompt::say("They are used in the messages, the wizard and the dashboard. To change them later: cage theme");
    let options = THEMES.iter().map(|t| (t, t.name.to_owned(), short_sample(screen.colors(t)))).collect();
    if let Some(theme) = prompt::choose("Theme:", options, 0)? {
        theme::switch_to(theme);
        if let Err(e) = Settings::update(paths, |s| s.theme = Some(theme.name.to_owned())) {
            ui::warn(format!("the choice was not saved: {e}"));
        }
    }
    let _ = writeln!(anstream::stdout());
    Ok(())
}

/// One menu line that still fits a window of 60 columns.
fn short_sample(c: Colors) -> String {
    let [accent, good, caution, bad] = [c.accent, c.good, c.caution, c.bad].map(fg);
    format!(
        "{}  {}  {}  {}",
        paint(accent, "[PROXY] ━━━━━━"),
        paint(good, "[ ok ]"),
        paint(caution, "[warn]"),
        paint(bad, "[fail]")
    )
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

#[cfg(test)]
mod tests {
    use unicode_width::UnicodeWidthStr;

    use super::*;

    #[test]
    fn a_menu_line_fits_sixty_columns() {
        let names = THEMES.iter().map(|t| t.name.width()).max().unwrap();
        let line = short_sample(theme::colors());
        let sample = anstream::adapter::strip_str(&line).to_string();
        // The cursor and the gap after the name take two columns each.
        assert!(2 + names + 2 + sample.width() <= 60, "{sample}");
    }
}
