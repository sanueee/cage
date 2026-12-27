//! How a profile looks in words: menu lines, the overview and the list of
//! changes. All of it is derived from one description of every section.

use cage_core::{
    Config, ProfileName, Route, SecretRef,
    config::{AgentMode, Isolation, MountMode, Provider},
};
use cage_docker::HostIds;

use super::{paths::tidy_host, text::plural};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Folders,
    Tools,
    Proxy,
    Routing,
    Reputation,
    Limits,
    Container,
    Network,
    Clipboard,
    Security,
    Agents,
    Git,
    Image,
}

const RULES: [&str; 2] = ["rule", "rules"];

enum Value {
    One(String),
    Many(Vec<String>),
    /// Text that is too long or too private to print: `shown` stands for it.
    Opaque {
        shown: String,
        raw: String,
    },
}

struct Field {
    /// Empty when the section has a single obvious value.
    name: &'static str,
    value: Value,
}

fn one(name: &'static str, value: impl ToString) -> Field {
    Field { name, value: Value::One(value.to_string()) }
}

fn many(name: &'static str, items: impl IntoIterator<Item = String>) -> Field {
    Field { name, value: Value::Many(items.into_iter().collect()) }
}

fn opaque(name: &'static str, shown: String, raw: String) -> Field {
    Field { name, value: Value::Opaque { shown, raw } }
}

pub fn yes_no(v: bool) -> &'static str {
    if v { "yes" } else { "no" }
}

pub fn route_name(r: Route) -> &'static str {
    match r {
        Route::Proxy => "proxy",
        Route::Direct => "direct",
    }
}

pub fn provider_name(p: Provider) -> &'static str {
    match p {
        Provider::None => "do not check",
        Provider::IpapiIs => "ipapi.is",
        Provider::ProxycheckIo => "proxycheck.io",
        Provider::IpQualityScore => "ipqualityscore",
        Provider::CleanIp => "cleanip.io",
    }
}

/// A reference is safe to show: it names the place, not the secret.
pub fn source_name(s: &SecretRef) -> String {
    match s {
        SecretRef::None => "none".into(),
        SecretRef::Keychain(n) => format!("system password store, entry {n}"),
        SecretRef::Env(v) => format!("variable {v}"),
        SecretRef::File(p) => format!("file {}", tidy_host(&p.display().to_string())),
    }
}

fn mode_name(m: MountMode) -> &'static str {
    match m {
        MountMode::Ro => "read-only",
        MountMode::Rw => "read and write",
    }
}

fn or<'a>(s: &'a str, empty: &'a str) -> &'a str {
    if s.is_empty() { empty } else { s }
}

impl Section {
    pub const ALL: [Self; 13] = [
        Self::Folders,
        Self::Tools,
        Self::Proxy,
        Self::Routing,
        Self::Reputation,
        Self::Limits,
        Self::Container,
        Self::Network,
        Self::Clipboard,
        Self::Security,
        Self::Agents,
        Self::Git,
        Self::Image,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Folders => "Folders",
            Self::Tools => "Tools",
            Self::Proxy => "Proxy",
            Self::Routing => "Routes",
            Self::Reputation => "IP check",
            Self::Limits => "Limits",
            Self::Container => "Container",
            Self::Network => "Network",
            Self::Clipboard => "Clipboard",
            Self::Security => "Security",
            Self::Agents => "Agents",
            Self::Git => "Git",
            Self::Image => "Image",
        }
    }
}

