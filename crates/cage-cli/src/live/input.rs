//! Keys of the dashboard and the part of its state that belongs to the user.

use std::ops::ControlFlow;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

const MAX_FILTER: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Panel {
    Active,
    Hosts,
    Failures,
}

#[derive(Debug)]
pub struct Ui {
    pub panel: Panel,
    /// First visible row of the focused panel; the view keeps it in range.
    pub scroll: usize,
    pub failures_only: bool,
    pub paused: bool,
    pub help: bool,
    pub filter: String,
    /// Letters go to the filter instead of being commands.
    pub typing: bool,
}

impl Ui {
    pub fn new(failures_only: bool) -> Self {
        Self {
            panel: if failures_only { Panel::Failures } else { Panel::Active },
            scroll: 0,
            failures_only,
            paused: false,
            help: false,
            filter: String::new(),
            typing: false,
        }
    }

    /// `Break` means the user wants to leave.
    pub fn key(&mut self, k: KeyEvent) -> ControlFlow<()> {
        // Windows also reports key releases.
        if k.kind == KeyEventKind::Release {
            return ControlFlow::Continue(());
        }
        if k.modifiers.contains(KeyModifiers::CONTROL) {
            return match k.code {
                KeyCode::Char('c' | 'с') => ControlFlow::Break(()),
                _ => ControlFlow::Continue(()),
            };
        }
        if self.typing {
            self.type_filter(k.code);
            return ControlFlow::Continue(());
        }
        if self.help {
            self.help = false;
            return ControlFlow::Continue(());
        }
        // The second character is the same key in the Russian layout.
        match k.code {
            KeyCode::Char('q' | 'й') | KeyCode::Esc => return ControlFlow::Break(()),
            KeyCode::Char('p' | 'з') => self.paused = !self.paused,
            KeyCode::Char('j' | 'о') | KeyCode::Down => self.scroll += 1,
            KeyCode::Char('k' | 'л') | KeyCode::Up => self.scroll = self.scroll.saturating_sub(1),
            KeyCode::Char('f' | 'а') => {
                self.failures_only = !self.failures_only;
                self.show(if self.failures_only { Panel::Failures } else { Panel::Active });
            }
            KeyCode::Char('/' | '.') => self.typing = true,
            KeyCode::Char('?' | ',') => self.help = true,
            KeyCode::Tab => self.switch([Panel::Active, Panel::Hosts, Panel::Failures]),
            KeyCode::BackTab => self.switch([Panel::Failures, Panel::Hosts, Panel::Active]),
            _ => {}
        }
        ControlFlow::Continue(())
    }

    fn switch(&mut self, order: [Panel; 3]) {
        self.failures_only = false;
        let at = order.iter().position(|p| *p == self.panel).unwrap_or(0);
        self.show(order[(at + 1) % order.len()]);
    }

    fn show(&mut self, panel: Panel) {
        (self.panel, self.scroll) = (panel, 0);
    }

    fn type_filter(&mut self, code: KeyCode) {
        match code {
            KeyCode::Enter => self.typing = false,
            KeyCode::Esc => {
                self.filter.clear();
                self.typing = false;
            }
            KeyCode::Backspace => {
                self.filter.pop();
            }
            KeyCode::Char(c) if self.filter.len() < MAX_FILTER => self.filter.push(c),
            _ => return,
        }
        self.scroll = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(ui: &mut Ui, code: KeyCode) -> bool {
        ui.key(KeyEvent::new(code, KeyModifiers::NONE)).is_break()
    }

    fn type_text(ui: &mut Ui, text: &str) {
        for c in text.chars() {
            assert!(!press(ui, KeyCode::Char(c)));
        }
    }

    #[test]
    fn leaves_in_both_layouts() {
        for code in [KeyCode::Char('q'), KeyCode::Char('й'), KeyCode::Esc] {
            assert!(press(&mut Ui::new(false), code));
        }
        let mut ui = Ui::new(false);
        ui.typing = true;
        assert!(ui.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)).is_break());
    }

    #[test]
    fn letters_are_text_while_typing_a_filter() {
        let mut ui = Ui::new(false);
        type_text(&mut ui, "/quux");
        press(&mut ui, KeyCode::Backspace);
        assert!(!press(&mut ui, KeyCode::Enter));
        assert_eq!((ui.filter.as_str(), ui.typing), ("quu", false));
        type_text(&mut ui, "/x");
        assert!(!press(&mut ui, KeyCode::Esc), "Esc drops the filter first");
        assert!(ui.filter.is_empty() && press(&mut ui, KeyCode::Esc));
    }

    #[test]
    fn panels_take_turns() {
        let mut ui = Ui::new(false);
        press(&mut ui, KeyCode::Down);
        press(&mut ui, KeyCode::Tab);
        assert_eq!((ui.panel, ui.scroll), (Panel::Hosts, 0));
        press(&mut ui, KeyCode::BackTab);
        press(&mut ui, KeyCode::BackTab);
        assert_eq!(ui.panel, Panel::Failures);
        type_text(&mut ui, "f");
        assert!(ui.failures_only);
        press(&mut ui, KeyCode::Tab);
        assert_eq!((ui.failures_only, ui.panel), (false, Panel::Active));
    }

    #[test]
    fn any_key_closes_the_help() {
        let mut ui = Ui::new(false);
        type_text(&mut ui, "?");
        assert!(ui.help && !press(&mut ui, KeyCode::Esc) && !ui.help);
    }
}
