//! `cage logs`: the bridge log as text, JSON or a live dashboard.

use std::{
    io::{self, IsTerminal, Write},
    process::ExitCode,
    time::Duration,
};

use anyhow::Context;
use cage_core::Route;
use cage_net::{Event, Kind};
use chrono::{DateTime, Datelike, Local, NaiveDate, TimeZone};

use crate::{
    App, LogsArgs,
    live::{
        self,
        tail::{self, Item},
        text,
    },
    signals::Signals,
    ui,
};

const POLL: Duration = Duration::from_millis(200);
/// Time, kind and route with the gaps after them.
const PREFIX: usize = 8 + 2 + 5 + 2 + 8 + 2;
const GAP: usize = 2;
/// `вверх 12.4 КБ  вниз  1.8 МБ  14.2 с`, without and with the duration.
const DETAILS_NARROW: usize = 6 + 7 + 2 + 5 + 7;
const DETAILS_WIDE: usize = DETAILS_NARROW + 2 + 8;
/// Names shorter than this are not worth cutting to make room for durations.
const TARGET_COMFORT: usize = 28;
const TARGET_MIN: usize = 12;
/// While following, longer names may still come.
const TARGET_FOLLOW: usize = 32;

pub async fn run(app: &App, args: LogsArgs) -> anyhow::Result<ExitCode> {
    if args.live {
        ui::require_terminal()?;
        return live::run(app, args.failed);
    }
    match print(app, &args).await {
        // `cage logs | head` has seen enough.
        Err(e) if is_closed_pipe(&e) => Ok(ExitCode::SUCCESS),
        other => other.map(|()| ExitCode::SUCCESS),
    }
}

fn is_closed_pipe(e: &anyhow::Error) -> bool {
    e.downcast_ref::<io::Error>().is_some_and(|e| e.kind() == io::ErrorKind::BrokenPipe)
}

async fn print(app: &App, args: &LogsArgs) -> anyhow::Result<()> {
    let path = app.paths.log_file(&app.profile);
    // Installed first: Ctrl+C must end a long read with code 0 as well.
    let mut signals = args.follow.then(Signals::listen).transpose()?;
    let unreadable = || format!("не удалось прочитать журнал {}", path.display());

    let (records, mut follower) =
        tail::last(&path, args.lines, |line| Record::parse(line, args.failed)).with_context(unreadable)?;
    if records.is_empty() && args.lines > 0 {
        let _ = writeln!(anstream::stderr(), "{}", ui::paint(ui::DIM, hint(app, args, path.exists())));
    }

    let mut printer = Printer::new(Local, args);
    printer.print(&records, terminal_width())?;
    let Some(signals) = &mut signals else { return Ok(()) };
    loop {
        let mut fresh = Vec::new();
        let mut restarted = None;
        follower
            .poll(|item| match item {
                Item::Line(line) => fresh.extend(Record::parse(line, args.failed)),
                Item::Restarted => restarted = Some(fresh.len()),
            })
            .with_context(unreadable)?;
        let (old, new) = fresh.split_at(restarted.unwrap_or(0));
        printer.print(old, terminal_width())?;
        if restarted.is_some() {
            printer.restarted()?;
        }
        printer.print(new, terminal_width())?;
        tokio::select! {
            _ = signals.next() => return Ok(()),
            () = tokio::time::sleep(POLL) => {}
        }
    }
}

fn hint(app: &App, args: &LogsArgs, exists: bool) -> String {
    let what = match (exists, args.failed) {
        (false, _) => format!("Журнала профиля {} ещё нет: он появится после cage start.", app.profile),
        (true, false) => "Журнал пуст: песочница ещё никуда не подключалась.".into(),
        (true, true) => "Отказов в журнале нет.".into(),
    };
    if args.follow { format!("{what} Жду событий, выход: Ctrl+C.") } else { what }
}

/// `None` when nobody looks at a screen: then nothing is shortened, so that
/// `grep` finds full names.
fn terminal_width() -> Option<usize> {
    if !io::stdout().is_terminal() {
        return None;
    }
    let columns = crossterm::terminal::size().map_or(0, |(w, _)| usize::from(w));
    // Some terminals wrap as soon as the last column is filled.
    Some(if columns == 0 { 80 } else { columns } - 1)
}

/// An event together with the line it was stored as.
struct Record {
    event: Event,
    line: Vec<u8>,
}

impl Record {
    fn parse(line: &[u8], failed_only: bool) -> Option<Self> {
        let event: Event = serde_json::from_slice(line).ok()?;
        (!failed_only || event.kind == Kind::Fail).then(|| Self { event, line: line.to_vec() })
    }
}

/// Column widths for one screen width.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Layout {
    target: usize,
    /// `None`: as long as needed, names are not shortened either.
    details: Option<usize>,
    durations: bool,
}

impl Layout {
    fn new(widest_target: usize, screen: Option<usize>) -> Self {
        let Some(screen) = screen else { return Self { target: widest_target, details: None, durations: true } };
        let room = screen.saturating_sub(PREFIX + GAP);
        let durations = room >= DETAILS_WIDE + widest_target.min(TARGET_COMFORT);
        let details = if durations { DETAILS_WIDE } else { DETAILS_NARROW };
        let target = widest_target.min(room.saturating_sub(details)).max(TARGET_MIN);
        Self { target, details: Some(room.saturating_sub(target)), durations }
    }
}