fn fields(section: Section, c: &Config) -> Vec<Field> {
    let e = &c.environment;
    match section {
        Section::Folders => {
            vec![many("", c.mounts.iter().map(|m| format!("{} -> {} ({})", m.host, m.container, mode_name(m.mode))))]
        }
        Section::Tools => vec![
            many("modules", e.modules.iter().map(ToString::to_string)),
            many("apt", e.apt.clone()),
            many("pip", e.pip.clone()),
            many("npm", e.npm.clone()),
        ],
        Section::Proxy => vec![one("", source_name(&c.proxy.source))],
        Section::Routing => vec![
            one("default", route_name(c.routing.default)),
            many("proxy", c.routing.proxy.clone()),
            many("direct", c.routing.direct.clone()),
        ],
        Section::Reputation => {
            let provider = provider_name(c.reputation.provider);
            vec![match c.reputation.provider {
                Provider::None => one("", provider),
                _ => one("", format!("{provider}, key: {}", source_name(&c.reputation.api_key))),
            }]
        }
        Section::Limits => {
            vec![one("memory", &c.resources.memory), one("CPU", c.resources.cpus), one("/tmp", &c.resources.tmp_size)]
        }
        Section::Container => vec![
            one("user", &c.container.user),
            one("host name", &c.container.hostname),
            one("shell", &c.container.shell),
            one("starting folder", c.container.effective_workdir()),
        ],
        Section::Network => vec![
            one("isolation", isolation_name(c.network.isolation)),
            one("timeout", format!("{} s", c.network.connect_timeout_secs)),
            one("IP check address", &c.network.ip_check_url),
            one("proxy check address", &c.network.liveness_url),
        ],
        Section::Clipboard => {
            vec![one("images", yes_no(c.clipboard.enabled)), one("size", format!("up to {} MB", c.clipboard.max_mb))]
        }
        Section::Security => vec![
            one("read-only root", yes_no(c.security.read_only)),
            one("privilege escalation blocked", yes_no(c.security.no_new_privileges)),
            one("running from /tmp blocked", yes_no(c.security.tmp_noexec)),
            many("dropped capabilities", c.security.cap_drop.clone()),
            many("extra capabilities", c.security.cap_add.clone()),
        ],
        Section::Agents => vec![many("", c.agents.iter().map(agent_line))],
        Section::Git => vec![
            one("token per repository", yes_no(c.git.per_repo_tokens)),
            one("name", or(&c.git.user_name, "not set")),
            one("email", or(&c.git.user_email, "not set")),
        ],
        Section::Image => vec![
            opaque("variables", join(e.env.keys()), format!("{:?}", e.env)),
            opaque("Dockerfile", dockerfile_size(&e.dockerfile), e.dockerfile.clone()),
        ],
    }
}

/// `claude (wrap, alias ai)`.
pub fn agent_line(a: &cage_core::config::Agent) -> String {
    let mode = match a.mode {
        AgentMode::Wrap => "wrap",
        AgentMode::Block => "block",
    };
    match &a.alias {
        Some(alias) => format!("{} ({mode}, alias {alias})", a.command),
        None => format!("{} ({mode})", a.command),
    }
}

pub fn isolation_name(i: Isolation) -> &'static str {
    match i {
        Isolation::Strict => "strict",
        Isolation::Soft => "soft",
    }
}

fn dockerfile_size(text: &str) -> String {
    match text.lines().count() {
        0 => "none".into(),
        n => plural(n, ["line", "lines"]),
    }
}

fn join(items: impl IntoIterator<Item = impl ToString>) -> String {
    let all: Vec<_> = items.into_iter().map(|i| i.to_string()).collect();
    if all.is_empty() { "none".into() } else { all.join(", ") }
}

fn difference(old: &Value, new: &Value) -> Option<String> {
    match (old, new) {
        (Value::Many(a), Value::Many(b)) => {
            let only_in =
                |x: &[String], y: &[String]| -> Vec<String> { x.iter().filter(|i| !y.contains(i)).cloned().collect() };
            let (added, removed) = (only_in(b, a), only_in(a, b));
            // Edited in place: `old -> new` says more than "added, removed".
            let edited: Vec<_> = a.iter().zip(b).filter(|(x, y)| x != y).collect();
            if a.len() == b.len() && edited.len() == added.len() && added.len() == removed.len() && !edited.is_empty() {
                return Some(edited.iter().map(|(x, y)| format!("{x} -> {y}")).collect::<Vec<_>>().join("; "));
            }
            let mut parts = Vec::new();
            if !added.is_empty() {
                parts.push(format!("added {}", added.join(", ")));
            }
            if !removed.is_empty() {
                parts.push(format!("removed {}", removed.join(", ")));
            }
            if parts.is_empty() && a != b {
                parts.push("order changed".into());
            }
            (!parts.is_empty()).then(|| parts.join("; "))
        }
        (Value::Opaque { shown: a, raw: x }, Value::Opaque { shown: b, raw: y }) if a == b => {
            (x != y).then(|| "contents changed".into())
        }
        (Value::One(a) | Value::Opaque { shown: a, .. }, Value::One(b) | Value::Opaque { shown: b, .. }) => {
            (a != b).then(|| format!("{a} -> {b}"))
        }
        _ => None,
    }
}

