//! Layout of the dashboard. Colours come from the 16-colour palette and the
//! background is never set, so it fits light and dark themes; everything a
//! colour says is also said in words.

use chrono::{DateTime, NaiveDateTime, TimeDelta, Utc};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style, Stylize},
    text::{Line, Span},
    widgets::{Block, Clear, Padding, Paragraph},
};

use super::{
    chart::{self, TimeAxis},
    input::{Panel, Ui},
    model::{Lists, Model, Slot},
    panels::{ACCENT, BAD, CAUTION, DIM, Table},
    text,
};
use crate::ui::bytes;

pub const MIN_WIDTH: u16 = 60;
pub const MIN_HEIGHT: u16 = 18;

/// Local wall-clock time; fixed in tests.
pub type Clock = fn(DateTime<Utc>) -> NaiveDateTime;

/// Everything outside the user's control that one frame shows.
pub struct Screen<'a> {
    pub profile: &'a str,
    pub model: &'a Model,
    pub now: DateTime<Utc>,
    pub clock: Clock,
}

pub fn draw(frame: &mut Frame, ui: &mut Ui, screen: &Screen) {
    let area = frame.area();
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        return too_small(frame, area);
    }
    let lists = screen.model.lists(&ui.filter);
    // Extra lines go to air first, then to the chart, the rest to the lists.
    let air = u16::from(area.height >= 22);
    let grid = area.width >= 96 && area.height >= 28;
    let chart_rows = if grid { ((area.height - 18) / 3).min(8) } else { (area.height / 7).min(5) };
    let rate_rows = if grid { 2 + u16::from(area.height >= 40) } else { 0 };
    let chart_height = 2 + chart_rows + if grid { 1 + rate_rows } else { 0 };
    let [header, _, tiles, _, traffic, _, body, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(air),
        Constraint::Length(2),
        Constraint::Length(air),
        Constraint::Length(chart_height),
        Constraint::Length(air),
        Constraint::Fill(1),
        Constraint::Length(1),
    ])
    .areas(area.inner(ratatui::layout::Margin::new(1, 0)));

    draw_header(frame, header, ui, screen);
    draw_tiles(frame, tiles, screen);
    draw_traffic(frame, traffic, rate_rows, ui.failures_only, screen);
    if grid {
        draw_grid(frame, body, ui, &lists, screen);
    } else {
        draw_tabs(frame, body, ui, &lists, screen);
    }
    // The right margin is free for it: 60 columns are only just enough.
    draw_footer(frame, Rect { width: footer.width + 1, ..footer }, ui);
    if ui.help {
        draw_help(frame, area);
    }
}

fn too_small(frame: &mut Frame, area: Rect) {
    let text = format!(
        "Window {}x{} is too small for the dashboard, at least {MIN_WIDTH}x{MIN_HEIGHT} is needed. Enlarge it or press q.",
        area.width, area.height
    );
    let lines: Vec<Line> = text::wrap(&text, usize::from(area.width)).into_iter().map(Line::raw).collect();
    frame.render_widget(Paragraph::new(lines), area);
}

fn draw_header(frame: &mut Frame, area: Rect, ui: &Ui, screen: &Screen) {
    let (state, style) = match screen.model.session() {
        Some(s) => {
            let since = DateTime::from_timestamp(s.started_at, 0).unwrap_or(screen.now);
            let mut state = format!("running {}", age(screen.now - since));
            if area.width >= 76 {
                state += &(screen.clock)(since).format(", since %H:%M").to_string();
            }
            (state, Style::new().fg(Color::Green))
        }
        None => ("session not running".into(), CAUTION),
    };
    let profile = text::shorten(screen.profile, usize::from(area.width) - 46);
    let left = Line::from(vec!["cage ".bold(), profile.into(), "   ".into(), Span::styled(state, style)]);
    let mut right = Vec::new();
    if !ui.filter.is_empty() && !ui.typing {
        right.push(Span::styled(format!("filter: {}", text::shorten(&ui.filter, 16)), CAUTION));
        right.push("   ".into());
    }
    if ui.paused {
        right.push(" PAUSED ".reversed());
        right.push(" ".into());
    }
    // A finished session may be from another day.
    let frozen = screen.model.session().is_none() && !screen.model.is_empty();
    let format = if frozen { "as of %b %-d, %H:%M" } else { "%H:%M:%S" };
    right.push(Span::styled((screen.clock)(screen.now).format(format).to_string(), DIM));
    let right = Line::from(right).right_aligned();
    let [l, r] = Layout::horizontal([Constraint::Fill(1), Constraint::Length(right.width() as u16 + 2)]).areas(area);
    frame.render_widget(left, l);
    frame.render_widget(right, r);
}