struct Printer<Tz> {
    tz: Tz,
    json: bool,
    widest_target: usize,
    /// Of the last printed event; the reader assumes today before the first.
    day: NaiveDate,
}

impl<Tz: TimeZone<Offset: std::fmt::Display>> Printer<Tz> {
    fn new(tz: Tz, args: &LogsArgs) -> Self {
        let day = chrono::Utc::now().with_timezone(&tz).date_naive();
        Self { tz, json: args.json, widest_target: if args.follow { TARGET_FOLLOW } else { 0 }, day }
    }

    fn print(&mut self, records: &[Record], screen: Option<usize>) -> io::Result<()> {
        if records.is_empty() {
            return Ok(());
        }
        if self.json {
            let mut out = io::stdout().lock();
            for r in records {
                out.write_all(&r.line)?;
                out.write_all(b"\n")?;
            }
            return out.flush();
        }
        let mut out = anstream::stdout().lock();
        out.write_all(self.render(records.iter().map(|r| &r.event), screen).as_bytes())?;
        out.flush()
    }

    fn restarted(&self) -> io::Result<()> {
        if self.json {
            return Ok(());
        }
        let mut out = anstream::stdout().lock();
        writeln!(out, "{}", ui::paint(ui::DIM, "── журнал начат заново ──"))?;
        out.flush()
    }

    fn render<'a>(&mut self, events: impl Iterator<Item = &'a Event> + Clone, screen: Option<usize>) -> String {
        let widest = events.clone().map(|e| text::width(&text::target(e))).max().unwrap_or(0);
        self.widest_target = self.widest_target.max(widest);
        let layout = Layout::new(self.widest_target, screen);
        let mut out = String::new();
        for e in events {
            let time = e.ts.with_timezone(&self.tz);
            if time.date_naive() != self.day {
                self.day = time.date_naive();
                out += &ui::paint(ui::DIM, format!("── {} ──", date(self.day)));
                out.push('\n');
            }
            out += &line(e, &time, layout);
        }
        out
    }
}

fn line<Tz: TimeZone<Offset: std::fmt::Display>>(e: &Event, time: &DateTime<Tz>, layout: Layout) -> String {
    let kind = match e.kind {
        Kind::Start => ui::DIM,
        Kind::Open => ui::GOOD,
        Kind::Close => anstyle::Style::new(),
        Kind::Fail => ui::BAD,
        Kind::Clip => ui::ACCENT,
    };
    let route = match e.route {
        Some(Route::Proxy) => ui::paint(ui::ACCENT, "[PROXY] "),
        // Leaves with the address of the host, so it should catch the eye.
        Some(Route::Direct) => ui::paint(ui::CAUTION, "[DIRECT]"),
        None => " ".repeat(8),
    };
    let name = text::target(e);
    let name = match layout.details {
        Some(_) => text::fit(&name, layout.target),
        None => name + &" ".repeat(layout.target.saturating_sub(text::width(&text::target(e)))),
    };
    let start = format!(
        "{}  {}  {route}  {name}  ",
        ui::paint(ui::DIM, time.format("%H:%M:%S")),
        ui::paint(kind, format!("{:<5}", e.kind)),
    );

    let style = match e.kind {
        Kind::Start | Kind::Open => ui::DIM,
        _ => anstyle::Style::new(),
    };
    let mut out = String::new();
    let (details, room) = (details(e, layout.durations), layout.details.unwrap_or(usize::MAX));
    // Only a reason is worth a second line.
    let parts = if e.kind == Kind::Fail { text::wrap(&details, room) } else { vec![text::cut(&details, room)] };
    for (i, part) in parts.iter().enumerate() {
        let start = if i == 0 { start.clone() } else { " ".repeat(PREFIX + layout.target + GAP) };
        let line = if part.is_empty() { start } else { start + &ui::paint(style, part) };
        out += line.trim_end();
        out.push('\n');
    }
    out
}

fn details(e: &Event, durations: bool) -> String {
    let took = ui::duration(Duration::from_millis(e.ms));
    match e.kind {
        Kind::Start => e.rule.as_deref().map_or_else(String::new, |r| format!("правило {}", text::clean(r))),
        Kind::Open => took,
        Kind::Close => {
            let traffic =
                format!("вверх {}  вниз {}", text::right(&ui::bytes(e.up), 7), text::right(&ui::bytes(e.down), 7));
            if durations { format!("{traffic}  {}", text::right(&took, 8)) } else { traffic }
        }
        Kind::Fail => text::reason(e),
        Kind::Clip => format!("изображение {}", ui::bytes(e.down)),
    }
}

fn date(d: NaiveDate) -> String {
    const MONTHS: [&str; 12] = [
        "января",
        "февраля",
        "марта",
        "апреля",
        "мая",
        "июня",
        "июля",
        "августа",
        "сентября",
        "октября",
        "ноября",
        "декабря",
    ];
    format!("{} {} {}", d.day(), MONTHS[d.month0() as usize], d.year())
}

#[cfg(test)]
#[path = "logs_tests.rs"]
mod tests;