/// One menu line about the current value.
pub fn brief(section: Section, c: &Config) -> String {
    match section {
        Section::Folders if c.mounts.is_empty() => "none mounted".into(),
        Section::Folders => join(c.mounts.iter().map(|m| format!("{} ({})", m.host, m.mode))),
        Section::Tools => {
            let e = &c.environment;
            let extra = e.apt.len() + e.pip.len() + e.npm.len();
            let modules = join(e.resolved_modules());
            if extra == 0 { modules } else { format!("{modules} + {}", plural(extra, ["package", "packages"])) }
        }
        Section::Proxy if c.proxy.source.is_none() => "not used, all traffic goes directly".into(),
        Section::Proxy => source_name(&c.proxy.source),
        Section::Routing => {
            let mut out = format!("default {}", route_name(c.routing.default));
            for (name, rules) in [("proxy", &c.routing.proxy), ("direct", &c.routing.direct)] {
                if !rules.is_empty() {
                    out += &format!(", {name}: {}", plural(rules.len(), RULES));
                }
            }
            out
        }
        Section::Reputation if c.reputation.provider == Provider::None => "no reputation check".into(),
        Section::Reputation => {
            let key = if c.reputation.api_key.is_none() { "without a key" } else { "with a key" };
            format!("{}, {key}", provider_name(c.reputation.provider))
        }
        Section::Limits => {
            format!("memory {}, CPU {}, /tmp {}", c.resources.memory, c.resources.cpus, c.resources.tmp_size)
        }
        Section::Container => {
            let c = &c.container;
            format!("{}@{}, {}, starts in {}", c.user, c.hostname, c.shell, c.effective_workdir())
        }
        Section::Network => {
            format!("{}, timeout {} s", isolation_name(c.network.isolation), c.network.connect_timeout_secs)
        }
        Section::Clipboard if c.clipboard.enabled => format!("images up to {} MB", c.clipboard.max_mb),
        Section::Clipboard => "off".into(),
        Section::Security => match weakened(c).as_slice() {
            [] => "all restrictions are on".into(),
            list => format!("weakened: {}", list.join(", ")),
        },
        Section::Agents => join(c.agents.iter().map(|a| &a.command)),
        Section::Git => {
            let who = match (c.git.user_name.as_str(), c.git.user_email.as_str()) {
                ("", "") => "no author set".to_owned(),
                (name, "") => name.to_owned(),
                ("", mail) => mail.to_owned(),
                (name, mail) => format!("{name} <{mail}>"),
            };
            if c.git.per_repo_tokens { format!("token per repository, {who}") } else { who }
        }
        Section::Image => {
            let e = &c.environment;
            format!("variables: {}, Dockerfile: {}", e.env.len(), dockerfile_size(&e.dockerfile))
        }
    }
}

fn weakened(c: &Config) -> Vec<&'static str> {
    let s = &c.security;
    [
        (!s.read_only, "writable root"),
        (!s.no_new_privileges, "privilege escalation"),
        (!s.tmp_noexec, "running from /tmp"),
        (!s.cap_drop.iter().any(|x| x == "ALL"), "not all capabilities dropped"),
        (!s.cap_add.is_empty(), "extra capabilities"),
    ]
    .into_iter()
    .filter_map(|(on, name)| on.then_some(name))
    .collect()
}

/// Full description of the profile for the last step of the wizard. Single
/// values share a line, every list gets its own.
pub fn overview(c: &Config, sections: &[Section]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for section in sections {
        let mut title = section.title();
        let mut can_join = false;
        for f in fields(*section, c) {
            let (value, single) = match f.value {
                Value::Many(items) if items.is_empty() && !f.name.is_empty() => continue,
                Value::Many(items) => (join(items), false),
                Value::One(shown) | Value::Opaque { shown, .. } => (shown, true),
            };
            let text = if f.name.is_empty() { value } else { format!("{}: {value}", f.name) };
            match out.last_mut() {
                Some((_, line)) if can_join && single => *line += &format!(", {text}"),
                _ => out.push((std::mem::take(&mut title).to_owned(), text)),
            }
            can_join = single;
        }
    }
    out
}

/// The generator decides which values are baked into the image. A profile it
/// refuses says nothing about the image, so the user is asked to rebuild.
pub fn needs_rebuild(profile: &ProfileName, old: &Config, new: &Config) -> bool {
    let hash = |cfg| cage_docker::render(profile, cfg, HostIds::default()).ok().map(|a| a.image_hash);
    let new = hash(new);
    new.is_none() || hash(old) != new
}

