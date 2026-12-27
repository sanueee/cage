//! Choosing the upstream proxy before a session starts.

use std::{io::Write, net::IpAddr, time::Duration};

use anyhow::{Context, bail};
use cage_check::{CheckOptions, Grade, IpReport, Liveness};
use cage_core::{
    Config, ProxyEndpoint, Secret,
    config::Provider,
    proxy::{self, ProxyList},
    state::ProfileState,
};

use crate::{
    keys::{self, Answer},
    ui,
};

const PARALLEL_CHECKS: usize = 32;
/// A proxy slower than this is useless even if `connect_timeout_secs` allows more.
const CHECK_LIMIT: Duration = Duration::from_secs(12);
const TABLE_ROWS: usize = 15;

/// The proxy the user agreed to and the address the world sees behind it.
#[derive(Debug, Clone)]
pub struct Picked {
    pub proxy: ProxyEndpoint,
    pub ip: Option<IpAddr>,
}

pub fn load_list(cfg: &Config) -> anyhow::Result<ProxyList> {
    let text = cfg.proxy.source.read()?.context("no source of the proxy list is set")?;
    Ok(proxy::parse_list(text.expose()))
}

pub fn options(cfg: &Config) -> anyhow::Result<CheckOptions> {
    Ok(CheckOptions {
        liveness_url: cfg.network.liveness_url.parse().context("network.liveness_url")?,
        ip_check_url: cfg.network.ip_check_url.parse().context("network.ip_check_url")?,
        timeout: CHECK_LIMIT.min(Duration::from_secs(cfg.network.connect_timeout_secs)),
        concurrency: PARALLEL_CHECKS,
    })
}

/// `None` when the user decided not to start.
pub async fn pick(cfg: &Config, state: &ProfileState, check_all: bool) -> anyhow::Result<Option<Picked>> {
    let list = load_list(cfg)?;
    for (line, why) in &list.errors {
        ui::warn(format!("proxy list, line {line} skipped: {why}"));
    }
    if list.proxies.is_empty() {
        bail!("the list has no proxies, add some: cage configure");
    }
    let session = Session { cfg, opts: options(cfg)?, key: cfg.reputation.api_key.read()?, state };
    let last = state.last_proxy.as_deref().and_then(|f| list.proxies.iter().find(|p| p.fingerprint() == f));

    if let (Some(proxy), false) = (last, check_all) {
        ui::title("Proxy check");
        match cage_check::check_one(proxy, &session.opts).await {
            Ok(latency) => match session.offer(proxy, latency, Some("pick another")).await? {
                (Answer::Yes, ip) => return Ok(Some(Picked { proxy: proxy.clone(), ip })),
                (Answer::No, _) => return Ok(None),
                (Answer::Next, _) => {}
            },
            Err(e) => ui::warn(format!("{proxy}: {e}. Looking for a replacement in the list")),
        }
    }
    session.browse(&list.proxies).await
}

struct Session<'a> {
    cfg: &'a Config,
    opts: CheckOptions,
    key: Option<Secret>,
    state: &'a ProfileState,
}

