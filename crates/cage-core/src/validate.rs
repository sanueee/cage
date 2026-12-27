//! Checks a config and reports every problem at once, each with the key it
//! belongs to and a hint on how to fix it.

use std::{
    collections::HashSet,
    fmt,
    path::{Path, PathBuf},
};

use crate::{
    config::{AgentMode, Config, Isolation, Module, Provider},
    paths::{Paths, expand_home, home_dir},
    routing::{Pattern, Router},
    secret::SecretRef,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    /// The profile cannot be used.
    Error,
    /// Works, but weakens isolation or is probably a mistake.
    Warning,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub severity: Severity,
    /// Config key, for example `mounts[0].host`.
    pub key: String,
    pub message: String,
}

impl fmt::Display for Issue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.key, self.message)
    }
}

#[derive(Default)]
struct Report(Vec<Issue>);

impl Report {
    fn error(&mut self, key: impl Into<String>, message: impl Into<String>) {
        self.0.push(Issue { severity: Severity::Error, key: key.into(), message: message.into() });
    }

    fn warn(&mut self, key: impl Into<String>, message: impl Into<String>) {
        self.0.push(Issue { severity: Severity::Warning, key: key.into(), message: message.into() });
    }
}

pub fn has_errors(issues: &[Issue]) -> bool {
    issues.iter().any(|i| i.severity == Severity::Error)
}

/// Full check: the config itself plus the host folders it refers to.
pub fn validate(cfg: &Config, paths: &Paths) -> Vec<Issue> {
    let mut issues = validate_static(cfg);
    let mut r = Report::default();
    check_mount_sources(cfg, paths, &mut r);
    issues.append(&mut r.0);
    issues
}

/// Checks that do not touch the file system. The artefact generator relies on
/// these: every value that reaches a Dockerfile is matched against a strict
/// alphabet here.
pub fn validate_static(cfg: &Config) -> Vec<Issue> {
    let mut r = Report::default();
    check_container(cfg, &mut r);
    check_environment(cfg, &mut r);
    check_mount_targets(cfg, &mut r);
    check_network(cfg, &mut r);
    check_limits(cfg, &mut r);
    check_agents(cfg, &mut r);
    r.0
}

fn check_container(cfg: &Config, r: &mut Report) {
    if !is_user_name(&cfg.container.user) || cfg.container.user == "root" {
        r.error(
            "container.user",
            "must be an ordinary Linux user name (lowercase Latin letters, digits, _ and -), not root",
        );
    }
    if !is_dns_label(&cfg.container.hostname) {
        r.error("container.hostname", "only Latin letters, digits and hyphens are allowed, up to 63 characters");
    } else if cfg.container.hostname.eq_ignore_ascii_case("gate") {
        // /etc/hosts maps the host name to the container itself and wins over DNS.
        r.error("container.hostname", "this name is taken by the gateway container, the network would not work");
    }
    if !cfg.container.workdir.is_empty()
        && let Err(why) = check_container_path(&cfg.container.workdir)
    {
        r.error("container.workdir", why);
    }
    if !is_command_name(&cfg.container.shell) && check_container_path(&cfg.container.shell).is_err() {
        r.error("container.shell", "must be a command name or an absolute path");
    }
    if !cfg.volumes.home.is_empty() && !is_volume_name(&cfg.volumes.home) {
        r.error("volumes.home", "only Latin letters, digits and _ . - are allowed, starting with a letter or a digit");
    }
}

