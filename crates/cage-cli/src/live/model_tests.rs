use super::*;

fn session(started_at: i64) -> Option<Session> {
    Some(Session { pid: 1, proxy_port: 1, clipboard_port: None, started_at })
}

fn running() -> Model {
    let mut m = Model::default();
    m.set_session(session(1000));
    m
}

/// An event `at` seconds after the start of the epoch.
fn event(at: i64, id: u64, kind: Kind, target: &str) -> Event {
    let mut e = Event::new(id, kind);
    e.ts = DateTime::from_timestamp(at, 0).unwrap();
    e.target = target.into();
    e.route = Some(Route::Proxy);
    e
}

fn close(at: i64, id: u64, target: &str, up: u64, down: u64) -> Event {
    Event { up, down, ..event(at, id, Kind::Close, target) }
}

fn fail(at: i64, id: u64, target: &str, reason: &str) -> Event {
    Event { reason: Some(reason.into()), ..event(at, id, Kind::Fail, target) }
}

fn active(m: &Model) -> Vec<(&str, bool)> {
    m.lists("").active.iter().map(|c| (c.target.as_str(), c.open)).collect()
}

fn hosts(m: &Model) -> Vec<(&str, u64)> {
    m.lists("").hosts.iter().map(|h| (h.name.as_str(), h.bytes)).collect()
}

#[test]
fn connections_open_and_close() {
    let mut m = running();
    m.apply(&event(1, 1, Kind::Start, "a.com:443"));
    m.apply(&event(2, 2, Kind::Start, "b.com:443"));
    m.apply(&event(3, 1, Kind::Open, "a.com:443"));
    assert_eq!(active(&m), [("a.com:443", true), ("b.com:443", false)]);
    assert_eq!(m.lists("").active[0].since.timestamp(), 1);

    m.apply(&close(4, 1, "a.com:443", 10, 90));
    m.apply(&fail(5, 2, "b.com:443", "proxy refused"));
    assert!(active(&m).is_empty());
    assert_eq!(m.totals, Totals { up: 10, down: 90, started: 2, failed: 1, images: 0 });
    assert_eq!(hosts(&m), [("a.com", 100)]);
}

#[test]
fn clipboard_events_do_not_touch_connections_with_the_same_number() {
    let mut m = running();
    m.apply(&event(1, 1, Kind::Open, "a.com:443"));
    let mut image = event(2, 1, Kind::Clip, "");
    (image.route, image.down) = (None, 500);
    m.apply(&image);
    let mut refused = fail(3, 1, "clipboard", "image is larger than the limit");
    refused.route = None;
    m.apply(&refused);
    assert_eq!(active(&m), [("a.com:443", true)]);
    // An image is not network traffic.
    assert_eq!((m.totals.images, m.totals.down, m.totals.failed), (1, 0, 1));
    assert_eq!(m.lists("").failures[0].target, "clipboard");
}

#[test]
fn a_new_session_starts_from_zero() {
    let mut m = running();
    m.apply(&event(1, 1, Kind::Open, "old.com:443"));
    m.apply(&close(1, 2, "old.com:443", 1, 1));
    // `cage start` ended and was started again.
    m.set_session(None);
    assert!(active(&m).is_empty());
    assert_eq!(m.totals.down, 1, "the finished session can still be studied");
    m.log_restarted();
    m.set_session(session(2000));
    m.apply(&event(2001, 1, Kind::Start, "new.com:443"));
    assert_eq!(active(&m), [("new.com:443", false)]);
    assert_eq!(m.totals, Totals { started: 1, ..Totals::default() });

    // The same without a visible pause in between.
    m.set_session(session(3000));
    m.log_restarted();
    assert!(active(&m).is_empty() && m.totals == Totals::default());
}

#[test]
fn a_log_that_only_grew_too_large_changes_nothing() {
    let mut m = running();
    m.apply(&event(1, 1, Kind::Open, "a.com:443"));
    m.apply(&close(2, 2, "b.com:443", 1, 1));
    m.set_session(session(1000));
    m.log_restarted();
    assert_eq!(active(&m), [("a.com:443", true)]);
    assert_eq!(m.totals.down, 1);
}

#[test]
fn nothing_is_active_without_a_session() {
    let mut m = Model::default();
    m.apply(&event(1, 1, Kind::Start, "a.com:443"));
    m.apply(&event(2, 1, Kind::Open, "a.com:443"));
    assert!(active(&m).is_empty());
    assert_eq!(m.moment(DateTime::from_timestamp(100, 0).unwrap()).timestamp(), 2);
}

#[test]
fn repeated_failures_are_counted_in_one_row() {
    let mut m = running();
    m.apply(&fail(1, 1, "a.com:443", "no answer"));
    m.apply(&fail(2, 2, "b.com:443", "no answer"));
    m.apply(&fail(3, 3, "a.com:443", "no answer"));
    let rows: Vec<_> = m.lists("").failures.iter().map(|f| (f.target.as_str(), f.count)).collect();
    assert_eq!(rows, [("a.com:443", 2), ("b.com:443", 1)]);
}

#[test]
fn the_filter_ignores_case_and_covers_every_list() {
    let mut m = running();
    m.apply(&event(1, 1, Kind::Open, "api.github.com:443"));
    m.apply(&event(1, 2, Kind::Open, "pypi.org:443"));
    m.apply(&close(1, 3, "github.com:443", 1, 1));
    m.apply(&close(1, 4, "pypi.org:443", 1, 1));
    m.apply(&fail(1, 5, "github.com:22", "refused"));
    let l = m.lists("GitHub");
    assert_eq!((l.active.len(), l.hosts.len(), l.failures.len()), (1, 1, 1));
}

#[test]
fn chart_columns_are_aligned_and_end_now() {
    let mut m = running();
    m.apply(&event(100, 1, Kind::Start, "a.com:443"));
    m.apply(&close(103, 1, "a.com:443", 1, 9));
    m.apply(&fail(105, 2, "b.com:443", "refused"));
    m.apply(&close(9999, 3, "future.com:443", 1, 9));
    let slot = |bytes, started, failed| Slot { bytes, started, failed };
    let at = |s| DateTime::from_timestamp(s, 0).unwrap();
    assert_eq!(m.chart(at(105), 3, 2), [slot(0, 1, 0), slot(10, 0, 0), slot(0, 0, 1)]);
    assert_eq!(m.chart(at(106), 3, 2), [slot(10, 0, 0), slot(0, 0, 1), slot(0, 0, 0)]);
}

#[test]
fn memory_is_bounded_and_sums_stay_exact() {
    let mut m = running();
    for i in 0..20_000u64 {
        let name = format!("host-{i}.com:443");
        m.apply(&event(i as i64, i, Kind::Start, &name));
        m.apply(&Event { down: i, ..fail(i as i64, i + 1_000_000, &name, "refused") });
    }
    assert!(m.active.len() <= MAX_ACTIVE && m.hosts.len() <= MAX_HOSTS);
    assert!(m.failures.len() <= MAX_FAILURES && m.seconds.len() <= MAX_SECONDS);
    let l = m.lists("");
    assert_eq!(l.hosts.iter().map(|h| h.bytes).sum::<u64>(), m.totals.down);
    assert_eq!((l.hosts[0].name.as_str(), l.hosts.last().unwrap().name.as_str()), ("host-19999.com", "others"));
}
