//! `cage` without a command: the profiles of this computer and what to do next.

use std::{io::Write, process::ExitCode};

use anstyle::Style;
use clap::CommandFactory;
use unicode_width::UnicodeWidthStr;

use super::{
    profile::{Row, rows},
    theme,
};
use crate::{
    App, Cli, ui,
    wizard::{
        paths::tidy_host,
        prompt,
        text::{pad, wrap},
    },
};

pub fn run(app: &App) -> anyhow::Result<ExitCode> {
    match theme::ask_once(&app.paths) {
        Err(e) if e.is::<prompt::Interrupted>() => return Ok(ExitCode::from(130)),
        other => other?,
    }
    let folder = tidy_host(&app.paths.profiles_dir().display().to_string());
    for line in screen(&rows(&app.paths)?, &folder, &Cli::command(), prompt::width()) {
        // A closed pipe (`cage | head -1`) is not an error.
        let _ = writeln!(anstream::stdout(), "{line}");
    }
    Ok(ExitCode::SUCCESS)
}

/// Kept short on purpose: with three profiles nothing scrolls out of an 80x24
/// window.
fn screen(profiles: &[Row], folder: &str, cli: &clap::Command, width: usize) -> Vec<String> {
    let accent = ui::accent();
    let heading = |text: &str| ui::paint(accent.bold(), text);
    let room = |column: usize| width.saturating_sub(INDENT.len() + column).max(20);

    let name = format!("cage {}", cli.get_version().unwrap_or_default());
    let mut out = vec![heading("You're in the cage now!")];
    out.extend(flow(&format!("{name}  {}", about(cli)), width, &[(ui::BOLD, &name)]));

    out.extend([String::new(), heading("Profiles on this computer")]);
    if profiles.is_empty() {
        let text = flow("none yet, create the first one: cage init", room(0), &[(accent, "cage init")]);
        out.extend(entry("", 0, text));
    }
    let mark = |p: &Row| if p.default { " (default)" } else { "" };
    let column = label_column(profiles.iter().map(|p| p.name.as_str().width() + mark(p).width()));
    for p in profiles {
        let name = p.name.as_str();
        let label = ui::paint(ui::BOLD, name) + &ui::paint(ui::DIM, pad(mark(p), column - name.width()));
        let text = match &p.summary {
            Ok(summary) => vec![shorten(summary, room(column))],
            // The reason is long and may take several lines, `cage doctor` shows it.
            Err(_) => {
                let hint = format!("cage doctor --profile {name}");
                let marks = [(ui::caution(), "cannot be read"), (accent, hint.as_str())];
                flow(&format!("cannot be read, run {hint}"), room(column), &marks)
            }
        };
        out.extend(entry(&label, column, text));
    }
    // Neither cut nor wrapped, so that the path can be copied.
    let found = if profiles.is_empty() { "Looked in" } else { "Saved in" };
    out.push(format!("{INDENT}{}", ui::paint(ui::DIM, format!("{found} {folder}"))));

    out.extend([String::new(), heading("What to do next")]);
    let steps = next_steps(profiles);
    let column = label_column(steps.iter().map(|(command, _)| command.width()));
    for (command, why) in steps {
        let label = ui::paint(accent, pad(command, column));
        out.extend(entry(&label, column, flow(why, room(column), &[(accent, OTHER_PROFILE)])));
    }

    let help = "cage COMMAND --help";
    let more = format!("  {} {}", ui::paint(ui::DIM, "options:"), ui::paint(accent, help));
    out.extend([String::new(), heading("Commands") + &more]);
    let column = label_column(cli.get_subcommands().map(|c| c.get_name().width()));
    for command in cli.get_subcommands() {
        let label = ui::paint(accent, pad(command.get_name(), column));
        out.extend(entry(&label, column, vec![shorten(&about(command), room(column))]));
    }
    out
}

const INDENT: &str = "  ";
const OTHER_PROFILE: &str = "--profile NAME";

fn next_steps(profiles: &[Row]) -> Vec<(&'static str, &'static str)> {
    let start = ("cage start", "Open a terminal in the container");
    if profiles.is_empty() {
        return vec![("cage init", "Answer a few questions to create a profile"), start];
    }
    let default = profiles.iter().find(|p| p.default);
    match default.map(|p| &p.summary) {
        // The profile file was copied, renamed or deleted by hand.
        None => return vec![("cage profile use NAME", "Choose the default profile, there is none now"), start],
        Some(Err(_)) => return vec![("cage doctor", "Find the mistake in the default profile"), start],
        Some(Ok(_)) => {}
    }
    let several = ("cage start", "Start the default profile, or another with --profile NAME");
    vec![
        if profiles.len() > 1 { several } else { start },
        ("cage logs --live", "Watch connections and traffic from a second window"),
    ]
}

fn about(command: &clap::Command) -> String {
    command.get_about().map(ToString::to_string).unwrap_or_default()
}

