//! Fitting untrusted names into terminal columns. Widths are measured in
//! cells, not in bytes or characters.

use cage_net::{Event, Kind};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const ELLIPSIS: char = '…';
/// Longer than any legitimate name or reason in the log.
const MAX_CHARS: usize = 512;

pub fn width(s: &str) -> usize {
    s.width()
}

/// Names and reasons come from the sandbox side. Escape sequences could
/// repaint the terminal, and invisible or right-to-left marks could disguise
/// one host as another.
pub fn clean(s: &str) -> String {
    let invisible = |c: char| matches!(c, '\u{ad}' | '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}');
    s.chars().filter(|c| !c.is_control() && !invisible(*c)).take(MAX_CHARS).collect()
}

/// What the event is about, safe to print.
pub fn target(e: &Event) -> String {
    match (e.kind, e.target.as_str()) {
        // The clipboard bridge reports failures under this name.
        (Kind::Clip, _) | (_, "clipboard") => "буфер обмена".into(),
        // Connections that never got as far as naming a destination.
        (_, "") => "-".into(),
        (_, t) => clean(t),
    }
}

/// Why the connection failed, safe to print.
pub fn reason(e: &Event) -> String {
    e.reason.as_deref().map_or_else(|| "причина не записана".into(), clean)
}

/// Cuts the middle out. The end gets more room: it holds the registrable
/// domain and the port, which matter more than the leftmost labels.
pub fn shorten(s: &str, max: usize) -> String {
    if width(s) <= max {
        return s.to_owned();
    }
    let Some(room) = max.checked_sub(1) else { return String::new() };
    let head = take_cells(s.chars(), room / 3);
    let tail = take_cells(s.chars().rev(), room - width(&head));
    head.chars().chain([ELLIPSIS]).chain(tail.chars().rev()).collect()
}

/// Cuts the end off, for sentences.
pub fn cut(s: &str, max: usize) -> String {
    if width(s) <= max {
        return s.to_owned();
    }
    let Some(room) = max.checked_sub(1) else { return String::new() };
    let mut out = take_cells(s.chars(), room);
    out.truncate(out.trim_end().len());
    out.push(ELLIPSIS);
    out
}

fn take_cells(chars: impl Iterator<Item = char>, max: usize) -> String {
    let mut used = 0;
    chars
        .take_while(|c| {
            used += c.width().unwrap_or(0);
            used <= max
        })
        .collect()
}

/// Shortens to `cells` or fills up to it with spaces.
pub fn fit(s: &str, cells: usize) -> String {
    let mut out = shorten(s, cells);
    out.extend(std::iter::repeat_n(' ', cells - width(&out)));
    out
}

/// Right-aligned, never shortened: numbers must stay whole.
pub fn right(s: &str, cells: usize) -> String {
    format!("{}{s}", " ".repeat(cells.saturating_sub(width(s))))
}

/// Breaks a sentence between words into lines of at most `max` cells.
pub fn wrap(s: &str, max: usize) -> Vec<String> {
    if width(s) <= max {
        return vec![s.to_owned()];
    }
    let mut lines = vec![String::new()];
    for word in s.split_whitespace() {
        let line = lines.last_mut().expect("starts with one line and never shrinks");
        if line.is_empty() {
            *line = shorten(word, max);
        } else if width(line) + 1 + width(word) <= max {
            line.push(' ');
            line.push_str(word);
        } else {
            lines.push(shorten(word, max));
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_everything_that_could_drive_or_fool_the_terminal() {
        assert_eq!(clean("a\x1b[2Jb\r\n\u{9b}31mc\x07\u{202e}moc\u{200b}"), "a[2Jb31mcmoc");
        assert_eq!(clean("адрес сети: 10.0.0.1"), "адрес сети: 10.0.0.1");
        assert_eq!(clean(&"x".repeat(5000)).len(), MAX_CHARS);
    }

    #[test]
    fn shortens_in_the_middle_and_keeps_the_domain() {
        let name = "very-long-bucket-name.s3.eu-central-1.amazonaws.com:443";
        let short = shorten(name, 30);
        assert_eq!(width(&short), 30);
        assert!(short.starts_with("very-long") && short.ends_with(".amazonaws.com:443"), "{short}");
        assert_eq!(shorten("short:80", 8), "short:80");
        assert_eq!((shorten(name, 1), shorten(name, 0)), ("…".into(), String::new()));
    }

    #[test]
    fn wide_characters_never_exceed_the_column() {
        for max in 0..12 {
            assert!(width(&shorten("包装盒子例子.例子:443", max)) <= max);
            assert!(width(&cut("包装盒子例子", max)) <= max);
            assert_eq!(width(&fit("包装盒子例子", max)), max);
        }
    }

    #[test]
    fn wraps_between_words() {
        assert_eq!(wrap("адрес локальной сети: 192.168.1.1", 16), ["адрес локальной", "сети:", "192.168.1.1"]);
        assert_eq!(wrap("", 10), [""]);
        assert!(wrap(&"x".repeat(50), 10).iter().all(|l| width(l) <= 10));
    }
}
