//! What the dashboard knows: log events in, rows and numbers out. No I/O, no
//! clock and no terminal here, and memory does not grow with the log.

use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashMap, VecDeque},
};

use cage_core::{Route, state::Session};
use cage_net::{Event, Kind};
use chrono::{DateTime, Utc};

use super::text;

/// Far above what the bridge serves at once; only a damaged log gets here.
const MAX_ACTIVE: usize = 4096;
const MAX_HOSTS: usize = 2048;
const MAX_FAILURES: usize = 200;
/// Seconds with at least one event that are kept for the chart.
const MAX_SECONDS: usize = 1200;

#[derive(Default)]
pub struct Model {
    session: Option<Session>,
    /// The session the numbers below belong to.
    counted: Option<Session>,
    active: BTreeMap<u64, Conn>,
    pub totals: Totals,
    hosts: HashMap<String, Host>,
    /// Hosts that no longer fit, so that shares still add up.
    rest: Host,
    failures: VecDeque<Failure>,
    seconds: BTreeMap<i64, Slot>,
    last_event: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Totals {
    pub up: u64,
    pub down: u64,
    pub started: u64,
    pub failed: u64,
    pub images: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conn {
    pub target: String,
    pub route: Option<Route>,
    pub since: DateTime<Utc>,
    /// `false` while the bridge is still connecting.
    pub open: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Host {
    pub name: String,
    pub route: Option<Route>,
    pub bytes: u64,
}

/// Repeated failures of the same kind are one row with a counter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub last: DateTime<Utc>,
    pub target: String,
    pub route: Option<Route>,
    pub reason: String,
    pub count: u64,
}

/// One column of the chart.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Slot {
    /// Volume of the connections that ended here: the log does not tell when
    /// exactly the bytes were transferred.
    pub bytes: u64,
    pub started: u64,
    pub failed: u64,
}

impl Model {
    /// Call before the first event and whenever the session file changed.
    pub fn set_session(&mut self, session: Option<Session>) {
        if session.is_some() && session != self.counted {
            *self = Self { counted: session.clone(), ..Self::default() };
        }
        if session.is_none() {
            // Nobody will report the end of these connections any more.
            self.active.clear();
        }
        self.session = session;
    }

    pub fn session(&self) -> Option<&Session> {
        self.session.as_ref()
    }

    /// The log was replaced. Within a running session it had only grown too
    /// large, and the numbers go on; otherwise a new session is starting and
    /// connection ids start again.
    pub fn log_restarted(&mut self) {
        if self.session.is_none() {
            *self = Self::default();
        }
    }

    pub fn apply(&mut self, e: &Event) {
        self.last_event = self.last_event.max(Some(e.ts));
        let slot = self.seconds.entry(e.ts.timestamp()).or_default();
        match e.kind {
            Kind::Start => {
                slot.started += 1;
                self.totals.started += 1;
                self.open(e, false);
            }
            Kind::Open => self.open(e, true),
            Kind::Close => {
                self.closed(e);
            }
            Kind::Fail => {
                slot.failed += 1;
                self.totals.failed += 1;
                self.closed(e);
                self.failed(e);
            }
            Kind::Clip => self.totals.images += 1,
        }
        if self.seconds.len() > MAX_SECONDS {
            self.seconds.pop_first();
        }
    }

    fn open(&mut self, e: &Event, open: bool) {
        if self.session.is_none() {
            return;
        }
        let since = self.active.get(&e.id).map_or(e.ts, |c| c.since);
        self.active.insert(e.id, Conn { target: text::target(e), route: e.route, since, open });
        if self.active.len() > MAX_ACTIVE {
            self.active.pop_first();
        }
    }

