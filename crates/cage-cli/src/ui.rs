//! Shared look of the terminal output. Text labels instead of symbols, colour
//! only where it adds meaning. `anstream` drops styling when the output is not
//! a terminal or `NO_COLOR` is set.

use std::{
    fmt::Display,
    io::{IsTerminal, Write},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use anstyle::{Color, RgbColor, Style};
use clap::builder::Styles;
use crossterm::{cursor::MoveTo, style::Print, terminal};
use inquire::ui::{Color as InquireColor, ErrorMessageRenderConfig, RenderConfig, StyleSheet, Styled};

use crate::theme;

pub const DIM: Style = Style::new().dimmed();
pub const BOLD: Style = Style::new().bold();

pub const fn fg(color: Color) -> Style {
    Style::new().fg_color(Some(color))
}

pub fn accent() -> Style {
    fg(theme::colors().accent)
}

pub fn good() -> Style {
    fg(theme::colors().good)
}

pub fn caution() -> Style {
    fg(theme::colors().caution)
}

pub fn bad() -> Style {
    fg(theme::colors().bad)
}

pub fn paint(style: Style, text: impl Display) -> String {
    format!("{style}{text}{style:#}")
}

/// Colours of `--help` and of the errors about the command line.
pub fn help_styles() -> Styles {
    Styles::plain()
        .header(accent().bold())
        .usage(accent().bold())
        .literal(accent())
        .placeholder(DIM)
        .context(DIM)
        .error(bad().bold())
        .valid(good())
        .invalid(caution())
}

/// A warning or an error is on the screen and no question was answered since.
static UNREAD: AtomicBool = AtomicBool::new(false);

/// Whether the last warning or error would be gone unread if the page turned
/// now. An answered question clears it: the message stood right above it.
pub fn has_unread() -> bool {
    UNREAD.load(Ordering::Relaxed)
}

// Write errors are ignored on purpose. `println!` panics when the terminal
// window is already closed, and that is exactly when the cleanup has to run.

pub fn ok(msg: impl Display) {
    let _ = writeln!(anstream::stdout(), "{} {msg}", paint(good(), "[ ok ]"));
}

pub fn warn(msg: impl Display) {
    UNREAD.store(true, Ordering::Relaxed);
    let _ = writeln!(anstream::stderr(), "{} {msg}", paint(caution(), "[warn]"));
}

pub fn fail(msg: impl Display) {
    UNREAD.store(true, Ordering::Relaxed);
    let _ = writeln!(anstream::stderr(), "{} {msg}", paint(bad(), "[fail]"));
}

/// Secondary information, aligned with the labelled lines.
pub fn note(msg: impl Display) {
    let _ = writeln!(anstream::stdout(), "       {}", paint(DIM, msg));
}

pub fn title(msg: impl Display) {
    let _ = writeln!(anstream::stdout(), "\n{}", paint(accent().bold(), msg));
}

/// Starts a clean page with a heading. The old page is not erased but pushed up
/// into the scrollback: as many line breaks as there are rows move everything
/// down to the cursor out of the window.
pub fn page(heading: impl Display) {
    let mut out = std::io::stdout();
    let _ = match terminal::size() {
        Ok((_, rows)) if rows > 0 => crossterm::execute!(out, Print("\n".repeat(rows.into())), MoveTo(0, 0)),
        _ => writeln!(out),
    };
    let _ = writeln!(anstream::stdout(), "{}", paint(accent().bold(), heading));
}

/// `2/8  Folders` heading of a wizard step with a short explanation.
pub fn step(n: usize, total: usize, name: &str, hint: &str) {
    let _ = writeln!(anstream::stdout(), "\n{}  {}", paint(accent(), format!("{n}/{total}")), paint(BOLD, name));
    let _ = writeln!(anstream::stdout(), "{}", paint(DIM, hint));
}

/// Prompts need a real terminal; scripts get a clear message instead.
pub fn require_terminal() -> anyhow::Result<()> {
    if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
        Ok(())
    } else {
        anyhow::bail!("this command needs an interactive terminal")
    }
}

/// Call once before the first prompt.
pub fn setup_prompts() {
    let mut look = RenderConfig::empty();
    if std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty()) {
        let theme::Colors { accent, good, caution: _, bad } = theme::colors();
        let [accent, good, bad] = [accent, good, bad].map(prompt_color);
        let fg = |color| StyleSheet::new().with_fg(color);
        look = RenderConfig {
            prompt_prefix: Styled::new("?").with_fg(accent),
            answered_prompt_prefix: Styled::new(">").with_fg(good),
            answer: fg(accent),
            highlighted_option_prefix: Styled::new(">").with_fg(accent),
            selected_option: Some(fg(accent)),
            selected_checkbox: Styled::new("[x]").with_fg(good),
            help_message: fg(InquireColor::DarkGrey),
            placeholder: fg(InquireColor::DarkGrey),
            canceled_prompt_indicator: Styled::new("canceled").with_fg(InquireColor::DarkGrey),
            error_message: ErrorMessageRenderConfig::default_colored()
                .with_prefix(Styled::new("#").with_fg(bad))
                .with_message(fg(bad)),
            ..RenderConfig::default_colored()
        };
    }
    look.canceled_prompt_indicator.content = "canceled";
    inquire::set_global_render_config(look);
}

fn prompt_color(color: Color) -> InquireColor {
    match color {
        Color::Ansi(c) => InquireColor::AnsiValue(c as u8),
        Color::Ansi256(c) => InquireColor::AnsiValue(c.0),
        Color::Rgb(RgbColor(r, g, b)) => InquireColor::Rgb { r, g, b },
    }
}

/// `None` when the user pressed Esc or Ctrl+C.
pub fn answered<T>(result: inquire::error::InquireResult<T>) -> anyhow::Result<Option<T>> {
    use inquire::InquireError::{OperationCanceled, OperationInterrupted};
    UNREAD.store(false, Ordering::Relaxed);
    match result {
        Ok(v) => Ok(Some(v)),
        Err(OperationCanceled | OperationInterrupted) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = n as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 || value >= 100.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

pub fn duration(d: Duration) -> String {
    let ms = d.as_millis();
    match ms {
        0..1000 => format!("{ms} ms"),
        1000..60_000 => format!("{:.1} s", d.as_secs_f32()),
        60_000..3_600_000 => format!("{}:{:02} min", d.as_secs() / 60, d.as_secs() % 60),
        _ => format!("{}:{:02} h", d.as_secs() / 3600, d.as_secs() / 60 % 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_marks_the_messages_above_as_read() {
        use inquire::InquireError::OperationCanceled;
        assert!(!has_unread());
        warn("a test warning");
        assert!(has_unread());
        assert_eq!(answered(Ok(1)).unwrap(), Some(1));
        assert!(!has_unread());
        fail("a test error");
        assert!(has_unread());
        assert_eq!(answered::<()>(Err(OperationCanceled)).unwrap(), None);
        assert!(!has_unread());
    }

    #[test]
    fn human_units() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(1023), "1023 B");
        assert_eq!(bytes(1536), "1.5 KB");
        assert_eq!(bytes(300 << 20), "300 MB");
        assert_eq!(duration(Duration::from_millis(87)), "87 ms");
        assert_eq!(duration(Duration::from_millis(1250)), "1.2 s");
        assert_eq!(duration(Duration::from_secs(125)), "2:05 min");
        assert_eq!(duration(Duration::from_secs(3599)), "59:59 min");
        assert_eq!(duration(Duration::from_secs(6059)), "1:40 h");
    }
}
