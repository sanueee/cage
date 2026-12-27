//! The four colours everything is painted with: text, prompts and the live
//! dashboard. A colour has one meaning everywhere, and whatever it says is
//! also said in words.
//!
//! The dark colours are taken unchanged from well-known themes:
//! - <https://github.com/folke/tokyonight.nvim> (Night)
//! - <https://github.com/catppuccin/palette> (Mocha)
//! - <https://github.com/morhetz/gruvbox> (dark)
//! - <https://github.com/rose-pine/neovim> (Main)
//!
//! Their light variants are made for highlighting code and are too pale for
//! messages (down to 2.1:1), so here they are darker shades of the same hues.

use std::{
    io::IsTerminal,
    sync::{OnceLock, RwLock},
    time::Duration,
};

use anstyle::{Ansi256Color, AnsiColor, Color, RgbColor};
use terminal_colorsaurus::{QueryOptions, ThemeMode, theme_mode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Colors {
    /// Headings, keys to press, the proxy route, traffic.
    pub accent: Color,
    pub good: Color,
    /// Warnings and the direct route.
    pub caution: Color,
    pub bad: Color,
}

/// `0xRRGGBB` and the nearest of the 256 colours that passes the same checks.
type Shade = (u32, u8);

pub struct Theme {
    pub name: &'static str,
    pub about: &'static str,
    /// Accent, good, caution, bad: first for a dark background, then for a light one.
    /// `None` leaves the choice to the palette of the terminal.
    shades: Option<[[Shade; 4]; 2]>,
}

pub const DEFAULT: &str = "tokyo-night";

pub const THEMES: [Theme; 5] = [
    Theme {
        name: "tokyo-night",
        about: "blue, sea green, sand, pink",
        shades: Some([
            [(0x7aa2f7, 75), (0x73daca, 80), (0xe0af68, 179), (0xf7768e, 204)],
            [(0x065ed3, 26), (0x1f6a5f, 23), (0x7b530a, 94), (0xc2134f, 125)],
        ]),
    },
    Theme {
        name: "catppuccin",
        about: "mauve, teal, peach, soft red",
        shades: Some([
            [(0xcba6f7, 183), (0x94e2d5, 152), (0xfab387, 216), (0xf38ba8, 211)],
            [(0x883aef, 93), (0x127980, 23), (0x9b6007, 130), (0xac042c, 124)],
        ]),
    },
    Theme {
        name: "gruvbox",
        about: "dusty rose, green, bright yellow, red",
        shades: Some([
            [(0xd3869b, 175), (0x8ec07c, 114), (0xfabd2f, 214), (0xfb4934, 203)],
            [(0x8d3c71, 89), (0x3a7954, 29), (0x996103, 130), (0x9d020a, 124)],
        ]),
    },
    Theme {
        name: "rose-pine",
        about: "lavender, pale blue, gold, rose",
        shades: Some([
            [(0xc4a7e7, 147), (0x9ccfd8, 116), (0xf6c177, 215), (0xeb6f92, 204)],
            [(0x865caf, 97), (0x447780, 24), (0x9a6416, 94), (0xc23e6a, 131)],
        ]),
    },
    Theme { name: "terminal", about: "the colours set in your terminal", shades: None },
];

/// What `cage` looks like when nothing better is known: the palette of the
/// terminal fits its background by itself.
const PLAIN: Colors = Colors {
    accent: Color::Ansi(AnsiColor::Cyan),
    good: Color::Ansi(AnsiColor::Green),
    caution: Color::Ansi(AnsiColor::Yellow),
    bad: Color::Ansi(AnsiColor::Red),
};

static ACTIVE: RwLock<Colors> = RwLock::new(PLAIN);

pub fn colors() -> Colors {
    ACTIVE.read().map_or(PLAIN, |colors| *colors)
}

pub fn switch_to(theme: &Theme) {
    if let Ok(mut active) = ACTIVE.write() {
        *active = Screen::detect(theme.shades.is_some()).colors(theme);
    }
}

pub fn find(name: &str) -> Option<&'static Theme> {
    THEMES.iter().find(|t| t.name == name)
}

