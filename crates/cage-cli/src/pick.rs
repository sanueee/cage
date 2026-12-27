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
    let text = cfg.proxy.source.read()?.context("источник списка прокси не задан")?;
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
        ui::warn(format!("список прокси, строка {line} пропущена: {why}"));
    }
    if list.proxies.is_empty() {
        bail!("в списке нет ни одного прокси, добавь их: cage configure");
    }
    let session = Session { cfg, opts: options(cfg)?, key: cfg.reputation.api_key.read()?, state };
    let last = state.last_proxy.as_deref().and_then(|f| list.proxies.iter().find(|p| p.fingerprint() == f));

    if let (Some(proxy), false) = (last, check_all) {
        ui::title("Проверка прокси");
        match cage_check::check_one(proxy, &session.opts).await {
            Ok(latency) => match session.offer(proxy, latency, Some("выбрать другой")).await? {
                (Answer::Yes, ip) => return Ok(Some(Picked { proxy: proxy.clone(), ip })),
                (Answer::No, _) => return Ok(None),
                (Answer::Next, _) => {}
            },
            Err(e) => ui::warn(format!("{proxy}: {e}. Ищу замену в списке")),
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
        ui::title(format!("Проверка списка: {}", proxies.len()));
        let mut progress = Progress::new(proxies.len());
        let results = cage_check::check_pool(proxies, &self.opts, |r| progress.add(r)).await;
        progress.finish();
        print_table(proxies, &results);

        let live: Vec<_> =
            results.iter().filter_map(|r| Some((&proxies[r.index], *r.latency.as_ref().ok()?))).collect();
        if live.is_empty() {
            bail!("ни один прокси не отвечает");
        }
        for (i, (proxy, latency)) in live.iter().enumerate() {
            ui::title(format!("Кандидат {} из {}", i + 1, live.len()));
            let next = (i + 1 < live.len()).then_some("следующий");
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
        row("Прокси", proxy);
        row("Задержка", ui::paint(latency_style(latency), ui::duration(latency)));
        let ip = match cage_check::external_ip(proxy, &self.opts).await {
            Ok(ip) => {
                row("Внешний IP", ui::paint(ui::BOLD, ip));
                Some(ip)
            }
            Err(e) => {
                ui::warn(format!("внешний IP не определён: {e}"));
                None
            }
        };
        if let Some(ip) = ip {
            let same_proxy = self.state.last_proxy.as_deref() == Some(proxy.fingerprint().as_str());
            if let Some(old) = self.state.last_ip.filter(|old| *old != ip) {
                let why = if same_proxy {
                    "этот же прокси теперь выходит с другого адреса"
                } else {
                    "другой прокси"
                };
                ui::warn(format!("IP сменился: в прошлый раз был {old} ({why})"));
            }
            self.show_reputation(proxy, ip).await;
        }
        Ok((keys::ask("Запустить?", "запустить", next, "выход")?, ip))
    }

    /// Reputation is advice: when the service fails, the session can still start.
    async fn show_reputation(&self, proxy: &ProxyEndpoint, ip: IpAddr) {
        let provider = self.cfg.reputation.provider;
        if provider == Provider::None {
            return;
        }
        match cage_check::reputation(proxy, provider, self.key.as_ref(), ip, self.opts.timeout).await {
            Ok(Some(report)) => print_report(&report),
            Ok(None) => {}
            Err(e) => ui::warn(format!("репутация IP не получена: {e}")),
        }
    }
}

fn row(name: &str, value: impl std::fmt::Display) {
    anstream::println!("  {} {value}", ui::paint(ui::DIM, format!("{name:<11}")));
}

fn latency_style(d: Duration) -> anstyle::Style {
    match d.as_millis() {
        0..600 => ui::GOOD,
        600..2000 => ui::CAUTION,
        _ => ui::BAD,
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
                anstream::println!("  {:>3}  {}  {why}", i + 1, ui::paint(ui::BAD, format!("{:>8}", "нет")));
            }
        }
    }
    if results.len() > TABLE_ROWS {
        ui::note(format!("и ещё {}", results.len() - TABLE_ROWS));
    }
    ui::note(format!("отвечают: {live} из {}", results.len()));
}

fn print_report(r: &IpReport) {
    let network = match (r.asn, &r.org) {
        (Some(asn), Some(org)) => format!("AS{asn} {org}"),
        (Some(asn), None) => format!("AS{asn}"),
        (None, Some(org)) => org.clone(),
        (None, None) => "неизвестно".into(),
    };
    row("Сеть", network);
    let place: Vec<_> = [&r.country, &r.city].into_iter().flatten().map(String::as_str).collect();
    row("Место", if place.is_empty() { "неизвестно".into() } else { place.join(", ") });
    if !r.has_signals() {
        return row("Грейд", "нет данных: без API-ключа сервис не сообщает о рисках");
    }
    let risks = risks(r);
    let score = r.risk.map(|n| format!(" (оценка риска {n} из 100)")).unwrap_or_default();
    row("Риски", format!("{}{score}", if risks.is_empty() { "не найдены".into() } else { risks.join(", ") }));
    let style = match r.grade {
        Grade::A | Grade::B => ui::GOOD,
        Grade::C => ui::CAUTION,
        Grade::D | Grade::F => ui::BAD,
    };
    row("Грейд", ui::paint(style.bold(), format!("{:?}", r.grade)));
}

fn risks(r: &IpReport) -> Vec<&'static str> {
    [
        (r.datacenter, "датацентр"),
        (r.vpn, "VPN"),
        (r.proxy, "публичный прокси"),
        (r.tor, "Tor"),
        (r.abuser, "жалобы на злоупотребления"),
    ]
    .into_iter()
    .filter_map(|(flag, name)| (flag == Some(true)).then_some(name))
    .collect()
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
            print!("\r  проверено {} из {}, отвечают {}", self.done, self.total, self.live);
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

    #[test]
    fn only_confirmed_risks_are_listed() {
        let r = IpReport {
            ip: "1.1.1.1".parse().unwrap(),
            asn: None,
            org: None,
            country: None,
            city: None,
            datacenter: Some(true),
            vpn: Some(false),
            proxy: None,
            tor: Some(true),
            abuser: None,
            risk: None,
            grade: Grade::F,
        };
        assert_eq!(risks(&r), ["датацентр", "Tor"]);
    }
}