impl Session<'_> {
    /// Checks the whole list and offers live proxies from the fastest down.
    async fn browse(&self, proxies: &[ProxyEndpoint]) -> anyhow::Result<Option<Picked>> {
        ui::title(format!("Checking the proxy list: {}", proxies.len()));
        let mut progress = Progress::new(proxies.len());
        let results = cage_check::check_pool(proxies, &self.opts, |r| progress.add(r)).await;
        progress.finish();
        print_table(proxies, &results);

        let live: Vec<_> =
            results.iter().filter_map(|r| Some((&proxies[r.index], *r.latency.as_ref().ok()?))).collect();
        if live.is_empty() {
            bail!("no proxy responds");
        }
        for (i, (proxy, latency)) in live.iter().enumerate() {
            ui::title(format!("Candidate {} of {}", i + 1, live.len()));
            let next = (i + 1 < live.len()).then_some("next");
            match self.offer(proxy, *latency, next).await? {
                (Answer::Yes, ip) => return Ok(Some(Picked { proxy: (*proxy).clone(), ip })),
                (Answer::No, _) => return Ok(None),
                (Answer::Next, _) => {}
            }
        }
        Ok(None)
    }

    /// Shows what is known about one proxy and asks for a decision.
    async fn offer(
        &self,
        proxy: &ProxyEndpoint,
        latency: Duration,
        next: Option<&str>,
    ) -> anyhow::Result<(Answer, Option<IpAddr>)> {
        row("Proxy", proxy);
        row("Latency", ui::paint(latency_style(latency), ui::duration(latency)));
        let ip = match cage_check::external_ip(proxy, &self.opts).await {
            Ok(ip) => {
                row("External IP", ui::paint(ui::BOLD, ip));
                Some(ip)
            }
            Err(e) => {
                ui::warn(format!("external IP not determined: {e}"));
                None
            }
        };
        if let Some(ip) = ip {
            let same_proxy = self.state.last_proxy.as_deref() == Some(proxy.fingerprint().as_str());
            if let Some(old) = self.state.last_ip.filter(|old| *old != ip) {
                let why = if same_proxy { "the same proxy now has a different address" } else { "a different proxy" };
                ui::warn(format!("the IP changed: last time it was {old} ({why})"));
            }
            self.show_reputation(proxy, ip).await;
        }
        Ok((keys::ask("Start?", "start", next, "quit")?, ip))
    }

    /// Reputation is advice: when the service fails, the session can still start.
    async fn show_reputation(&self, proxy: &ProxyEndpoint, ip: IpAddr) {
        let provider = self.cfg.reputation.provider;
        if provider == Provider::None {
            return;
        }
        match cage_check::reputation(proxy, provider, self.key.as_ref(), ip, self.opts.timeout).await {
            Ok(Some(report)) => {
                for (name, value) in report_rows(&report, self.key.is_some()) {
                    row(name, value);
                }
            }
            Ok(None) => {}
            Err(e) => ui::warn(format!("failed to get the IP reputation: {e}")),
        }
    }
}

fn row(name: &str, value: impl std::fmt::Display) {
    anstream::println!("  {} {value}", ui::paint(ui::DIM, format!("{name:<11}")));
}

fn latency_style(d: Duration) -> anstyle::Style {
    match d.as_millis() {
        0..600 => ui::good(),
        600..2000 => ui::caution(),
        _ => ui::bad(),
    }
}

fn print_table(proxies: &[ProxyEndpoint], results: &[Liveness]) {
    let live = results.iter().filter(|r| r.latency.is_ok()).count();
    for (i, r) in results.iter().take(TABLE_ROWS).enumerate() {
        let proxy = &proxies[r.index];
        match &r.latency {
            Ok(d) => {
                let shown = ui::paint(latency_style(*d), format!("{:>8}", ui::duration(*d)));
                anstream::println!("  {:>3}  {shown}  {proxy}", i + 1);
            }
            Err(e) => {
                let why = ui::paint(ui::DIM, format!("{proxy}: {e}"));
                anstream::println!("  {:>3}  {}  {why}", i + 1, ui::paint(ui::bad(), format!("{:>8}", "none")));
            }
        }
    }
    if results.len() > TABLE_ROWS {
        ui::note(format!("and {} more", results.len() - TABLE_ROWS));
    }
    ui::note(format!("responding: {live} of {}", results.len()));
}

/// Rows the provider has no data for are left out.
fn report_rows(r: &IpReport, with_key: bool) -> Vec<(&'static str, String)> {
    let place = [r.country.clone(), r.city.clone()].into_iter().flatten().collect::<Vec<_>>().join(", ");
    let network = [r.asn.map(|n| format!("AS{n}")), r.org.clone()].into_iter().flatten().collect::<Vec<_>>().join(" ");
    let mut rows = vec![("Location", Some(place)), ("Network", Some(network)), ("Type", r.usage.clone())];
    if r.has_signals() {
        let style = match r.grade {
            Grade::APlus | Grade::A | Grade::B => ui::good(),
            Grade::C => ui::caution(),
            Grade::D | Grade::F => ui::bad(),
        };
        rows.extend([
            ("Risks", risks(r)),
            ("Cleanliness", r.purity.map(|n| format!("{n} of 100"))),
            ("Grade", Some(ui::paint(style.bold(), r.grade))),
        ]);
    } else if with_key {
        rows.push(("Grade", Some("no data: the service did not rate this address".into())));
    } else {
        rows.push(("Grade", Some("no data: without an API key the service does not report risks".into())));
    }
    rows.into_iter().filter_map(|(name, value)| Some((name, value.filter(|v| !v.is_empty())?))).collect()
}