fn check_environment(cfg: &Config, r: &mut Report) {
    let e = &cfg.environment;
    if !is_image_ref(&e.base) {
        r.error("environment.base", "invalid Docker image name");
    } else if !["debian", "ubuntu"].iter().any(|d| e.base.contains(d)) {
        r.warn("environment.base", "packages are installed with apt, the image must be based on Debian or Ubuntu");
    }
    if e.base.contains("ubuntu") && e.modules.contains(&Module::Chromium) {
        r.warn(
            "environment.modules",
            "on Ubuntu chromium is available only through snap and does not work in a container, use debian",
        );
    }
    for (key, v) in [("node", &e.versions.node), ("go", &e.versions.go), ("rust", &e.versions.rust)] {
        if !is_version(v) {
            r.error(format!("environment.versions.{key}"), "must be a version such as 24, 1.25 or 1.25.3");
        }
    }
    for (i, p) in e.apt.iter().enumerate() {
        if !is_apt_package(p) {
            r.error(format!("environment.apt[{i}]"), "invalid apt package name");
        }
    }
    for (i, p) in e.pip.iter().enumerate() {
        if !is_pip_requirement(p) {
            r.error(
                format!("environment.pip[{i}]"),
                "must be a package name with an optional version, for example requests==2.32.3",
            );
        }
    }
    for (i, p) in e.npm.iter().enumerate() {
        if !is_npm_package(p) {
            r.error(
                format!("environment.npm[{i}]"),
                "must be a package name with an optional version, for example @scope/name@1.2.3",
            );
        }
    }
    for (name, value) in &e.env {
        let key = format!("environment.env.{name}");
        if !is_env_name(name) {
            r.error(key, "invalid environment variable name");
        } else if value.contains(['\0', '\n', '\r']) {
            r.error(key, "the value must be a single line");
        } else if is_managed_env(name) {
            r.error(key, "this variable is managed by cage");
        } else if ["TOKEN", "SECRET", "PASSWORD", "API_KEY"].iter().any(|s| name.to_ascii_uppercase().contains(s)) {
            r.warn(key, "looks like a secret: every program in the container will see the value");
        }
    }
}

fn check_mount_targets(cfg: &Config, r: &mut Report) {
    let mut seen = HashSet::new();
    for (i, m) in cfg.mounts.iter().enumerate() {
        let key = format!("mounts[{i}].container");
        match check_container_path(&m.container) {
            Err(why) => r.error(key, why),
            Ok(path) => {
                if is_reserved_target(path) {
                    r.error(
                        key,
                        "a system folder of the container, choose a path in the home folder or, for example, /work",
                    );
                } else if path == cfg.container.home() {
                    r.error(key, "this is the home folder, it is kept in a separate volume; mount a folder inside it");
                } else if !seen.insert(path.to_owned()) {
                    r.error(key, "this path is already taken by another folder");
                }
            }
        }
    }
}

fn check_network(cfg: &Config, r: &mut Report) {
    let n = &cfg.network;
    let mut rules_ok = true;
    for (list, rules) in [("proxy", &cfg.routing.proxy), ("direct", &cfg.routing.direct)] {
        for (i, rule) in rules.iter().enumerate() {
            if let Err(e) = Pattern::parse(rule) {
                rules_ok = false;
                r.error(format!("routing.{list}[{i}]"), e.to_string());
            }
        }
    }
    if rules_ok {
        match Router::new(&cfg.routing) {
            Err(e) => r.error("routing", e.to_string()),
            Ok(router) if router.uses_proxy() && cfg.proxy.source.is_none() => {
                r.error("proxy.source", "some traffic goes through a proxy, but no source of the proxy list is set");
            }
            Ok(_) => {}
        }
    }
    for (key, raw) in [("network.ip_check_url", &n.ip_check_url), ("network.liveness_url", &n.liveness_url)] {
        let ok = url::Url::parse(raw).is_ok_and(|u| {
            matches!(u.scheme(), "http" | "https")
                && u.host().is_some()
                && u.username().is_empty()
                && u.password().is_none()
        });
        if !ok {
            r.error(key, "must be an http:// or https:// address without a username and password");
        }
    }
    if !(1..=300).contains(&n.connect_timeout_secs) {
        r.error("network.connect_timeout_secs", "must be from 1 to 300 seconds");
    }
    if n.proxy_port != 0 && n.proxy_port == n.clipboard_port {
        r.error("network.clipboard_port", "the port is the same as network.proxy_port");
    }
    if !n.bind.is_loopback() {
        r.warn(
            "network.bind",
            "the bridge will be reachable from other computers too (access still requires the session token)",
        );
    }
    if n.isolation == Isolation::Soft {
        r.warn("network.isolation", "soft: programs that ignore HTTP_PROXY reach the network past the bridge");
    }
    let needs_key = match cfg.reputation.provider {
        Provider::None | Provider::IpapiIs | Provider::ProxycheckIo => None,
        Provider::IpQualityScore => Some("ipqualityscore"),
        Provider::CleanIp => Some("cleanip.io"),
    };
    if let (Some(name), SecretRef::None) = (needs_key, &cfg.reputation.api_key) {
        r.error("reputation.api_key", format!("{name} needs a key"));
    }
}