fn draw_tiles(frame: &mut Frame, area: Rect, screen: &Screen) {
    let t = &screen.model.totals;
    let failed = if t.failed > 0 { BAD } else { Style::new() };
    let mut tiles = vec![
        ("Downloaded", bytes(t.down), Style::new()),
        ("Uploaded", bytes(t.up), Style::new()),
        ("Open", screen.model.active_count().to_string(), ACCENT),
        ("Started", t.started.to_string(), Style::new()),
        ("Failures", t.failed.to_string(), failed),
    ];
    // Rare enough to give way on a narrow screen.
    if area.width >= 84 {
        tiles.push(("Images", t.images.to_string(), Style::new()));
    }
    let cells = Layout::horizontal(vec![Constraint::Fill(1); tiles.len()]).split(area);
    for ((label, value, style), cell) in tiles.into_iter().zip(cells.iter()) {
        let lines = vec![Line::styled(label, DIM), Line::styled(value, style.add_modifier(Modifier::BOLD))];
        frame.render_widget(Paragraph::new(lines), *cell);
    }
}

fn draw_traffic(frame: &mut Frame, area: Rect, rate_rows: u16, failures_only: bool, screen: &Screen) {
    let axis = TimeAxis::for_width(area.width);
    let slots = screen.model.chart(screen.now, axis.columns, axis.step);
    let values = |f: fn(&Slot) -> u64| slots.iter().map(f).collect::<Vec<_>>();
    let volume = ("Volume of closed connections", values(|s| s.bytes), bytes as fn(u64) -> String, ACCENT);
    let count: fn(u64) -> String = |n| n.to_string();
    let failed = ("Failures", values(|s| s.failed), count, BAD);
    let started = ("New connections", values(|s| s.started), count, DIM);

    let step = format!("column: {} s", axis.step);
    let mut y = area.y;
    let mut plot = |(title, values, unit, style): (&str, Vec<u64>, _, _), rows: u16, first: bool| {
        let line = Rect { y, height: 1, ..area };
        if first {
            rule(frame, line, title, &step, false);
        } else {
            frame.render_widget(Line::styled(title, DIM), line);
        }
        chart::columns(frame.buffer_mut(), Rect { y: y + 1, height: rows, ..area }, &values, unit, style);
        y += 1 + rows;
    };
    let main_rows = area.height - 2 - if rate_rows > 0 { 1 + rate_rows } else { 0 };
    match (rate_rows > 0, failures_only) {
        (true, _) => {
            plot(volume, main_rows, true);
            plot(if failures_only { failed } else { started }, rate_rows, false);
        }
        (false, true) => plot(failed, main_rows, true),
        (false, false) => plot(volume, main_rows, true),
    }
    let end = match screen.model.session() {
        Some(_) => "now".into(),
        None => (screen.clock)(screen.now).format("%H:%M:%S").to_string(),
    };
    axis.draw(frame.buffer_mut(), Rect { y, height: 1, ..area }, &end);
}

fn draw_grid(frame: &mut Frame, area: Rect, ui: &mut Ui, lists: &Lists, screen: &Screen) {
    if ui.failures_only {
        return draw_panel(frame, area, Panel::Failures, ui, lists, screen);
    }
    let failures = (area.height / 3).clamp(4, 14);
    let [top, _, bottom] =
        Layout::vertical([Constraint::Fill(1), Constraint::Length(1), Constraint::Length(failures)]).areas(area);
    let [left, _, right] =
        Layout::horizontal([Constraint::Fill(11), Constraint::Length(3), Constraint::Fill(9)]).areas(top);
    draw_panel(frame, left, Panel::Active, ui, lists, screen);
    draw_panel(frame, right, Panel::Hosts, ui, lists, screen);
    draw_panel(frame, bottom, Panel::Failures, ui, lists, screen);
}

fn draw_panel(frame: &mut Frame, area: Rect, panel: Panel, ui: &mut Ui, lists: &Lists, screen: &Screen) {
    let focused = ui.panel == panel;
    let body = Rect { y: area.y + 1, height: area.height.saturating_sub(1), ..area };
    let table = Table::new(panel, lists, ui, screen, usize::from(area.width));
    let mut top = 0;
    let hidden = table.draw(frame, body, if focused { &mut ui.scroll } else { &mut top });
    let title = match panel {
        Panel::Active => format!("Open connections {}", lists.active.len()),
        Panel::Hosts => "Traffic by host".into(),
        Panel::Failures => format!("Failures {}", lists.failure_count()),
    };
    rule(frame, Rect { height: 1, ..area }, &title, &hidden.unwrap_or_default(), focused);
}

