use cage_core::{Route, state::Session};
use cage_net::{Event, Kind};
use ratatui::{Terminal, backend::TestBackend};

use super::*;

const NOW: i64 = 1_000_000;

fn event(ago: i64, id: u64, kind: Kind, target: &str) -> Event {
    let mut e = Event::new(id, kind);
    e.ts = DateTime::from_timestamp(NOW - ago, 0).unwrap();
    e.target = target.into();
    e.route = Some(Route::Proxy);
    e
}

fn model(running: bool) -> Model {
    let mut m = Model::default();
    if running {
        m.set_session(Some(Session { pid: 1, proxy_port: 1, clipboard_port: None, started_at: NOW - 125 }));
    }
    m.apply(&event(100, 1, Kind::Start, "api.example.com:443"));
    m.apply(&event(99, 1, Kind::Open, "api.example.com:443"));
    m.apply(&event(90, 2, Kind::Start, "files.example.org:443"));
    m.apply(&Event { up: 1024, down: 3 << 20, ..event(60, 2, Kind::Close, "files.example.org:443") });
    m.apply(&event(3, 3, Kind::Start, "slow.example.net:443"));
    for id in 4..6 {
        let mut e = event(30, id, Kind::Fail, "router.local:80");
        (e.route, e.reason) = (Some(Route::Direct), Some("local network address: 192.168.1.1".into()));
        m.apply(&e);
    }
    m
}

fn draw_at(width: u16, height: u16, ui: &mut Ui, model: &Model) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    let now = model.moment(DateTime::from_timestamp(NOW, 0).unwrap());
    let screen = Screen { profile: "work", model, now, clock: |t| t.naive_utc() };
    terminal.draw(|f| draw(f, ui, &screen)).unwrap();
    let buffer = terminal.backend().buffer();
    let line = |y| (0..width).map(|x| buffer[(x, y)].symbol()).collect::<String>().trim_end().to_owned();
    (0..height).map(line).collect::<Vec<_>>().join("\n")
}

fn assert_shows(screen: &str, facts: &[&str]) {
    for fact in facts {
        assert!(screen.contains(fact), "`{fact}` is missing in\n{screen}");
    }
}

#[test]
fn key_facts_are_visible_at_every_supported_size() {
    let m = model(true);
    for (w, h) in [(60, 18), (80, 24), (100, 30), (160, 45)] {
        let mut ui = Ui::new(false);
        let first = draw_at(w, h, &mut ui, &m);
        assert_shows(&first, &["work", "running 2 min 05 s", "3.0 MB", "1.0 KB", "Volume of closed connections"]);
        assert_shows(&first, &["api.example.com:443", "1 min 40 s", "waiting 3 s", "█", "now", "q quit", "? help"]);
        ui.panel = Panel::Hosts;
        assert_shows(&draw_at(w, h, &mut ui, &m), &["files.example.org", "100%"]);
        ui.panel = Panel::Failures;
        let failures = draw_at(w, h, &mut ui, &m);
        assert_shows(
            &failures,
            &["Failures 2", "[DIRECT]", "router.local:80", "×2", "local network address: 192.168.1.1"],
        );
    }
}

#[test]
fn wide_screens_show_all_lists_at_once() {
    for (w, h) in [(100, 30), (160, 45)] {
        let all = draw_at(w, h, &mut Ui::new(false), &model(true));
        assert_shows(&all, &["Open connections 2", "Traffic by host", "Failures 2", "New connections"]);
        let failed = draw_at(w, h, &mut Ui::new(true), &model(true));
        assert!(failed.contains("router.local:80") && !failed.contains("Traffic by host"), "{failed}");
    }
}

#[test]
fn a_finished_session_has_nothing_open() {
    let screen = draw_at(100, 30, &mut Ui::new(false), &model(false));
    assert_shows(&screen, &["session not running", "Open connections 0", "as of Jan 12", "3.0 MB"]);
    assert!(!screen.contains("now"), "{screen}");
    assert_shows(&draw_at(60, 18, &mut Ui::new(false), &Model::default()), &["start it: cage start"]);
}

#[test]
fn scrolling_stops_at_the_last_row() {
    let mut m = model(true);
    for id in 100..140 {
        m.apply(&event(2, id, Kind::Open, &format!("host-{id}.com:443")));
    }
    let mut ui = Ui::new(false);
    ui.scroll = 1000;
    let screen = draw_at(60, 18, &mut ui, &m);
    assert_shows(&screen, &["host-139.com:443", "35-42 of 42"]);
    assert_eq!(ui.scroll, 34);
}

#[test]
fn modes_are_named_in_words() {
    let m = model(true);
    let mut ui = Ui::new(false);
    (ui.paused, ui.filter) = (true, "nothing-like-this".into());
    assert_shows(&draw_at(100, 30, &mut ui, &m), &["PAUSED", "filter: ", "Nothing matches the filter"]);
    ui.typing = true;
    assert_shows(&draw_at(60, 18, &mut ui, &m), &["Filter: nothing-like-this_", "Esc clear"]);
    ui.help = true;
    assert_shows(&draw_at(60, 18, &mut ui, &m), &["Help", "show only failures"]);
}

#[test]
fn no_size_breaks_the_layout() {
    let m = model(true);
    // Around every size where the layout changes.
    for w in [1, 20, 59, 60, 61, 77, 78, 85, 86, 95, 96, 97, 112, 200] {
        for h in [1, 5, 17, 18, 19, 21, 22, 27, 28, 29, 40, 50] {
            for panel in [Panel::Active, Panel::Hosts, Panel::Failures] {
                let mut ui = Ui::new(panel == Panel::Failures && h % 2 == 0);
                (ui.panel, ui.help, ui.typing) = (panel, h % 3 == 0, h % 5 == 0);
                draw_at(w, h, &mut ui, &m);
            }
        }
    }
    assert_shows(&draw_at(50, 12, &mut Ui::new(false), &m), &["Window 50x12", "60x18"]);
}