/// Comes before anything is printed or asked: finding out the background is a
/// dialogue with the terminal. An unknown name is not worth refusing to
/// work, so it comes back as the text of a warning.
pub fn activate(saved: Option<&str>) -> Option<String> {
    let name = saved.unwrap_or(DEFAULT);
    let theme = find(name);
    if let Some(theme) = theme.or_else(|| find(DEFAULT)) {
        switch_to(theme);
    }
    theme.is_none().then(|| format!("settings.toml: there is no theme `{name}`, to see them all: cage theme"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Depth {
    Sixteen,
    Fixed,
    True,
}

/// What the terminal can show.
#[derive(Debug, Clone, Copy)]
pub struct Screen {
    depth: Depth,
    light: bool,
}

impl Screen {
    pub fn detect(needs_background: bool) -> Self {
        let depth = depth(|name| std::env::var(name).unwrap_or_default());
        let asks = needs_background && depth != Depth::Sixteen && owns_terminal();
        Self { depth, light: asks && has_light_background() }
    }

    /// Whether the themes look different here at all.
    pub fn shows_themes(self) -> bool {
        self.depth != Depth::Sixteen
    }

    pub fn colors(self, theme: &Theme) -> Colors {
        let (Some([dark, light]), true) = (theme.shades, self.shows_themes()) else { return PLAIN };
        let [accent, good, caution, bad] = if self.light { light } else { dark }.map(|(rgb, index)| match self.depth {
            Depth::True => {
                let [_, r, g, b] = rgb.to_be_bytes();
                Color::Rgb(RgbColor(r, g, b))
            }
            _ => Color::Ansi256(Ansi256Color(index)),
        });
        Colors { accent, good, caution, bad }
    }
}

fn depth(var: impl Fn(&str) -> String) -> Depth {
    // Every console of Windows 10 and 11 has them, but none of them says so.
    if matches!(var("COLORTERM").as_str(), "truecolor" | "24bit") || cfg!(windows) {
        Depth::True
    } else if var("TERM").contains("256color") {
        Depth::Fixed
    } else {
        Depth::Sixteen
    }
}

/// Asking is safe only when nobody else reads this terminal: not a pager after
/// a pipe and not the shell while `cage` is in the background, where changing
/// the terminal mode would suspend it.
fn owns_terminal() -> bool {
    #[cfg(unix)]
    let in_front = rustix::termios::tcgetpgrp(std::io::stdin()).is_ok_and(|group| group == rustix::process::getpgrp());
    #[cfg(not(unix))]
    let in_front = true;
    in_front && std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// Asked once. A terminal that does not answer counts as dark: most of them are.
fn has_light_background() -> bool {
    static LIGHT: OnceLock<bool> = OnceLock::new();
    *LIGHT.get_or_init(|| {
        let mut options = QueryOptions::default();
        // The terminal runs on the same computer, a second would only be a pause.
        options.timeout = Duration::from_millis(500);
        matches!(theme_mode(options), Ok(ThemeMode::Light))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(not(windows))]
    fn colour_depth_comes_from_the_environment() {
        for (colorterm, term, expected) in [
            ("truecolor", "xterm-256color", Depth::True),
            ("", "xterm-256color", Depth::Fixed),
            ("", "xterm", Depth::Sixteen),
            ("", "", Depth::Sixteen),
        ] {
            assert_eq!(depth(|name| if name == "COLORTERM" { colorterm } else { term }.to_owned()), expected);
        }
    }

    #[test]
    fn a_simple_terminal_keeps_its_own_colours() {
        for theme in &THEMES {
            assert_eq!(Screen { depth: Depth::Sixteen, light: true }.colors(theme), PLAIN);
        }
        assert_eq!(Screen { depth: Depth::True, light: true }.colors(find("terminal").unwrap()), PLAIN);
        assert!(!Screen { depth: Depth::Sixteen, light: false }.shows_themes(), "nothing to choose from");
        assert!(Screen { depth: Depth::Fixed, light: false }.shows_themes());
    }

    /// The contrast of WCAG 2.
    fn contrast(a: Color, b: (u8, u8, u8)) -> f64 {
        let light = |(r, g, b): (u8, u8, u8)| {
            let [r, g, b] = [r, g, b].map(|v| {
                let v = f64::from(v) / 255.0;
                if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
            });
            0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05
        };
        let a = match a {
            Color::Rgb(RgbColor(r, g, b)) => (r, g, b),
            Color::Ansi256(Ansi256Color(i)) => {
                let step = |n: u8| [0, 95, 135, 175, 215, 255][usize::from(n % 6)];
                (step((i - 16) / 36), step((i - 16) / 6), step(i - 16))
            }
            Color::Ansi(_) => panic!("depends on the terminal"),
        };
        let (a, b) = (light(a), light(b));
        a.max(b) / a.min(b)
    }

    #[test]
    fn text_is_readable_on_the_background_it_is_made_for() {
        for theme in THEMES.iter().filter(|t| t.shades.is_some()) {
            for depth in [Depth::True, Depth::Fixed] {
                for (light, background) in [(false, (0x1e, 0x1e, 0x1e)), (true, (0xff, 0xff, 0xff))] {
                    let c = Screen { depth, light }.colors(theme);
                    for color in [c.accent, c.good, c.caution, c.bad] {
                        let contrast = contrast(color, background);
                        assert!(contrast >= 4.4, "{} {depth:?} {color:?}: {contrast:.1}", theme.name);
                    }
                }
            }
        }
    }

    #[test]
    fn the_default_theme_exists() {
        assert!(find(DEFAULT).is_some());
        assert!(find("neon").is_none());
    }
}