fn check_limits(cfg: &Config, r: &mut Report) {
    let res = &cfg.resources;
    for (key, v) in [("memory", &res.memory), ("shm_size", &res.shm_size), ("tmp_size", &res.tmp_size)] {
        if parse_size(v).is_none_or(|b| b < 1 << 20) {
            r.error(format!("resources.{key}"), "must be a size of at least 1m, for example 512m or 4g");
        }
    }
    if !(res.cpus.is_finite() && res.cpus >= 0.1) {
        r.error("resources.cpus", "must be a number of at least 0.1");
    }
    if res.pids_limit < 32 {
        r.error(
            "resources.pids_limit",
            "must be at least 32, otherwise not even a shell with a couple of programs starts",
        );
    }
    if !(1..=256).contains(&cfg.clipboard.max_mb) {
        r.error("clipboard.max_mb", "must be from 1 to 256");
    }
    let s = &cfg.security;
    for (key, caps) in [("cap_drop", &s.cap_drop), ("cap_add", &s.cap_add)] {
        for (i, c) in caps.iter().enumerate() {
            if c.is_empty() || !c.bytes().all(|b| b.is_ascii_uppercase() || b == b'_') {
                r.error(
                    format!("security.{key}[{i}]"),
                    "must be a capability name, for example NET_BIND_SERVICE, or ALL",
                );
            }
        }
    }
    if !s.read_only {
        r.warn("security.read_only", "the root file system is writable");
    }
    if !s.no_new_privileges {
        r.warn("security.no_new_privileges", "programs will be able to raise their privileges through setuid");
    }
    if !s.cap_drop.iter().any(|c| c == "ALL") {
        r.warn("security.cap_drop", "not all capabilities are dropped");
    }
    if s.cap_add.iter().any(|c| matches!(c.as_str(), "ALL" | "SYS_ADMIN" | "SYS_PTRACE" | "SYS_MODULE" | "NET_ADMIN")) {
        r.warn("security.cap_add", "this capability makes it possible to bypass the isolation");
    }
}

fn check_agents(cfg: &Config, r: &mut Report) {
    const TAKEN: [&str; 8] = ["run-agent", "xclip", "wl-paste", "bash", "sh", "env", "curl", "gh"];
    let mut names = HashSet::new();
    for (i, a) in cfg.agents.iter().enumerate() {
        for (field, name) in [("command", Some(&a.command)), ("alias", a.alias.as_ref())] {
            let Some(name) = name else { continue };
            let key = format!("agents[{i}].{field}");
            if !is_command_name(name) {
                r.error(key, "must be a command name without a path or spaces");
            } else if TAKEN.contains(&name.as_str()) || *name == cfg.container.shell {
                r.error(key, "this name is used by cage itself");
            } else if !names.insert(name.clone()) {
                r.error(key, "the name is already taken by another entry");
            }
        }
        if a.mode == AgentMode::Block && a.alias.is_none() {
            r.warn(format!("agents[{i}].alias"), "without an alias the command can be started only through run-agent");
        }
    }
}

/// Host folders: they must exist and must not expose cage's own secrets or
/// the OS credential stores.
fn check_mount_sources(cfg: &Config, paths: &Paths, r: &mut Report) {
    let mut secrets: Vec<(PathBuf, &str)> = vec![
        (paths.config_dir.clone(), "it contains the cage settings"),
        (paths.state_dir.clone(), "it contains internal files of cage"),
    ];
    for (r, why) in
        [(&cfg.proxy.source, "it contains the proxy list"), (&cfg.reputation.api_key, "it contains the API key")]
    {
        if let SecretRef::File(_) = r {
            secrets.extend(r.file_path().map(|p| (p, why)));
        }
    }
    let home = home_dir().unwrap_or_default();
    for store in ["Library/Keychains", "AppData/Roaming/Microsoft/Credentials", "AppData/Local/Microsoft/Credentials"] {
        secrets.push((home.join(store), "it contains the system password store"));
    }
    let secrets: Vec<_> = secrets.into_iter().map(|(p, why)| (canonical(&p), why)).collect();

    for (i, m) in cfg.mounts.iter().enumerate() {
        let key = format!("mounts[{i}].host");
        let raw = expand_home(Path::new(m.host.trim()));
        if !raw.is_absolute() {
            r.error(key, "must be an absolute path or a path starting with ~");
            continue;
        }
        let real = match dunce::canonicalize(&raw) {
            Ok(p) => p,
            Err(_) => {
                r.error(key, format!("folder not found: {}", raw.display()));
                continue;
            }
        };
        if real.parent().is_none() {
            r.error(key, "the root of a disk cannot be given to the container");
        } else if real.file_name().is_some_and(|n| n.to_string_lossy().ends_with("docker.sock")) {
            r.error(key, "the Docker socket gives the container full control over the host");
        } else if let Some((_, why)) = secrets.iter().find(|(s, _)| s.starts_with(&real) || real.starts_with(s)) {
            r.error(key, format!("this folder cannot be mounted: {why}"));
        } else if let Some(dir) =
            [".ssh", ".gnupg", ".aws", ".azure", ".kube", ".docker", ".config/gcloud", ".config/gh"]
                .iter()
                .find(|d| real.starts_with(home.join(d)))
        {
            r.warn(key, format!("the container will see the keys from ~/{dir}"));
        }
    }
}

