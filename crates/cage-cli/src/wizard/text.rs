//! Text layout and parsing without any terminal I/O.

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Breaks at spaces so that a narrow terminal never splits a word. Existing
/// line breaks are kept; a word longer than the line is left alone.
pub fn wrap(text: &str, width: usize) -> String {
    let mut out = String::new();
    for (i, line) in text.lines().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let mut used = 0;
        for word in line.split(' ') {
            let w = word.width();
            if used > 0 && used + 1 + w > width {
                out.push('\n');
                used = 0;
            } else if used > 0 {
                out.push(' ');
                used += 1;
            }
            out.push_str(word);
            used += w;
        }
    }
    out
}

/// Cuts to `width` columns, marking the cut with `...`.
pub fn fit(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        let w = c.width().unwrap_or(0);
        if used + w + 3 > width {
            break;
        }
        used += w;
        out.push(c);
    }
    out + "..."
}

/// `format!("{:<n$}")` counts characters, this counts terminal columns.
pub fn pad(text: &str, width: usize) -> String {
    format!("{text}{}", " ".repeat(width.saturating_sub(text.width())))
}

/// `label   value` lines; long values continue under the value column.
pub fn table(rows: &[(String, String)], width: usize) -> Vec<String> {
    let label = rows.iter().map(|(l, _)| l.width()).max().unwrap_or(0) + 2;
    let mut out = Vec::new();
    for (l, v) in rows {
        for (i, line) in wrap(v, width.saturating_sub(label).max(20)).lines().enumerate() {
            out.push(format!("{}{line}", pad(if i == 0 { l } else { "" }, label)));
        }
    }
    out
}

/// Russian plural: `plural(4, ["правило", "правила", "правил"])`.
pub fn plural(n: usize, forms: [&str; 3]) -> String {
    let form = match (n % 10, n % 100) {
        (_, 11..=14) => forms[2],
        (1, _) => forms[0],
        (2..=4, _) => forms[1],
        _ => forms[2],
    };
    format!("{n} {form}")
}

/// Splits what the user typed on spaces and commas, dropping duplicates.
/// A comma inside `name[a,b]` or `name>=1,<2` belongs to a pip requirement.
pub fn split_list(input: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut item = String::new();
    let mut depth = 0usize;
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '[' => depth += 1,
            ']' => depth = depth.saturating_sub(1),
            _ => {}
        }
        let constraint = c == ',' && !item.is_empty() && chars.peek().is_some_and(|n| "<>=!~".contains(*n));
        if c.is_whitespace() || (matches!(c, ',' | ';') && depth == 0 && !constraint) {
            push_new(&mut out, std::mem::take(&mut item));
            depth = 0;
        } else {
            item.push(c);
        }
    }
    push_new(&mut out, item);
    out
}

fn push_new(out: &mut Vec<String>, item: String) {
    if !item.is_empty() && !out.contains(&item) {
        out.push(item);
    }
}

/// Error text naming every rejected item, `None` when all pass.
pub fn reject(items: &[String], ok: impl Fn(&str) -> bool, hint: &str) -> Option<String> {
    let bad: Vec<_> = items.iter().filter(|i| !ok(i)).map(|i| format!("`{i}`")).collect();
    (!bad.is_empty()).then(|| format!("не подходит: {}. {hint}", bad.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapping_keeps_words_and_breaks() {
        assert_eq!(wrap("один два три", 8), "один два\nтри");
        assert_eq!(wrap("a\nb c", 80), "a\nb c");
        assert_eq!(wrap("сверхдлинноеслово да", 5), "сверхдлинноеслово\nда");
    }

    #[test]
    fn fitting_never_exceeds_the_width() {
        assert_eq!(fit("коротко", 7), "коротко");
        assert_eq!(fit("/home/dev/project", 10), "/home/d...");
        assert!(fit("日本語日本語", 8).width() <= 8);
    }

    #[test]
    fn table_aligns_cyrillic_labels() {
        let rows = [("Папки".to_owned(), "нет".to_owned()), ("IP".to_owned(), "a b".to_owned())];
        assert_eq!(table(&rows, 80), ["Папки  нет", "IP     a b"]);
    }

    #[test]
    fn plurals() {
        let f = |n| plural(n, ["правило", "правила", "правил"]);
        assert_eq!(
            [f(1), f(3), f(5), f(11), f(21), f(0)].map(|s| s.split_once(' ').unwrap().1.to_owned()),
            ["правило", "правила", "правил", "правил", "правило", "правил"]
        );
    }

    #[test]
    fn lists_accept_spaces_commas_and_pip_constraints() {
        assert_eq!(split_list("jq, ripgrep  jq;fd"), ["jq", "ripgrep", "fd"]);
        assert_eq!(split_list("numpy>=1,<2 x[a,b],y ,"), ["numpy>=1,<2", "x[a,b]", "y"]);
        assert!(split_list(" , ").is_empty());
        let items = split_list("ok bad!");
        assert_eq!(reject(&items, |s| !s.contains('!'), "Подсказка").unwrap(), "не подходит: `bad!`. Подсказка");
    }
}
