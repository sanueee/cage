//! Thin layer over `inquire`: short hints, lines that fit the terminal, Esc
//! as "one level up" and Ctrl+C as "leave the command".

use std::{fmt, io::Write};

use cage_core::Secret;
use crossterm::terminal::{Clear, ClearType};
use inquire::{
    Autocomplete, Confirm, CustomUserError, InquireError, MultiSelect, Password, PasswordDisplayMode, Select, Text,
    autocompletion::Replacement, error::InquireResult, validator::Validation,
};

use super::{
    paths,
    text::{fit, pad, split_list, table, wrap},
};
use crate::ui;

/// Ctrl+C. Travels up as an error so that no editor can mistake it for an
/// answer; the command turns it into "nothing was saved".
#[derive(Debug)]
pub struct Interrupted;

impl fmt::Display for Interrupted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("interrupted")
    }
}

impl std::error::Error for Interrupted {}

/// `None` means Esc.
fn ask<T>(result: InquireResult<T>) -> anyhow::Result<Option<T>> {
    match result {
        Err(InquireError::OperationInterrupted) => {
            // `inquire` leaves the abandoned prompt on the screen, and at the
            // bottom of the window the next message would land on top of it.
            let _ = crossterm::execute!(std::io::stderr(), Clear(ClearType::FromCursorDown));
            Err(Interrupted.into())
        }
        other => ui::answered(other),
    }
}

/// Columns available for text: long lines are hard to read even on a wide
/// terminal.
pub fn width() -> usize {
    crossterm::terminal::size().map_or(80, |(w, _)| usize::from(w)).clamp(30, 100)
}

fn page_size() -> usize {
    crossterm::terminal::size().map_or(24, |(_, h)| usize::from(h)).saturating_sub(6).clamp(4, 20)
}

/// Explanation printed between prompts.
pub fn say(text: &str) {
    let _ = writeln!(anstream::stdout(), "{}", wrap(text, width()));
}

/// `label   value` rows that fit the terminal.
pub fn show_table(rows: &[(String, String)]) {
    for line in table(rows, width()) {
        let _ = writeln!(anstream::stdout(), "{line}");
    }
}

/// Help is shown in brackets, which take two columns.
fn hint(text: &str) -> String {
    wrap(text, width() - 2)
}

fn invalid(message: &str) -> Validation {
    // The error is prefixed with `# `.
    Validation::Invalid(wrap(message, width() - 2).into())
}

pub fn confirm(question: &str, default: bool) -> anyhow::Result<Option<bool>> {
    let prompt = Confirm {
        parser: &|s| match s.trim().to_lowercase().as_str() {
            "y" | "yes" => Ok(true),
            "n" | "no" => Ok(false),
            _ => Err(()),
        },
        formatter: &|v| if v { "yes".into() } else { "no".into() },
        default_value_formatter: &|v| if v { "Y/n".into() } else { "y/N".into() },
        error_message: "answer yes or no (y and n work too)".into(),
        ..Confirm::new(question)
    };
    ask(prompt.with_default(default).prompt())
}

/// A menu entry: `name` is aligned and echoed as the answer, `about` explains.
pub struct Choice<T> {
    value: T,
    name: String,
    line: String,
}

impl<T> fmt::Display for Choice<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.line)
    }
}

/// Aligns the names and cuts every line to one row: a wrapped option would
/// look like two options.
fn layout<T>(options: Vec<(T, String, String)>, prefix: usize) -> Vec<Choice<T>> {
    use unicode_width::UnicodeWidthStr;
    let column = options.iter().filter(|o| !o.2.is_empty()).map(|o| o.1.width()).max().unwrap_or(0) + 2;
    let room = width() - prefix;
    options
        .into_iter()
        .map(|(value, name, about)| {
            let line = if about.is_empty() { name.clone() } else { pad(&name, column) + &about };
            // Colour codes take no room, but a cut in the middle of one would.
            let plain = anstream::adapter::strip_str(&line).to_string();
            let line = if plain.width() <= room { line } else { fit(&plain, room) };
            Choice { value, name, line }
        })
        .collect()
}

pub fn choose<T>(question: &str, options: Vec<(T, String, String)>, start: usize) -> anyhow::Result<Option<T>> {
    let options = layout(options, 2);
    let start = start.min(options.len().saturating_sub(1));
    let help = hint("arrows move, Enter selects, Esc goes back");
    let prompt = Select::new(question, options)
        .with_starting_cursor(start)
        .with_page_size(page_size())
        .without_filtering()
        .with_formatter(&|o| o.value.name.clone())
        .with_help_message(&help);
    Ok(ask(prompt.prompt())?.map(|c| c.value))
}

/// Returns the indices of the checked options.
pub fn choose_many(
    question: &str,
    options: Vec<(String, String)>,
    checked: &[usize],
) -> anyhow::Result<Option<Vec<usize>>> {
    let options = options.into_iter().enumerate().map(|(i, (name, about))| (i, name, about)).collect();
    let help = hint("Space checks an item, Enter confirms, Esc goes back");
    let prompt = MultiSelect::new(question, layout(options, 6))
        .with_default(checked)
        .with_page_size(page_size())
        .without_filtering()
        .with_formatter(&|all| {
            if all.is_empty() {
                "nothing".into()
            } else {
                all.iter().map(|o| &*o.value.name).collect::<Vec<_>>().join(", ")
            }
        })
        .with_help_message(&help);
    Ok(ask(prompt.prompt())?.map(|all| all.into_iter().map(|c| c.value).collect()))
}