/// Resolves symlinks; a path that does not exist yet is resolved through its
/// nearest existing ancestor so that comparisons still work.
fn canonical(path: &Path) -> PathBuf {
    if let Ok(p) = dunce::canonicalize(path) {
        return p;
    }
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) if parent != path => canonical(parent).join(name),
        _ => path.to_owned(),
    }
}

fn is_reserved_target(path: &str) -> bool {
    const TREES: [&str; 15] = [
        "/bin",
        "/boot",
        "/dev",
        "/etc",
        "/lib",
        "/lib64",
        "/opt/cage",
        "/proc",
        "/root",
        "/run",
        "/sbin",
        "/sys",
        "/tmp",
        "/usr",
        "/var",
    ];
    matches!(path, "/" | "/home" | "/opt")
        || TREES.iter().any(|t| path.strip_prefix(t).is_some_and(|rest| rest.is_empty() || rest.starts_with('/')))
}

/// Absolute, normalised POSIX path without characters that are special to
/// Docker or the shell. Returns the path without a trailing slash.
pub fn check_container_path(path: &str) -> Result<&str, &'static str> {
    if !path.starts_with('/') {
        return Err("must be an absolute path inside the container, for example /home/dev/work");
    }
    let trimmed = if path == "/" { path } else { path.strip_suffix('/').unwrap_or(path) };
    if trimmed != "/" && trimmed[1..].split('/').any(|p| p.is_empty() || p == "." || p == "..") {
        return Err("the path must not contain //, . or ..");
    }
    if trimmed.chars().any(|c| c.is_control() || matches!(c, ':' | '"' | '\'' | '\\' | '$' | '`')) {
        return Err("the path contains characters that are not allowed");
    }
    Ok(trimmed)
}

/// Variables set by the generated compose file.
fn is_managed_env(name: &str) -> bool {
    let up = name.to_ascii_uppercase();
    matches!(up.as_str(), "HTTP_PROXY" | "HTTPS_PROXY" | "ALL_PROXY" | "NO_PROXY" | "PATH" | "HOME")
        || up.starts_with("CAGE_")
}

fn all(s: &str, ok: impl Fn(u8) -> bool) -> bool {
    !s.is_empty() && s.bytes().all(ok)
}

fn starts_alnum(s: &str) -> bool {
    s.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
}

