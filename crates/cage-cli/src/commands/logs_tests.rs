use chrono::Utc;

use super::*;

fn event(ts: &str, kind: Kind, target: &str) -> Event {
    let mut e = Event::new(1, kind);
    e.ts = ts.parse().unwrap();
    e.target = target.into();
    e.route = (kind != Kind::Clip).then_some(Route::Proxy);
    e
}

fn sample() -> Vec<Event> {
    let at = |s| format!("2026-03-05T12:03:{s}Z");
    let open = Event { ms: 87, ..event(&at("41"), Kind::Open, "api.example.com:443") };
    let close =
        Event { up: 12_698, down: 1_887_437, ms: 14_200, ..event(&at("55"), Kind::Close, "api.example.com:443") };
    let mut fail = event(&at("58"), Kind::Fail, "router.local:80");
    fail.route = Some(Route::Direct);
    fail.reason = Some("local network address: 192.168.1.1".into());
    let clip = Event { down: 348_160, ..event(&at("59"), Kind::Clip, "") };
    vec![event(&at("40"), Kind::Start, "api.example.com:443"), open, close, fail, clip]
}

/// Rendered lines without colours, as if the previous event was on March 5.
fn render(events: &[Event], screen: Option<usize>) -> Vec<String> {
    let day = NaiveDate::from_ymd_opt(2026, 3, 5).unwrap();
    let mut p = Printer { tz: Utc, json: false, widest_target: 0, day };
    let text = p.render(events.iter(), screen);
    anstream::adapter::strip_str(&text).to_string().lines().map(str::to_owned).collect()
}

#[test]
fn columns_line_up() {
    assert_eq!(
        render(&sample(), Some(119)),
        [
            "12:03:40  START  [PROXY]   api.example.com:443",
            "12:03:41  OPEN   [PROXY]   api.example.com:443  87 ms",
            "12:03:55  CLOSE  [PROXY]   api.example.com:443  up 12.4 KB  down  1.8 MB     14.2 s",
            "12:03:58  FAIL   [DIRECT]  router.local:80      local network address: 192.168.1.1",
            "12:03:59  CLIP             clipboard            image 340 KB",
        ]
    );
}

#[test]
fn never_wider_than_the_screen() {
    let mut events = sample();
    events.push(event("2026-03-05T12:04:00Z", Kind::Fail, &format!("{}.example.com:443", "long-label.".repeat(20))));
    events[5].reason =
        Some("proxy refused: the server rules do not allow this connection, try a different proxy".into());
    for screen in [59, 79, 99, 159] {
        let lines = render(&events, Some(screen));
        assert!(lines.iter().all(|l| text::width(l) <= screen), "{screen}: {lines:#?}");
        let all = lines.join("\n");
        assert!(all.contains(".example.com:443") || screen < 79, "{all}");
        for word in events[5].reason.as_deref().unwrap().split(' ') {
            assert!(all.contains(word), "{screen}: {word} is missing in {all}");
        }
        // Continuation lines start in the column of the reason.
        let column = |l: &str| l.chars().count() - l.trim_start().chars().count();
        let wrapped: Vec<_> = lines.iter().filter(|l| l.starts_with(' ')).map(|l| column(l)).collect();
        assert!(wrapped.iter().all(|c| *c == wrapped[0] && *c > PREFIX), "{all}");
    }
}

#[test]
fn piped_output_keeps_full_names() {
    let name = format!("{}example.com:443", "long-label.".repeat(20));
    let lines = render(&[event("2026-03-05T12:04:00Z", Kind::Start, &name)], None);
    assert!(lines[0].ends_with(&name));
}

#[test]
fn a_new_day_gets_a_separator() {
    let events = [
        event("2026-03-05T23:59:59Z", Kind::Start, "a:1"),
        event("2026-03-06T00:00:01Z", Kind::Start, "b:1"),
        event("2026-03-06T00:00:02Z", Kind::Start, "c:1"),
    ];
    let lines = render(&events, Some(100));
    assert_eq!((lines.len(), lines[1].as_str()), (4, "── March 6, 2026 ──"));
}

#[test]
fn sandbox_text_cannot_drive_the_terminal() {
    let mut e = event("2026-03-05T12:00:00Z", Kind::Fail, "evil\x1b]0;title\x07.com:443");
    e.reason = Some("\x1b[2J\r\ndirt".into());
    let day = NaiveDate::from_ymd_opt(2026, 3, 5).unwrap();
    let text = Printer { tz: Utc, json: false, widest_target: 0, day }.render([&e].into_iter(), Some(100));
    assert_eq!(text.lines().count(), 1);
    assert!(!text.contains(['\x07', '\r']) && !text.contains("\x1b]") && !text.contains("\x1b[2J"));
}

#[test]
fn broken_and_foreign_lines_are_skipped() {
    let good = serde_json::to_vec(&sample()[3]).unwrap();
    assert_eq!(Record::parse(&good, true).unwrap().line, good);
    assert!(Record::parse(&good[..good.len() - 5], false).is_none());
    assert!(Record::parse(b"", false).is_none());
    assert!(Record::parse(&serde_json::to_vec(&sample()[0]).unwrap(), true).is_none());
}