    fn closed(&mut self, e: &Event) {
        let target = text::target(e);
        // The clipboard bridge numbers its events independently.
        if self.active.get(&e.id).is_some_and(|c| c.target == target) {
            self.active.remove(&e.id);
        }
        let bytes = e.up + e.down;
        if bytes == 0 {
            return;
        }
        self.totals.up += e.up;
        self.totals.down += e.down;
        self.seconds.entry(e.ts.timestamp()).or_default().bytes += bytes;

        let name = without_port(&target);
        if let Some(host) = self.hosts.get_mut(name) {
            host.bytes += bytes;
            host.route = e.route;
            return;
        }
        if self.hosts.len() >= MAX_HOSTS {
            self.fold_small_hosts();
        }
        self.hosts.insert(name.to_owned(), Host { name: name.to_owned(), route: e.route, bytes });
    }

    /// Dropping half at once keeps the average cost of a new host constant.
    fn fold_small_hosts(&mut self) {
        let mut all: Vec<Host> = self.hosts.drain().map(|(_, h)| h).collect();
        all.sort_unstable_by_key(|h| Reverse(h.bytes));
        self.rest.name = "прочие".into();
        self.rest.bytes += all.split_off(MAX_HOSTS / 2).iter().map(|h| h.bytes).sum::<u64>();
        self.hosts = all.into_iter().map(|h| (h.name.clone(), h)).collect();
    }

    fn failed(&mut self, e: &Event) {
        let (target, reason) = (text::target(e), text::reason(e));
        let known = self.failures.iter().position(|f| f.target == target && f.reason == reason);
        let count = known.and_then(|i| self.failures.remove(i)).map_or(0, |f| f.count) + 1;
        self.failures.push_front(Failure { last: e.ts, target, route: e.route, reason, count });
        self.failures.truncate(MAX_FAILURES);
    }
}

/// The lists of the dashboard, filtered and in display order.
pub struct Lists<'a> {
    /// Oldest first, so that rows do not jump when a connection appears.
    pub active: Vec<&'a Conn>,
    /// Largest first.
    pub hosts: Vec<&'a Host>,
    /// Most recent first.
    pub failures: Vec<&'a Failure>,
}

impl Lists<'_> {
    pub fn failure_count(&self) -> u64 {
        self.failures.iter().map(|f| f.count).sum()
    }
}

impl Model {
    /// `filter` is a part of a name in any case; empty shows everything.
    pub fn lists(&self, filter: &str) -> Lists<'_> {
        let filter = filter.to_lowercase();
        let fits = |name: &str| filter.is_empty() || name.to_lowercase().contains(&filter);
        let mut hosts: Vec<&Host> = self.hosts.values().filter(|h| fits(&h.name)).collect();
        hosts.sort_unstable_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
        if self.rest.bytes > 0 && filter.is_empty() {
            hosts.push(&self.rest);
        }
        Lists {
            active: self.active.values().filter(|c| fits(&c.target)).collect(),
            hosts,
            failures: self.failures.iter().filter(|f| fits(&f.target)).collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.last_event.is_none()
    }

    pub fn active_count(&self) -> usize {
        self.active.len()
    }

    /// The moment the dashboard describes: now, or the last event when no
    /// session is running and nothing new can happen.
    pub fn moment(&self, clock: DateTime<Utc>) -> DateTime<Utc> {
        match self.session {
            Some(_) => clock,
            None => self.last_event.unwrap_or(clock),
        }
    }

    /// `columns` slots of `step` seconds each, the last one contains `end`.
    /// Slots start at multiples of `step`, so a finished column never changes
    /// while the chart moves.
    pub fn chart(&self, end: DateTime<Utc>, columns: usize, step: i64) -> Vec<Slot> {
        let last = end.timestamp().div_euclid(step);
        let first = last + 1 - columns as i64;
        let mut slots = vec![Slot::default(); columns];
        for (second, s) in self.seconds.range(first * step..(last + 1) * step) {
            let slot = &mut slots[(second.div_euclid(step) - first) as usize];
            slot.bytes += s.bytes;
            slot.started += s.started;
            slot.failed += s.failed;
        }
        slots
    }
}

fn without_port(target: &str) -> &str {
    target.rsplit_once(':').map_or(target, |(host, _)| host)
}

#[cfg(test)]
#[path = "model_tests.rs"]
mod tests;
