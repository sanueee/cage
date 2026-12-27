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

const RULES: [&str; 3] = ["правило", "правила", "правил"];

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
    if v { "да" } else { "нет" }
}

pub fn route_name(r: Route) -> &'static str {
    match r {
        Route::Proxy => "proxy",
        Route::Direct => "direct",
    }
}

pub fn provider_name(p: Provider) -> &'static str {
    match p {
        Provider::None => "не проверять",
        Provider::IpapiIs => "ipapi.is",
        Provider::ProxycheckIo => "proxycheck.io",
        Provider::IpQualityScore => "ipqualityscore",
    }
}

/// A reference is safe to show: it names the place, not the secret.
pub fn source_name(s: &SecretRef) -> String {
    match s {
        SecretRef::None => "нет".into(),
        SecretRef::Keychain(n) => format!("системное хранилище, запись {n}"),
        SecretRef::Env(v) => format!("переменная {v}"),
        SecretRef::File(p) => format!("файл {}", tidy_host(&p.display().to_string())),
    }
}

fn mode_name(m: MountMode) -> &'static str {
    match m {
        MountMode::Ro => "только чтение",
        MountMode::Rw => "чтение и запись",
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
            Self::Folders => "Папки",
            Self::Tools => "Инструменты",
            Self::Proxy => "Прокси",
            Self::Routing => "Маршруты",
            Self::Reputation => "Проверка IP",
            Self::Limits => "Лимиты",
            Self::Container => "Контейнер",
            Self::Network => "Сеть",
            Self::Clipboard => "Буфер обмена",
            Self::Security => "Безопасность",
            Self::Agents => "Агенты",
            Self::Git => "Git",
            Self::Image => "Образ",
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
            many("модули", e.modules.iter().map(ToString::to_string)),
            many("apt", e.apt.clone()),
            many("pip", e.pip.clone()),
            many("npm", e.npm.clone()),
        ],
        Section::Proxy => vec![one("", source_name(&c.proxy.source))],
        Section::Routing => vec![
            one("по умолчанию", route_name(c.routing.default)),
            many("proxy", c.routing.proxy.clone()),
            many("direct", c.routing.direct.clone()),
        ],
        Section::Reputation => {
            let provider = provider_name(c.reputation.provider);
            vec![match c.reputation.provider {
                Provider::None => one("", provider),
                _ => one("", format!("{provider}, ключ: {}", source_name(&c.reputation.api_key))),
            }]
        }
        Section::Limits => {
            vec![one("память", &c.resources.memory), one("CPU", c.resources.cpus), one("/tmp", &c.resources.tmp_size)]
        }
        Section::Container => vec![
            one("пользователь", &c.container.user),
            one("оболочка", &c.container.shell),
            one("стартовая папка", c.container.effective_workdir()),
        ],
        Section::Network => vec![
            one("изоляция", isolation_name(c.network.isolation)),
            one("таймаут", format!("{} с", c.network.connect_timeout_secs)),
            one("адрес для проверки IP", &c.network.ip_check_url),
            one("адрес для проверки прокси", &c.network.liveness_url),
        ],
        Section::Clipboard => vec![
            one("картинки из буфера", yes_no(c.clipboard.enabled)),
            one("размер", format!("до {} МБ", c.clipboard.max_mb)),
        ],
        Section::Security => vec![
            one("корень только для чтения", yes_no(c.security.read_only)),
            one("запрет повышения прав", yes_no(c.security.no_new_privileges)),
            one("запрет запуска из /tmp", yes_no(c.security.tmp_noexec)),
            many("снятые capabilities", c.security.cap_drop.clone()),
            many("добавленные capabilities", c.security.cap_add.clone()),
        ],
        Section::Agents => vec![many("", c.agents.iter().map(agent_line))],
        Section::Git => vec![
            one("токен на каждый репозиторий", yes_no(c.git.per_repo_tokens)),
            one("имя", or(&c.git.user_name, "не задано")),
            one("почта", or(&c.git.user_email, "не задана")),
        ],
        Section::Image => vec![
            opaque("переменные", join(e.env.keys()), format!("{:?}", e.env)),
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
        0 => "нет".into(),
        n => plural(n, ["строка", "строки", "строк"]),
    }
}