/// One line of text, trimmed. `check` explains what is wrong with it.
pub fn text(
    question: &str,
    initial: &str,
    help: &str,
    check: impl Fn(&str) -> Result<(), String> + Clone,
) -> anyhow::Result<Option<String>> {
    let help = hint(help);
    let prompt = Text::new(question).with_initial_value(initial).with_validator(validator(check));
    let prompt = if help.is_empty() { prompt } else { prompt.with_help_message(&help) };
    Ok(ask(prompt.prompt())?.map(|s| s.trim().to_owned()))
}

/// Like [`text`] with completion of real host paths.
pub fn path(
    question: &str,
    initial: &str,
    files: bool,
    check: impl Fn(&str) -> Result<(), String> + Clone,
) -> anyhow::Result<Option<String>> {
    let help = hint("Tab completes, arrows pick from the list, ~ is the home folder, Esc goes back");
    let prompt = Text::new(question)
        .with_initial_value(initial)
        .with_validator(validator(check))
        .with_autocomplete(PathCompleter { files })
        .with_help_message(&help);
    Ok(ask(prompt.prompt())?.map(|s| s.trim().to_owned()))
}

fn validator(
    check: impl Fn(&str) -> Result<(), String> + Clone,
) -> impl Fn(&str) -> Result<Validation, CustomUserError> + Clone {
    move |s| Ok(check(s.trim()).map_or_else(|why| invalid(&why), |()| Validation::Valid))
}

#[derive(Clone)]
struct PathCompleter {
    files: bool,
}

impl Autocomplete for PathCompleter {
    fn get_suggestions(&mut self, input: &str) -> Result<Vec<String>, CustomUserError> {
        Ok(paths::suggest(input, self.files))
    }

    fn get_completion(&mut self, input: &str, picked: Option<String>) -> Result<Replacement, CustomUserError> {
        Ok(picked.or_else(|| paths::complete(input, &paths::suggest(input, self.files), self.files)))
    }
}

/// Masked input; the answer is never echoed. What `check` says about it must
/// not quote it.
pub fn secret(
    question: &str,
    help: &str,
    check: impl Fn(&str) -> Result<(), String> + Clone + 'static,
) -> anyhow::Result<Option<Secret>> {
    let help = hint(help);
    let prompt = Password::new(question)
        .with_validator(validator(check))
        .without_confirmation()
        .with_display_mode(PasswordDisplayMode::Masked)
        .with_formatter(&|s| if s.is_empty() { "empty".into() } else { "accepted".into() })
        .with_help_message(&help);
    Ok(ask(prompt.prompt())?.map(Secret::new))
}

pub enum ListPick {
    Item(usize),
    Add,
    Done,
}

/// Menu over an editable list.
pub fn list_menu(question: &str, lines: &[String], add: &str) -> anyhow::Result<Option<ListPick>> {
    let mut options: Vec<_> =
        lines.iter().enumerate().map(|(i, l)| (ListPick::Item(i), l.clone(), String::new())).collect();
    options.push((ListPick::Add, add.into(), String::new()));
    options.push((ListPick::Done, "Done".into(), String::new()));
    // The likely next step: fill an empty list, leave a filled one.
    let start = if lines.is_empty() { 0 } else { options.len() - 1 };
    choose(question, options, start)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ItemAction {
    Edit,
    Remove,
}

pub fn item_action(name: &str) -> anyhow::Result<Option<ItemAction>> {
    let options = vec![
        (Some(ItemAction::Edit), "Edit".into(), String::new()),
        (Some(ItemAction::Remove), "Delete".into(), String::new()),
        (None, "Back".into(), String::new()),
    ];
    Ok(choose(&fit(name, width().saturating_sub(4)), options, 0)?.flatten())
}

/// How one answer turns into list items.
#[derive(Clone, Copy, PartialEq)]
pub enum Entry {
    /// Separated by spaces or commas, without duplicates.
    Words,
    /// A pasted text gives one item per line.
    Lines,
}

/// Add, edit and remove short values. `check` sees the whole new list, so it
/// can also report conflicts with other settings. `false` means Esc.
pub fn edit_list(
    question: &str,
    items: &mut Vec<String>,
    entry: Entry,
    help: &str,
    check: impl Fn(&[String]) -> Result<(), String> + Clone,
) -> anyhow::Result<bool> {
    while let Some(pick) = list_menu(question, items, "Add")? {
        match pick {
            ListPick::Done => return Ok(true),
            ListPick::Add => {
                let with = |input: &str| {
                    let mut all = items.clone();
                    match entry {
                        Entry::Words => all.extend(split_list(input).into_iter().filter(|new| !items.contains(new))),
                        Entry::Lines => all.extend(input.lines().map(str::to_owned)),
                    }
                    all
                };
                let several = if entry == Entry::Words { ". Several can be separated by spaces or commas" } else { "" };
                let help = format!("{help}{several}");
                if let Some(input) = text("Add:", "", &help, |s| check(&with(s)))? {
                    *items = with(&input);
                }
            }
            ListPick::Item(i) => match item_action(&items[i])? {
                Some(ItemAction::Edit) => {
                    let with = |input: &str| {
                        let mut all = items.clone();
                        all[i] = input.to_owned();
                        all
                    };
                    if let Some(input) = text("New value:", &items[i], help, |s| check(&with(s)))? {
                        *items = with(&input);
                    }
                }
                Some(ItemAction::Remove) => drop(items.remove(i)),
                None => {}
            },
        }
    }
    Ok(false)
}