/// Width of the first column with the gap after it.
fn label_column(labels: impl Iterator<Item = usize>) -> usize {
    labels.max().unwrap_or(0) + 2
}

/// A label already padded to `column` and a text that continues under itself.
fn entry(label: &str, column: usize, text: Vec<String>) -> impl Iterator<Item = String> {
    let blank = " ".repeat(column);
    text.into_iter().enumerate().map(move |(i, line)| format!("{INDENT}{}{line}", if i == 0 { label } else { &blank }))
}

/// Wraps the text and paints the `marks` in it. A mark is never split between
/// lines: a command has to stay in one piece to be copied.
fn flow(text: &str, width: usize, marks: &[(Style, &str)]) -> Vec<String> {
    // `wrap` breaks only at ordinary spaces.
    let solid = |mark: &str| mark.replace(' ', "\u{a0}");
    let glued = marks.iter().fold(text.to_owned(), |t, (_, mark)| t.replace(mark, &solid(mark)));
    let paint = |line: &str| {
        marks.iter().fold(line.to_owned(), |l, (style, mark)| l.replace(&solid(mark), &ui::paint(*style, mark)))
    };
    wrap(&glued, width).lines().map(paint).collect()
}

/// One line that ends with a whole word when the rest does not fit.
fn shorten(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_owned();
    }
    format!("{}...", wrap(text, width - 3).lines().next().unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cage_core::Paths;

    /// The screen as a terminal without colours shows it.
    fn plain(profiles: &[Row], width: usize) -> Vec<String> {
        let lines = screen(profiles, "/profiles", &Cli::command(), width);
        lines.iter().map(|l| anstream::adapter::strip_str(l).to_string()).collect()
    }

    fn saved(profiles: &[(&str, &str)]) -> Vec<Row> {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        std::fs::create_dir_all(paths.profiles_dir()).unwrap();
        for (name, text) in profiles {
            std::fs::write(paths.profile_file(&name.parse().unwrap()), text).unwrap();
        }
        rows(&paths).unwrap()
    }

    fn line<'a>(lines: &'a [String], start: &str) -> &'a str {
        lines.iter().find(|l| l.trim_start().starts_with(start)).unwrap_or_else(|| panic!("no `{start}` in {lines:#?}"))
    }

    #[test]
    fn without_profiles_it_leads_to_init() {
        let lines = plain(&saved(&[]), 80);
        assert!(line(&lines, "none yet").ends_with("cage init"));
        assert!(line(&lines, "Looked in").ends_with("/profiles"));
        let steps: Vec<_> = lines.iter().filter(|l| l.starts_with("  cage ")).collect();
        assert!(matches!(steps[..], [a, b] if a.contains("cage init") && b.contains("cage start")), "{steps:?}");
    }

    #[test]
    fn profiles_are_listed_with_their_summary() {
        let lines = plain(&saved(&[("work", "[[agents]]\ncommand = \"claude\"\n"), ("default", "")]), 80);
        assert_eq!(line(&lines, "default"), "  default (default)  no folders, no proxy, no agents");
        assert_eq!(line(&lines, "work"), "  work               no folders, no proxy, claude");
        assert!(line(&lines, "cage start").contains("--profile NAME"));
        assert_eq!(lines.iter().filter(|l| l.contains("/profiles")).count(), 1);
    }

    #[test]
    fn one_profile_needs_no_name() {
        let lines = plain(&saved(&[("default", "")]), 80);
        assert!(!line(&lines, "cage start").contains("NAME"));
    }

    #[test]
    fn an_unusable_default_profile_is_fixed_before_the_start() {
        for (profile, fix) in [(("work", ""), "cage profile use NAME"), (("default", "broken"), "cage doctor")] {
            let steps = next_steps(&saved(&[profile])).into_iter().map(|(command, _)| command).collect::<Vec<_>>();
            assert_eq!(steps, [fix, "cage start"]);
        }
    }

    #[test]
    fn a_broken_profile_is_named_without_the_parser_message() {
        let profiles = saved(&[("default", ""), ("work", "[securty]\n")]);
        assert_eq!(
            line(&plain(&profiles, 80), "work"),
            "  work               cannot be read, run cage doctor --profile work"
        );
        // The command moves to the next line as a whole.
        assert_eq!(line(&plain(&profiles, 60), "cage doctor"), format!("{}cage doctor --profile work", " ".repeat(21)));
        assert!(!plain(&profiles, 80).concat().contains("securty"));
    }

    #[test]
    fn every_command_is_there_and_long_texts_fit() {
        let agents = "[[agents]]\ncommand = \"some-agent\"\n".repeat(20);
        let profiles = saved(&[("default", &agents), ("work", "")]);
        for width in [50, 60, 80, 100] {
            let lines = plain(&profiles, width);
            for command in Cli::command().get_subcommands() {
                line(&lines, &format!("{} ", command.get_name()));
            }
            assert!(lines.iter().all(|l| l.width() <= width), "{width}: {lines:#?}");
        }
    }
}