pub fn is_command_name(s: &str) -> bool {
    s.len() <= 64 && starts_alnum(s) && all(s, |b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

pub fn is_env_name(s: &str) -> bool {
    !s.starts_with(|c: char| c.is_ascii_digit()) && all(s, |b| b.is_ascii_alphanumeric() || b == b'_')
}

fn is_user_name(s: &str) -> bool {
    s.len() <= 32
        && s.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
        && all(s, |b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(&b))
}

fn is_dns_label(s: &str) -> bool {
    s.len() <= 63 && starts_alnum(s) && !s.ends_with('-') && all(s, |b| b.is_ascii_alphanumeric() || b == b'-')
}

fn is_volume_name(s: &str) -> bool {
    s.len() >= 2 && starts_alnum(s) && all(s, |b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

fn is_image_ref(s: &str) -> bool {
    starts_alnum(s) && all(s, |b| b.is_ascii_alphanumeric() || b"._-/:@".contains(&b))
}

fn is_version(s: &str) -> bool {
    (1..=3).contains(&s.split('.').count()) && s.split('.').all(|p| p.len() <= 5 && all(p, |b| b.is_ascii_digit()))
}

/// `name`, `name=version`, `name:arch`.
pub fn is_apt_package(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && all(s, |b| b.is_ascii_alphanumeric() || b"+-.:=~".contains(&b))
}

/// `name`, `name[extra]`, `name==1.0`, `name>=1,<2`.
pub fn is_pip_requirement(s: &str) -> bool {
    starts_alnum(s) && all(s, |b| b.is_ascii_alphanumeric() || b"._-[],=<>!~*+".contains(&b))
}

/// `name`, `@scope/name`, each with an optional `@version`.
pub fn is_npm_package(s: &str) -> bool {
    let (scope, rest) = match s.strip_prefix('@') {
        Some(r) => match r.split_once('/') {
            Some((scope, name)) => (Some(scope), name),
            None => return false,
        },
        None => (None, s),
    };
    let part = |p: &str| starts_alnum(p) && all(p, |b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    let (name, version) = match rest.split_once('@') {
        Some((n, v)) => (n, Some(v)),
        None => (rest, None),
    };
    scope.is_none_or(part)
        && part(name)
        && version.is_none_or(|v| all(v, |b| b.is_ascii_alphanumeric() || b"._-^~+".contains(&b)))
}

/// Bytes in a Docker size string (`512m`, `4g`, `1048576`).
pub fn parse_size(s: &str) -> Option<u64> {
    let s = s.trim().to_ascii_lowercase();
    let s = s.strip_suffix('b').unwrap_or(&s);
    let (digits, shift) = match s.as_bytes().last()? {
        b'k' => (&s[..s.len() - 1], 10),
        b'm' => (&s[..s.len() - 1], 20),
        b'g' => (&s[..s.len() - 1], 30),
        _ => (s, 0),
    };
    if !all(digits, |b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u64>().ok()?.checked_mul(1 << shift)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Agent, Mount, MountMode};

    fn usable() -> Config {
        let mut c = Config::default();
        c.proxy.source = SecretRef::Keychain("proxies".into());
        c
    }

    fn keys(issues: &[Issue], severity: Severity) -> Vec<&str> {
        issues.iter().filter(|i| i.severity == severity).map(|i| i.key.as_str()).collect()
    }

    fn static_errors(c: &Config) -> Vec<String> {
        keys(&validate_static(c), Severity::Error).into_iter().map(String::from).collect()
    }

    fn mount(host: &Path, container: &str) -> Mount {
        Mount { host: host.to_str().unwrap().into(), container: container.into(), mode: MountMode::Ro }
    }

    #[test]
    fn default_config_only_lacks_a_proxy() {
        assert_eq!(static_errors(&Config::default()), ["proxy.source"]);
        assert!(validate_static(&usable()).is_empty());
    }

    #[test]
    fn host_name_is_a_label_and_not_the_gateway() {
        let mut c = usable();
        for (name, ok) in
            [("lab-2", true), ("gateway", true), ("", false), ("a.b", false), ("-a", false), ("Gate", false)]
        {
            c.container.hostname = name.into();
            assert_eq!(static_errors(&c).is_empty(), ok, "{name}");
        }
    }

    #[test]
    fn package_names_cannot_carry_shell_syntax() {
        let mut c = usable();
        c.environment.apt = vec!["jq".into(), "a; rm -rf /".into(), "-o=x".into()];
        c.environment.pip = vec!["requests==2.32.3".into(), "x $(id)".into(), "--index-url=http://e".into()];
        c.environment.npm = vec!["@anthropic-ai/claude-code@latest".into(), "a`id`".into(), "@x".into()];
        c.environment.versions.node = "24 AS x\nRUN id".into();
        c.environment.base = "debian\nRUN id".into();
        assert_eq!(
            static_errors(&c),
            [
                "environment.base",
                "environment.versions.node",
                "environment.apt[1]",
                "environment.apt[2]",
                "environment.pip[1]",
                "environment.pip[2]",
                "environment.npm[1]",
                "environment.npm[2]"
            ]
        );
    }

    #[test]
    fn container_paths() {
        assert_eq!(check_container_path("/work/"), Ok("/work"));
        for bad in ["work", "/a/../b", "//a", "/a:b", "/a\"b", "/a$b", "/a\nb"] {
            assert!(check_container_path(bad).is_err(), "{bad:?}");
        }
        for bad in ["/", "/etc", "/etc/x", "/usr/local", "/opt/cage/bin", "/tmp"] {
            assert!(is_reserved_target(bad), "{bad}");
        }
        for ok in ["/work", "/etcetera", "/opt/x", "/home/dev/work"] {
            assert!(!is_reserved_target(ok), "{ok}");
        }
    }

    #[test]
    fn mounts_cannot_hide_the_home_volume_or_collide() {
        let mut c = usable();
        let p = Path::new("/x");
        c.mounts = vec![mount(p, "/home/dev"), mount(p, "/w"), mount(p, "/w/"), mount(p, "/etc")];
        assert_eq!(static_errors(&c), ["mounts[0].container", "mounts[2].container", "mounts[3].container"]);
    }

    #[test]
    fn mounts_cannot_expose_cage_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        let paths = Paths::under(&root.join("cage"));
        for d in ["ok", "lists", "cage/config/profiles"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        std::fs::write(root.join("lists/p.txt"), "").unwrap();
        let mut c = usable();
        c.proxy.source = SecretRef::File(root.join("lists/p.txt"));
        c.mounts = vec![
            mount(&root.join("ok"), "/1"),
            mount(&root, "/2"),
            mount(&root.join("cage/config/profiles"), "/3"),
            mount(&root.join("lists"), "/4"),
            mount(&root.join("missing"), "/5"),
            mount(Path::new("relative"), "/6"),
        ];
        let issues = validate(&c, &paths);
        assert_eq!(
            keys(&issues, Severity::Error),
            ["mounts[1].host", "mounts[2].host", "mounts[3].host", "mounts[4].host", "mounts[5].host"]
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_do_not_hide_a_secret_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        let paths = Paths::under(&root.join("cage"));
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::os::unix::fs::symlink(&paths.config_dir, root.join("innocent")).unwrap();
        let mut c = usable();
        c.mounts = vec![mount(&root.join("innocent"), "/x"), mount(Path::new("/"), "/y")];
        assert_eq!(keys(&validate(&c, &paths), Severity::Error), ["mounts[0].host", "mounts[1].host"]);
    }

    #[test]
    fn weakened_security_is_reported() {
        let mut c = usable();
        c.security.read_only = false;
        c.security.cap_drop.clear();
        c.security.cap_add = vec!["SYS_ADMIN".into()];
        c.network.isolation = Isolation::Soft;
        c.network.bind = "0.0.0.0".parse().unwrap();
        c.environment.env.insert("MY_TOKEN".into(), "x".into());
        let issues = validate_static(&c);
        assert!(!has_errors(&issues), "{issues:?}");
        assert_eq!(issues.len(), 6, "{issues:?}");
    }

    #[test]
    fn some_reputation_services_need_a_key() {
        for (provider, needs_key) in [
            ("none", false),
            ("ipapi.is", false),
            ("proxycheck.io", false),
            ("ipqualityscore", true),
            ("cleanip.io", true),
        ] {
            let mut c = usable();
            c.reputation = toml::from_str(&format!("provider = \"{provider}\"")).unwrap();
            let messages: Vec<_> = validate_static(&c).into_iter().map(|i| (i.key, i.message)).collect();
            let missing = ("reputation.api_key".to_owned(), format!("{provider} needs a key"));
            assert_eq!(messages, if needs_key { vec![missing] } else { vec![] });
            c.reputation.api_key = SecretRef::Env("KEY".into());
            assert!(validate_static(&c).is_empty());
        }
    }

    #[test]
    fn agents_and_env() {
        let mut c = usable();
        let agent = |command: &str, alias: Option<&str>| Agent {
            command: command.into(),
            mode: AgentMode::Wrap,
            alias: alias.map(Into::into),
        };
        c.agents = vec![agent("claude", Some("ai")), agent("ai", None), agent("../x", None), agent("run-agent", None)];
        c.environment.env = [("http_proxy", "x"), ("1A", "x"), ("OK", "a\nb"), ("FINE", "$x")]
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .into();
        assert_eq!(
            static_errors(&c),
            [
                "environment.env.1A",
                "environment.env.OK",
                "environment.env.http_proxy",
                "agents[1].command",
                "agents[2].command",
                "agents[3].command"
            ]
        );
    }

    #[test]
    fn sizes() {
        assert_eq!(parse_size("512m"), Some(512 << 20));
        assert_eq!(parse_size("4G"), Some(4 << 30));
        assert_eq!(parse_size("1gb"), Some(1 << 30));
        for bad in ["", "m", "-1g", "1.5g", "99999999999999g", "4 g"] {
            assert_eq!(parse_size(bad), None, "{bad}");
        }
    }
}