/// What the user is about to save: one entry per changed value.
pub fn changes(old: &Config, new: &Config) -> Vec<(Section, String)> {
    let mut out = Vec::new();
    for section in Section::ALL {
        for (a, b) in fields(section, old).iter().zip(&fields(section, new)) {
            if let Some(text) = difference(&a.value, &b.value) {
                let text = if a.name.is_empty() { text } else { format!("{}: {text}", a.name) };
                out.push((section, text));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use cage_core::config::{Agent, Container, Module, Mount};

    #[test]
    fn menu_lines() {
        let mut c = Config::default();
        c.routing.direct = ["a.com", "b.com", "c.com", "d.com"].map(Into::into).into();
        assert_eq!(brief(Section::Routing, &c), "default proxy, direct: 4 rules");
        assert_eq!(brief(Section::Security, &c), "all restrictions are on");
        c.security.read_only = false;
        c.security.cap_add = vec!["NET_RAW".into()];
        assert_eq!(brief(Section::Security, &c), "weakened: writable root, extra capabilities");
        c.environment.npm = vec!["prettier".into()];
        assert_eq!(brief(Section::Tools, &c), "git, node + 1 package");
        assert_eq!(brief(Section::Container, &c), "dev@cage, bash, starts in /home/dev");
        for s in Section::ALL {
            assert!(!brief(s, &c).contains('\n') && !brief(s, &c).is_empty());
        }
    }

    #[test]
    fn unchanged_profile_has_no_changes() {
        assert!(changes(&Config::default(), &Config::default()).is_empty());
    }

    #[test]
    fn changes_name_the_section_and_the_values() {
        let old = Config::default();
        let mut new = old.clone();
        new.routing.default = Route::Direct;
        new.routing.proxy = vec!["*.openai.com".into()];
        new.environment.modules = vec![Module::Rust];
        new.mounts.push(Mount { host: "~/w".into(), container: "/w".into(), mode: MountMode::Rw });
        new.environment.env.insert("KEY".into(), "hunter2".into());
        new.container.hostname = "lab".into();
        let text: Vec<String> = changes(&old, &new).into_iter().map(|(s, t)| format!("{}|{t}", s.title())).collect();
        assert_eq!(
            text,
            [
                "Folders|added ~/w -> /w (read and write)",
                "Tools|modules: git -> rust",
                "Routes|default: proxy -> direct",
                "Routes|proxy: added *.openai.com",
                "Container|host name: cage -> lab",
                "Image|variables: none -> KEY",
            ]
        );

        let before = new.clone();
        new.environment.env.insert("KEY".into(), "other".into());
        let same_names = changes(&before, &new);
        assert_eq!(same_names, [(Section::Image, "variables: contents changed".to_owned())]);
    }

    #[test]
    fn list_differences() {
        let list = |v: &[&str]| Value::Many(v.iter().map(|s| s.to_string()).collect());
        let diff = |a: &[&str], b: &[&str]| difference(&list(a), &list(b));
        assert_eq!(diff(&["a", "b"], &["a", "b"]), None);
        assert_eq!(diff(&["a", "b"], &["b", "a"]).as_deref(), Some("order changed"));
        assert_eq!(diff(&["a", "b"], &["a", "c"]).as_deref(), Some("b -> c"));
        assert_eq!(diff(&["a", "b"], &["b", "c"]).as_deref(), Some("added c; removed a"));
        assert_eq!(diff(&["a"], &["b", "c"]).as_deref(), Some("added b, c; removed a"));
    }

    #[test]
    fn only_baked_in_values_need_a_rebuild() {
        let profile = ProfileName::default();
        let mut old = Config::default();
        // The generator refuses a profile that needs a proxy and names none.
        old.routing.default = Route::Direct;
        let mut new = old.clone();
        assert!(!needs_rebuild(&profile, &old, &new));
        new.resources.cpus = 1.0;
        new.clipboard.max_mb = 1;
        new.container.shell = "zsh".into();
        new.container.hostname = "lab".into();
        new.environment.env.insert("KEY".into(), "value".into());
        assert!(!needs_rebuild(&profile, &old, &new));
        // The account is created while the image is built.
        let renamed = Config { container: Container { user: "ann".into(), ..old.container.clone() }, ..old.clone() };
        assert!(needs_rebuild(&profile, &old, &renamed));
        new.agents.push(Agent { command: "x".into(), mode: AgentMode::Block, alias: None });
        assert!(needs_rebuild(&profile, &old, &new));
    }

    #[test]
    fn overview_skips_empty_lists() {
        let rows = overview(&Config::default(), &[Section::Folders, Section::Tools]);
        assert_eq!(rows, [("Folders".into(), "none".into()), ("Tools".into(), "modules: git".into())]);
        let mut c = Config::default();
        c.routing.direct = vec!["a.com".into()];
        let rows = overview(&c, &[Section::Routing, Section::Limits]);
        assert_eq!(rows[1], (String::new(), "direct: a.com".into()));
        assert_eq!(rows[2], ("Limits".into(), "memory: 4g, CPU: 2, /tmp: 512m".into()));
    }
}
