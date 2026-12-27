//! Escaping for the formats the generator writes. Values are validated
//! before they get here; this is the second line of defence.

use std::fmt::Write;

/// YAML double-quoted scalar. `$` is doubled because compose interpolates
/// every value, and characters YAML treats as unprintable or as line breaks
/// are written as escapes.
pub fn yaml(value: &str) -> String {
    let mut out = String::from("\"");
    for c in value.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            '$' => out.push_str("$$"),
            _ if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{feff}' | '\u{fffe}' | '\u{ffff}') => {
                write!(out, "\\u{:04X}", u32::from(c)).expect("writing to a string");
            }
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

/// One literal word for bash.
pub fn shell(word: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"@%+=:,./_-".contains(&b);
    if !word.is_empty() && word.bytes().all(plain) { word.into() } else { format!("'{}'", word.replace('\'', r"'\''")) }
}

/// Value in a git config file. Control characters become spaces: git cannot
/// represent some of them, and names and addresses need none.
pub fn git(value: &str) -> String {
    let clean = value.replace(char::is_control, " ");
    format!("\"{}\"", clean.replace('\\', r"\\").replace('"', "\\\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yaml_scalars_read_back_verbatim() {
        for v in ["", "a \"b\" \\ c", "C:\\Users\\Я", "a\nb\tc", "\u{85}\u{7f}\u{2028}\u{feff}", "- x: {y} # z", "'"] {
            assert_eq!(serde_yaml_ng::from_str::<String>(&yaml(v)).unwrap(), v, "{v:?}");
        }
        assert_eq!(yaml("${HOME} $$"), "\"$${HOME} $$$$\"");
    }

    #[test]
    fn shell_words() {
        assert_eq!(shell("@scope/name@1.2"), "@scope/name@1.2");
        assert_eq!(shell("requests>=2,<3"), "'requests>=2,<3'");
        assert_eq!(shell("a'b"), r"'a'\''b'");
        assert_eq!(shell(""), "''");
    }

    #[test]
    fn git_values() {
        assert_eq!(git("Я \"q\" \\ # ; $x\n[core]"), "\"Я \\\"q\\\" \\\\ # ; $x [core]\"");
    }
}