/// One list at a time under a row of tabs.
fn draw_tabs(frame: &mut Frame, area: Rect, ui: &mut Ui, lists: &Lists, screen: &Screen) {
    if ui.failures_only {
        return draw_panel(frame, area, Panel::Failures, ui, lists, screen);
    }
    let mut tabs = Vec::new();
    for panel in [Panel::Active, Panel::Hosts, Panel::Failures] {
        let (name, count) = match panel {
            Panel::Active => ("Connections", lists.active.len() as u64),
            Panel::Hosts => ("Hosts", lists.hosts.len() as u64),
            Panel::Failures => ("Failures", lists.failure_count()),
        };
        tabs.push(match ui.panel == panel {
            true => Span::styled(format!("[{name} {count}]"), ACCENT.add_modifier(Modifier::BOLD)),
            false => Span::styled(format!(" {name} {count} "), DIM),
        });
        tabs.push(" ".into());
    }
    let tabs = Line::from(tabs);
    let body = Rect { y: area.y + 1, height: area.height - 1, ..area };
    let table = Table::new(ui.panel, lists, ui, screen, usize::from(area.width));
    let hidden = table.draw(frame, body, &mut ui.scroll);
    let used = tabs.width() as u16;
    frame.render_widget(tabs, Rect { height: 1, ..area });
    let rest = Rect { x: area.x + used, width: area.width - used, height: 1, ..area };
    frame.render_widget(Line::styled(hidden.unwrap_or_default(), DIM).right_aligned(), rest);
}

/// `── Title ─────── note ──`; the focused panel has a heavy line.
fn rule(frame: &mut Frame, area: Rect, title: &str, note: &str, focused: bool) {
    let (dash, line, name) = match focused {
        true => ("━", ACCENT, ACCENT.add_modifier(Modifier::BOLD)),
        false => ("─", DIM, Style::new().add_modifier(Modifier::BOLD)),
    };
    let note = if note.is_empty() { String::new() } else { format!(" {note} ") };
    let used = 2 + 1 + text::width(title) + 1 + text::width(&note) + 2;
    let spans = vec![
        Span::styled(dash.repeat(2), line),
        Span::styled(format!(" {title} "), name),
        Span::styled(dash.repeat(usize::from(area.width).saturating_sub(used)), line),
        Span::styled(note, DIM),
        Span::styled(dash.repeat(2), line),
    ];
    frame.render_widget(Line::from(spans), area);
}

fn draw_footer(frame: &mut Frame, area: Rect, ui: &Ui) {
    let key = |k: &'static str, what: &'static str| vec![k.bold(), Span::styled(format!(" {what}"), DIM)];
    if ui.typing {
        // The end of a long filter is the part being typed.
        let shown = text::width(&ui.filter).saturating_sub(usize::from(area.width) - 34);
        let mut spans =
            vec!["Filter: ".into(), ui.filter.chars().skip(shown).collect::<String>().bold(), "_   ".into()];
        spans.extend(key("Enter", "done   "));
        spans.extend(key("Esc", "clear"));
        return frame.render_widget(Line::from(spans), area);
    }
    let mut keys = vec![
        ("q", "quit"),
        ("Tab", "panel"),
        ("p", if ui.paused { "resume" } else { "pause" }),
        ("f", if ui.failures_only { "all" } else { "failures" }),
        ("/", "filter"),
        ("?", "help"),
    ];
    if area.width >= 76 {
        keys.insert(2, ("j/k", "scroll"));
    }
    let mut spans = Vec::new();
    for (k, what) in keys {
        spans.extend(key(k, what));
        spans.push("  ".into());
    }
    frame.render_widget(Line::from(spans), area);
}

fn draw_help(frame: &mut Frame, area: Rect) {
    let keys = [
        ("q, Esc", "quit"),
        ("Tab", "go to the next panel"),
        ("j/k", "scroll, the arrow keys work too"),
        ("p", "pause the screen, the log is still written"),
        ("f", "show only failures"),
        ("/", "search by name, Esc clears it"),
    ];
    let mut lines: Vec<Line> =
        keys.iter().map(|(k, what)| Line::from(vec![format!("{k:<8}").bold(), (*what).into()])).collect();
    lines.push(Line::default());
    let about = "The volume of a connection becomes known when it closes. That is why the totals and the chart leave out \
                 open connections. \"Waiting\" means that the bridge is still connecting.";
    lines.extend(text::wrap(about, 50).into_iter().map(|l| Line::styled(l, DIM)));

    let (width, height) = (56, lines.len() as u16 + 4);
    let popup = area.centered(Constraint::Length(width), Constraint::Length(height));
    let block = Block::bordered().title(" Help ".bold()).border_style(ACCENT).padding(Padding::new(2, 2, 1, 1));
    frame.render_widget(Clear, popup);
    frame.render_widget(Paragraph::new(lines).block(block), popup);
}

/// `14 s`, `2 min 05 s`, `1 h 12 min`: at most eleven cells for four days.
pub fn age(d: TimeDelta) -> String {
    let s = d.num_seconds().max(0);
    match s {
        0..60 => format!("{s} s"),
        60..3600 => format!("{} min {:02} s", s / 60, s % 60),
        _ => format!("{} h {:02} min", s / 3600, s / 60 % 60),
    }
}

#[cfg(test)]
#[path = "view_tests.rs"]
mod tests;
