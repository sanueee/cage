use std::{fs, io::Write};

use super::*;

struct Log {
    dir: tempfile::TempDir,
}

impl Log {
    fn new() -> Self {
        Self { dir: tempfile::tempdir().unwrap() }
    }

    fn path(&self) -> PathBuf {
        self.dir.path().join("bridge.jsonl")
    }

    fn append(&self, text: &str) {
        let mut f = fs::OpenOptions::new().append(true).create(true).open(self.path()).unwrap();
        f.write_all(text.as_bytes()).unwrap();
    }

    /// What the bridge does when a session starts or the log gets too large.
    fn rotate(&self) {
        fs::rename(self.path(), old_log(&self.path())).unwrap();
        self.append("");
    }

    fn last(&self, n: usize) -> (Vec<String>, Follower) {
        last(&self.path(), n, text).unwrap()
    }
}

fn text(line: &[u8]) -> Option<String> {
    Some(String::from_utf8(line.to_vec()).unwrap()).filter(|l| !l.is_empty())
}

const RESTART: &str = "<restart>";

fn poll(f: &mut Follower) -> Vec<String> {
    let mut out = Vec::new();
    f.poll(|item| {
        out.push(match item {
            Item::Line(l) => text(l).unwrap(),
            Item::Restarted => RESTART.into(),
        })
    })
    .unwrap();
    out
}

#[test]
fn the_tail_is_the_same_wherever_chunks_are_cut() {
    // Two-byte characters and lines of every length around the chunk size.
    let line = |i: usize| format!("{i}:{}", "ж".repeat(i * 37 % 1500));
    for shift in 0..3 {
        let log = Log::new();
        let lines: Vec<String> = (0..300).map(line).chain(["я".repeat(CHUNK), "x".repeat(shift + 1)]).collect();
        log.append(&(lines.join("\n") + "\n"));
        for n in [0, 1, 2, 3, 150, 301, 302, 1000] {
            let (got, mut follower) = log.last(n);
            assert_eq!(got, lines[lines.len().saturating_sub(n)..], "n = {n}");
            assert!(poll(&mut follower).is_empty());
        }
    }
}

#[test]
fn the_filter_applies_before_counting() {
    let log = Log::new();
    let all: String = (0..50_000).map(|i| format!("{i}\n")).collect();
    log.append(&all);
    let round = |l: &[u8]| text(l).filter(|t| t.ends_with("0000"));
    assert_eq!(last(&log.path(), 2, round).unwrap().0, ["30000", "40000"]);
}

#[test]
fn a_line_is_delivered_once_and_only_when_complete() {
    let log = Log::new();
    log.append("one\ntw");
    let (got, mut follower) = log.last(10);
    assert_eq!(got, ["one"]);
    assert!(poll(&mut follower).is_empty());
    log.append("o");
    assert!(poll(&mut follower).is_empty());
    log.append("\nthree\nfo");
    assert_eq!(poll(&mut follower), ["two", "three"]);
    log.append("ur\n");
    assert_eq!(poll(&mut follower), ["four"]);
}

#[test]
fn follows_a_log_that_does_not_exist_yet() {
    let log = Log::new();
    let (got, mut follower) = log.last(10);
    assert!(got.is_empty() && poll(&mut follower).is_empty());
    log.append("one\n");
    assert_eq!(poll(&mut follower), ["one"]);
}

#[test]
fn rotation_loses_nothing() {
    let log = Log::new();
    log.append("one\n");
    let (_, mut follower) = log.last(10);
    log.append("two\nthree\n");
    log.rotate();
    log.append("four, longer than everything before it\n");
    assert_eq!(poll(&mut follower), ["two", "three", RESTART, "four, longer than everything before it"]);
    log.append("five\n");
    assert_eq!(poll(&mut follower), ["five"]);
}

#[test]
fn between_the_steps_of_a_rotation_the_log_is_missing() {
    let log = Log::new();
    log.append("one\n");
    let mut follower = Follower::from_start(&log.path());
    assert_eq!(poll(&mut follower), ["one"]);
    log.append("two\n");
    fs::rename(log.path(), old_log(&log.path())).unwrap();
    assert!(poll(&mut follower).is_empty());
    log.append("three\n");
    assert_eq!(poll(&mut follower), ["two", RESTART, "three"]);
}

#[test]
fn truncation_in_place_is_a_restart() {
    let log = Log::new();
    log.append("one\ntwo\n");
    let (_, mut follower) = log.last(10);
    fs::write(log.path(), "").unwrap();
    assert_eq!(poll(&mut follower), [RESTART]);
    assert!(poll(&mut follower).is_empty());
    log.append("three\n");
    assert_eq!(poll(&mut follower), ["three"]);
    // Already longer than before by the time of the next look.
    fs::write(log.path(), "four\nfive\nsix\n").unwrap();
    assert_eq!(poll(&mut follower), [RESTART, "four", "five", "six"]);
}
