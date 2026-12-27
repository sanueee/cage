//! The three lists of the dashboard.

use anstyle::RgbColor;
use cage_core::Route;
use chrono::{DateTime, Utc};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style, Stylize},
    text::{Line, Span},
};

use super::{
    input::{Panel, Ui},
    model::{Conn, Failure, Host, Lists, Totals},
    text,
    view::{Clock, Screen, age},
};
use crate::{theme, ui::bytes};

pub const DIM: Style = Style::new().add_modifier(Modifier::DIM);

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

fn fg(color: anstyle::Color) -> Style {
    Style::new().fg(match color {
        anstyle::Color::Ansi(c) => Color::Indexed(c as u8),
        anstyle::Color::Ansi256(c) => Color::Indexed(c.0),
        anstyle::Color::Rgb(RgbColor(r, g, b)) => Color::Rgb(r, g, b),
    })
}

/// `[DIRECT]` and the gap after it.
const ROUTE: usize = 10;
const TIME: usize = 10;
/// `waiting 4 min`.
const AGE: usize = 13;
const BYTES: usize = 7;
/// From here on a failure fits on one line.
const WIDE: usize = 110;
/// Enough for one line that may lose the end of the reason; `f` shows it.
const NARROW: usize = 90;

/// One list, ready to be cut to the visible part.
pub struct Table {
    /// Column names; `None` when the rows explain themselves.
    pub header: Option<Line<'static>>,
    /// Every row has the same number of lines.
    pub rows: Vec<Vec<Line<'static>>>,
    /// Shown instead of the rows when there are none.
    pub empty: &'static str,
}

fn active(conns: &[&Conn], running: bool, now: DateTime<Utc>, width: usize) -> Table {
    let name = width.saturating_sub(ROUTE + AGE + 2);
    let row = |c: &&Conn| {
        let since = now - c.since;
        let age = match (c.open, since.num_minutes()) {
            (true, _) => Span::raw(text::right(&age(since), AGE)),
            (false, 0) => Span::styled(text::right(&format!("waiting {}", age(since)), AGE), caution()),
            (false, min) => Span::styled(text::right(&format!("waiting {min} min"), AGE), caution()),
        };
        vec![Line::from(vec![Span::raw(text::fit(&c.target, name) + "  "), route(c.route), age])]
    };
    Table {
        header: Some(Line::styled(
            format!("{}  {}{}", text::fit("Address", name), text::fit("Route", ROUTE), text::right("Duration", AGE)),
            DIM,
        )),
        rows: conns.iter().map(row).collect(),
        empty: if running { "No open connections now" } else { "Session not running, start it: cage start" },
    }
}

fn hosts(hosts: &[&Host], totals: &Totals, width: usize) -> Table {
    let bar = (width / 5).clamp(6, 30);
    let route_width = if width >= 56 { ROUTE } else { 0 };
    let name = width.saturating_sub(route_width + bar + BYTES + 4 + 3);
    let all = (totals.up + totals.down).max(1);
    let row = |h: &&Host| {
        let share = h.bytes as f64 / all as f64;
        let percent = match (share * 100.0).round() as u64 {
            0 => "<1%".into(),
            n => format!("{n}%"),
        };
        let filled = ((share * bar as f64).round() as usize).clamp(1, bar);
        let mut spans = vec![Span::raw(text::fit(&h.name, name) + " ")];
        if route_width > 0 {
            spans.push(route(h.route));
        }
        spans.extend([
            Span::styled("━".repeat(filled), accent()),
            Span::styled("─".repeat(bar - filled), DIM),
            Span::raw(format!(" {} ", text::right(&bytes(h.bytes), BYTES))),
            Span::styled(text::right(&percent, 4), DIM),
        ]);
        vec![Line::from(spans)]
    };
    Table { header: None, rows: hosts.iter().map(row).collect(), empty: "No connection has closed yet" }
}

fn failures(failures: &[&Failure], clock: Clock, one_line: bool, width: usize) -> Table {
    let longest = failures.iter().map(|f| text::width(&f.target)).max().unwrap_or(0);
    let row = |f: &&Failure| {
        let count = if f.count > 1 { format!("×{}", f.count) } else { String::new() };
        let mut spans =
            vec![Span::styled(text::fit(&clock(f.last).format("%H:%M:%S").to_string(), TIME), DIM), route(f.route)];
        if one_line {
            let name = longest.clamp(12, (width - TIME - ROUTE) * 2 / 5);
            let reason = width - TIME - ROUTE - name - 6 - 2;
            spans.push(Span::raw(text::fit(&f.target, name)));
            spans.push(Span::raw(text::right(&count, 6) + "  ").bold());
            spans.push(Span::styled(text::cut(&f.reason, reason), bad()));
            return vec![Line::from(spans)];
        }
        let name = width.saturating_sub(TIME + ROUTE + 6);
        spans.push(Span::raw(text::fit(&f.target, name)));
        spans.push(Span::raw(text::right(&count, 6)).bold());
        let reason = text::cut(&f.reason, width.saturating_sub(TIME));
        vec![Line::from(spans), Line::from(vec![Span::raw(" ".repeat(TIME)), Span::styled(reason, bad())])]
    };
    Table { header: None, rows: failures.iter().map(row).collect(), empty: "There were no failures" }
}

fn route(route: Option<Route>) -> Span<'static> {
    match route {
        Some(Route::Proxy) => Span::styled(text::fit("[PROXY]", ROUTE), accent()),
        // Leaves with the address of the host, so it should catch the eye.
        Some(Route::Direct) => Span::styled(text::fit("[DIRECT]", ROUTE), caution()),
        None => Span::raw(" ".repeat(ROUTE)),
    }
}

impl Table {
    pub fn new(panel: Panel, lists: &Lists, ui: &Ui, screen: &Screen, width: usize) -> Self {
        let mut table = match panel {
            Panel::Active => active(&lists.active, screen.model.session().is_some(), screen.now, width),
            Panel::Hosts => hosts(&lists.hosts, &screen.model.totals, width),
            Panel::Failures => {
                let one_line = width >= if ui.failures_only { WIDE } else { NARROW };
                failures(&lists.failures, screen.clock, one_line, width)
            }
        };
        if !ui.filter.is_empty() {
            table.empty = "Nothing matches the filter";
        }
        table
    }

    /// Draws the rows from `scroll` on, which is first brought into range.
    /// Says which rows are visible when some do not fit.
    pub fn draw(self, frame: &mut Frame, area: Rect, scroll: &mut usize) -> Option<String> {
        let mut area = area;
        if self.rows.is_empty() {
            *scroll = 0;
            frame.render_widget(Line::styled(self.empty, DIM), area);
            return None;
        }
        if let Some(header) = self.header {
            frame.render_widget(header, Rect { height: area.height.min(1), ..area });
            (area.y, area.height) = (area.y + 1, area.height.saturating_sub(1));
        }
        let lines = self.rows[0].len();
        let (total, fit) = (self.rows.len(), usize::from(area.height) / lines);
        *scroll = (*scroll).min(total.saturating_sub(fit));
        let shown = self.rows.into_iter().skip(*scroll).take(fit).flatten();
        for (y, line) in (area.y..area.bottom()).zip(shown) {
            frame.render_widget(line, Rect { y, height: 1, ..area });
        }
        (total > fit).then(|| format!("{}-{} of {total}", *scroll + 1, *scroll + fit))
    }
}
