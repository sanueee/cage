//! One-key questions. The same physical keys work in the Russian layout.

use std::io::{self, Write};

use crossterm::{
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    terminal,
};

use crate::ui;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Yes,
    Next,
    No,
}

/// Restores the terminal even when reading fails.
struct RawMode;

impl RawMode {
    fn enable() -> io::Result<Self> {
        terminal::enable_raw_mode()?;
        Ok(Self)
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        let _ = terminal::disable_raw_mode();
    }
}

/// Asks until one of the offered keys is pressed. `next` is the label of the
/// `[r]` option, absent when there is nothing else to offer. There is no
/// default answer: Enter alone never starts anything.
pub fn ask(question: &str, yes: &str, next: Option<&str>, no: &str) -> io::Result<Answer> {
    let key = |k: &str| ui::paint(ui::accent(), format!("[{k}]"));
    let mut line = format!("\n{question}  {} {yes}", key("y"));
    if let Some(next) = next {
        line += &format!("  {} {next}", key("r"));
    }
    line += &format!("  {} {no} ", key("n"));
    anstream::print!("{line}");
    io::stdout().flush()?;

    let answer = {
        let _raw = RawMode::enable()?;
        loop {
            if let Event::Key(k) = event::read()?
                && let Some(a) = interpret(k)
                && (a != Answer::Next || next.is_some())
            {
                break a;
            }
        }
    };
    println!();
    Ok(answer)
}

fn interpret(k: KeyEvent) -> Option<Answer> {
    // Windows also reports key releases.
    if k.kind == KeyEventKind::Release {
        return None;
    }
    if k.modifiers.contains(KeyModifiers::CONTROL) {
        return matches!(k.code, KeyCode::Char('c' | 'd' | 'с' | 'в')).then_some(Answer::No);
    }
    match k.code {
        KeyCode::Char('y' | 'Y' | 'н' | 'Н') => Some(Answer::Yes),
        KeyCode::Char('r' | 'R' | 'к' | 'К') => Some(Answer::Next),
        KeyCode::Char('n' | 'N' | 'т' | 'Т') | KeyCode::Esc => Some(Answer::No),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(c: char) -> Option<Answer> {
        interpret(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))
    }

    #[test]
    fn both_layouts() {
        for (keys, want) in [("yYнН", Answer::Yes), ("rRкК", Answer::Next), ("nNтТ", Answer::No)] {
            for c in keys.chars() {
                assert_eq!(press(c), Some(want), "{c}");
            }
        }
        assert_eq!(press('x'), None);
    }

    #[test]
    fn enter_is_not_an_answer_and_ctrl_c_leaves() {
        assert_eq!(interpret(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)), None);
        assert_eq!(interpret(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)), Some(Answer::No));
        assert_eq!(interpret(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL)), None);
    }
}