fn join(items: impl IntoIterator<Item = impl ToString>) -> String {
    let all: Vec<_> = items.into_iter().map(|i| i.to_string()).collect();
    if all.is_empty() { "нет".into() } else { all.join(", ") }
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
                parts.push(format!("добавлено {}", added.join(", ")));
            }
            if !removed.is_empty() {
                parts.push(format!("убрано {}", removed.join(", ")));
            }
            if parts.is_empty() && a != b {
                parts.push("изменён порядок".into());
            }
            (!parts.is_empty()).then(|| parts.join("; "))
        }
        (Value::Opaque { shown: a, raw: x }, Value::Opaque { shown: b, raw: y }) if a == b => {
            (x != y).then(|| "изменено содержимое".into())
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
        Section::Folders if c.mounts.is_empty() => "не подключены".into(),
        Section::Folders => join(c.mounts.iter().map(|m| format!("{} ({})", m.host, m.mode))),
        Section::Tools => {
            let e = &c.environment;
            let extra = e.apt.len() + e.pip.len() + e.npm.len();
            let modules = join(e.resolved_modules());
            if extra == 0 {
                modules
            } else {
                format!("{modules} + {}", plural(extra, ["пакет", "пакета", "пакетов"]))
            }
        }
        Section::Proxy if c.proxy.source.is_none() => "не используется, всё идёт напрямую".into(),
        Section::Proxy => source_name(&c.proxy.source),
        Section::Routing => {
            let mut out = format!("по умолчанию {}", route_name(c.routing.default));
            for (name, rules) in [("proxy", &c.routing.proxy), ("direct", &c.routing.direct)] {
                if !rules.is_empty() {
                    out += &format!(", {name}: {}", plural(rules.len(), RULES));
                }
            }
            out
        }
        Section::Reputation if c.reputation.provider == Provider::None => "без проверки репутации".into(),
        Section::Reputation => {
            let key = if c.reputation.api_key.is_none() { "без ключа" } else { "с ключом" };
            format!("{}, {key}", provider_name(c.reputation.provider))
        }
        Section::Limits => {
            format!("память {}, CPU {}, /tmp {}", c.resources.memory, c.resources.cpus, c.resources.tmp_size)
        }
        Section::Container => {
            format!("{}, {}, старт в {}", c.container.user, c.container.shell, c.container.effective_workdir())
        }
        Section::Network => {
            format!("{}, таймаут {} с", isolation_name(c.network.isolation), c.network.connect_timeout_secs)
        }
        Section::Clipboard if c.clipboard.enabled => format!("картинки до {} МБ", c.clipboard.max_mb),
        Section::Clipboard => "выключен".into(),
        Section::Security => match weakened(c).as_slice() {
            [] => "все ограничения включены".into(),
            list => format!("ослаблено: {}", list.join(", ")),
        },
        Section::Agents => join(c.agents.iter().map(|a| &a.command)),
        Section::Git => {
            let who = match (c.git.user_name.as_str(), c.git.user_email.as_str()) {
                ("", "") => "автор не задан".to_owned(),
                (name, "") => name.to_owned(),
                ("", mail) => mail.to_owned(),
                (name, mail) => format!("{name} <{mail}>"),
            };
            if c.git.per_repo_tokens { format!("токен на репозиторий, {who}") } else { who }
        }
        Section::Image => {
            let e = &c.environment;
            format!("переменные: {}, Dockerfile: {}", e.env.len(), dockerfile_size(&e.dockerfile))
        }
    }
}

fn weakened(c: &Config) -> Vec<&'static str> {
    let s = &c.security;
    [
        (!s.read_only, "запись в корень"),
        (!s.no_new_privileges, "повышение прав"),
        (!s.tmp_noexec, "запуск из /tmp"),
        (!s.cap_drop.iter().any(|x| x == "ALL"), "capabilities сняты не все"),
        (!s.cap_add.is_empty(), "добавлены capabilities"),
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
    use cage_core::config::{Agent, Module, Mount};

    #[test]
    fn menu_lines() {
        let mut c = Config::default();
        c.routing.direct = ["a.com", "b.com", "c.com", "d.com"].map(Into::into).into();
        assert_eq!(brief(Section::Routing, &c), "по умолчанию proxy, direct: 4 правила");
        assert_eq!(brief(Section::Security, &c), "все ограничения включены");
        c.security.read_only = false;
        c.security.cap_add = vec!["NET_RAW".into()];
        assert_eq!(brief(Section::Security, &c), "ослаблено: запись в корень, добавлены capabilities");
        c.environment.npm = vec!["prettier".into()];
        assert_eq!(brief(Section::Tools, &c), "git, node + 1 пакет");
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
        let text: Vec<String> = changes(&old, &new).into_iter().map(|(s, t)| format!("{}|{t}", s.title())).collect();
        assert_eq!(
            text,
            [
                "Папки|добавлено ~/w -> /w (чтение и запись)",
                "Инструменты|модули: git -> rust",
                "Маршруты|по умолчанию: proxy -> direct",
                "Маршруты|proxy: добавлено *.openai.com",
                "Образ|переменные: нет -> KEY",
            ]
        );

        let before = new.clone();
        new.environment.env.insert("KEY".into(), "other".into());
        let same_names = changes(&before, &new);
        assert_eq!(same_names, [(Section::Image, "переменные: изменено содержимое".to_owned())]);
    }

    #[test]
    fn list_differences() {
        let list = |v: &[&str]| Value::Many(v.iter().map(|s| s.to_string()).collect());
        let diff = |a: &[&str], b: &[&str]| difference(&list(a), &list(b));
        assert_eq!(diff(&["a", "b"], &["a", "b"]), None);
        assert_eq!(diff(&["a", "b"], &["b", "a"]).as_deref(), Some("изменён порядок"));
        assert_eq!(diff(&["a", "b"], &["a", "c"]).as_deref(), Some("b -> c"));
        assert_eq!(diff(&["a", "b"], &["b", "c"]).as_deref(), Some("добавлено c; убрано a"));
        assert_eq!(diff(&["a"], &["b", "c"]).as_deref(), Some("добавлено b, c; убрано a"));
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
        new.environment.env.insert("KEY".into(), "value".into());
        assert!(!needs_rebuild(&profile, &old, &new));
        new.agents.push(Agent { command: "x".into(), mode: AgentMode::Block, alias: None });
        assert!(needs_rebuild(&profile, &old, &new));
    }

    #[test]
    fn overview_skips_empty_lists() {
        let rows = overview(&Config::default(), &[Section::Folders, Section::Tools]);
        assert_eq!(rows, [("Папки".into(), "нет".into()), ("Инструменты".into(), "модули: git".into())]);
        let mut c = Config::default();
        c.routing.direct = vec!["a.com".into()];
        let rows = overview(&c, &[Section::Routing, Section::Limits]);
        assert_eq!(rows[1], (String::new(), "direct: a.com".into()));
        assert_eq!(rows[2], ("Лимиты".into(), "память: 4g, CPU: 2, /tmp: 512m".into()));
    }
}