/// `None` when the provider said nothing about risks: nobody looked for them,
/// so "none found" would be misleading.
fn risks(r: &IpReport) -> Option<String> {
    let flags = [
        // Not repeated where the type or the findings say it more precisely.
        (r.datacenter.filter(|_| r.usage.is_none()), "datacenter"),
        (r.vpn, "VPN"),
        (r.proxy, "public proxy"),
        (r.tor, "Tor"),
        (r.abuser.filter(|_| r.findings.is_empty()), "abuse reports"),
    ];
    if r.risk.is_none() && r.findings.is_empty() && flags.iter().all(|(flag, _)| flag.is_none()) {
        return None;
    }
    let confirmed = flags.into_iter().filter_map(|(flag, name)| (flag == Some(true)).then_some(name));
    let all: Vec<_> = confirmed.chain(r.findings.iter().map(String::as_str)).collect();
    let found = if all.is_empty() { "none found".into() } else { all.join(", ") };
    Some(match (r.risk, r.abuser) {
        (Some(n), _) => format!("{found} (risk score {n} of 100)"),
        // Free plans leave out the reports, and silence is not a clean record.
        (None, None) if all.is_empty() => format!("{found}, but the service said nothing about abuse reports"),
        _ => found,
    })
}

/// A single line that is rewritten while results come in.
struct Progress {
    total: usize,
    done: usize,
    live: usize,
    visible: bool,
}

impl Progress {
    fn new(total: usize) -> Self {
        use std::io::IsTerminal;
        Self { total, done: 0, live: 0, visible: std::io::stdout().is_terminal() }
    }

    fn add(&mut self, r: &Liveness) {
        self.done += 1;
        self.live += usize::from(r.latency.is_ok());
        if self.visible {
            print!("\r  checked {} of {}, responding {}", self.done, self.total, self.live);
            let _ = std::io::stdout().flush();
        }
    }

    fn finish(&self) {
        if self.visible {
            print!("\r\x1b[2K");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report() -> IpReport {
        IpReport {
            ip: "1.1.1.1".parse().unwrap(),
            asn: None,
            org: None,
            country: None,
            city: None,
            usage: None,
            datacenter: None,
            vpn: None,
            proxy: None,
            tor: None,
            abuser: None,
            findings: Vec::new(),
            risk: None,
            purity: None,
            grade: Grade::B,
        }
    }

    /// The rows as they look without colours.
    fn shown(r: &IpReport, with_key: bool) -> Vec<String> {
        let rows = report_rows(r, with_key).into_iter();
        rows.map(|(name, value)| anstream::adapter::strip_str(&format!("{name}: {value}")).to_string()).collect()
    }

    #[test]
    fn full_report() {
        let r = IpReport {
            asn: Some(15169),
            org: Some("Google LLC".into()),
            country: Some("United States".into()),
            city: Some("Mountain View".into()),
            usage: Some("Datacenter IP".into()),
            datacenter: Some(true),
            vpn: Some(false),
            abuser: Some(true),
            findings: vec!["threat intelligence".into(), "187 abuse reports".into()],
            purity: Some(71),
            ..report()
        };
        assert_eq!(
            shown(&r, true),
            [
                "Location: United States, Mountain View",
                "Network: AS15169 Google LLC",
                "Type: Datacenter IP",
                "Risks: threat intelligence, 187 abuse reports",
                "Cleanliness: 71 of 100",
                "Grade: B",
            ]
        );
    }

    #[test]
    fn missing_data_is_neither_shown_nor_called_clean() {
        let place = IpReport { country: Some("FR".into()), ..report() };
        assert_eq!(
            shown(&place, false),
            ["Location: FR", "Grade: no data: without an API key the service does not report risks"]
        );
        assert_eq!(shown(&report(), true), ["Grade: no data: the service did not rate this address"]);

        let scored = IpReport {
            usage: Some("Residential IP".into()),
            datacenter: Some(false),
            purity: Some(97),
            grade: Grade::APlus,
            ..report()
        };
        assert_eq!(shown(&scored, true), ["Type: Residential IP", "Cleanliness: 97 of 100", "Grade: A+"]);
        let free_plan = IpReport { tor: Some(false), ..scored };
        assert_eq!(risks(&free_plan).as_deref(), Some("none found, but the service said nothing about abuse reports"));
        assert_eq!(risks(&IpReport { abuser: Some(false), ..free_plan }).as_deref(), Some("none found"));
    }

    #[test]
    fn only_confirmed_risks_are_listed() {
        let r = IpReport { datacenter: Some(true), vpn: Some(false), tor: Some(true), ..report() };
        assert_eq!(risks(&r).as_deref(), Some("datacenter, Tor"));
        let r = IpReport { abuser: Some(true), risk: Some(80), ..report() };
        assert_eq!(risks(&r).as_deref(), Some("abuse reports (risk score 80 of 100)"));
    }
}
