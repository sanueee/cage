//! Loading and saving profiles. Saving edits the existing document in place,
//! so comments and formatting the user added by hand are kept.

use std::{
    fs, io,
    ops::Range,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use toml_edit::{DocumentMut, Item, Table};

use crate::{
    config::{CONFIG_VERSION, Config},
    paths::{Paths, ProfileName},
};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("profile not found: {0}")]
    NotFound(PathBuf),
    #[error("{path}: {source}")]
    Io { path: PathBuf, source: io::Error },
    #[error("error in {path}:\n{message}")]
    Parse { path: PathBuf, message: String },
    #[error("{path}: config version is {found}, this build of cage understands {CONFIG_VERSION}")]
    Version { path: PathBuf, found: u32 },
}

pub fn load(path: &Path) -> Result<Config, StoreError> {
    let text = fs::read_to_string(path).map_err(|source| match source.kind() {
        io::ErrorKind::NotFound => StoreError::NotFound(path.into()),
        _ => StoreError::Io { path: path.into(), source },
    })?;
    let cfg: Config = toml::from_str(&text)
        .map_err(|e| StoreError::Parse { path: path.into(), message: describe(&text, e.message(), e.span()) })?;
    if cfg.version != CONFIG_VERSION {
        return Err(StoreError::Version { path: path.into(), found: cfg.version });
    }
    Ok(cfg)
}

pub fn save(path: &Path, cfg: &Config) -> Result<(), StoreError> {
    let text = match fs::read_to_string(path) {
        Ok(old) => update(&old, cfg)
            .map_err(|e| StoreError::Parse { path: path.into(), message: describe(&old, e.message(), e.span()) })?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => render_new(cfg),
        Err(source) => return Err(StoreError::Io { path: path.into(), source }),
    };
    write_private(path, text.as_bytes()).map_err(|source| StoreError::Io { path: path.into(), source })
}

/// The parser would quote the whole line, but its value may be an API key
/// written into the config by mistake. The line number and the key are enough
/// to find the place.
fn describe(text: &str, message: &str, span: Option<Range<usize>>) -> String {
    let message = message.trim();
    let Some(span) = span else { return message.into() };
    let before = &text.as_bytes()[..span.start.min(text.len())];
    let line = before.iter().filter(|b| **b == b'\n').count();
    let key = text.lines().nth(line).and_then(|l| l.split_once('=')).map(|(key, _)| format!(", {}", key.trim()));
    format!("line {}{}: {message}", line + 1, key.unwrap_or_default())
}

/// Atomic write; on Unix the file is readable by the owner only.
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let dir = path.parent().ok_or_else(|| io::Error::other("path has no parent"))?;
    fs::create_dir_all(dir)?;
    // tempfile creates the file with mode 0600.
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

fn to_document(cfg: &Config) -> DocumentMut {
    let text = toml::to_string_pretty(cfg).expect("config is always representable as TOML");
    text.parse().expect("serialised TOML parses back")
}

/// A complete, commented config for a new profile.
pub fn render_new(cfg: &Config) -> String {
    let mut doc = to_document(cfg);
    for (name, comment) in SECTION_COMMENTS {
        let prefix = format!("\n{}", comment.lines().map(|l| format!("# {l}\n")).collect::<String>());
        match doc.get_mut(name) {
            Some(Item::Table(t)) => t.decor_mut().set_prefix(prefix),
            Some(Item::ArrayOfTables(a)) => {
                if let Some(first) = a.get_mut(0) {
                    first.decor_mut().set_prefix(prefix);
                }
            }
            _ => {}
        }
    }
    format!("# A cage profile. Edit it by hand or with `cage configure`.\n\n{doc}")
}

const SECTION_COMMENTS: &[(&str, &str)] = &[
    (
        "container",
        "The non-root user and the host name (user@hostname in the prompt), the starting folder and the shell.",
    ),
    (
        "environment",
        "What the image contains. Everything in this section is built into the image and survives a restart.\n\
         modules: git, gh, node, python, rust, go, chromium, pdf.\n\
         After a change the image needs `cage build` (start offers it on its own).",
    ),
    (
        "mounts",
        "Host folders that the container can see. It has no access to anything else.\nmode: ro (read-only) or rw.",
    ),
    ("volumes", "Docker volume for the home folder: sessions, logins, caches.\nEmpty name: cage-<profile>-home."),
    (
        "routing",
        "Routes. default: proxy or direct. An exact rule beats a mask, a longer mask beats a shorter one.\n\
         *.example.com does not include example.com itself.",
    ),
    (
        "network",
        "isolation = \"strict\": the container has no way out except through the bridge.\n\
         isolation = \"soft\": programs that ignore HTTP_PROXY bypass the bridge.\n\
         Port 0: a free port is picked for every session.",
    ),
    (
        "proxy",
        "Where the SOCKS5 list comes from: none, keychain:NAME, env:VARIABLE, file:PATH.\n\
         The list itself stays on the host.",
    ),
    (
        "reputation",
        "IP reputation check. provider: none, cleanip.io, ipapi.is, proxycheck.io, ipqualityscore.\n\
         cleanip.io and ipqualityscore need a key.",
    ),
    ("clipboard", "Clipboard bridge: images only, read-only."),
    ("security", "Container restrictions. Loosen them only if you understand the consequences."),
    ("resources", "Limits. Sizes: 512m, 4g."),
    ("git", "per_repo_tokens: a separate fine-grained PAT for every repository."),
    (
        "agents",
        "Commands that run only after the network check.\n\
         mode = \"wrap\": the check runs on its own. mode = \"block\": run-agent or the alias is needed.",
    ),
];

/// Applies `cfg` to an existing document, touching only values that differ.
fn update(old: &str, cfg: &Config) -> Result<String, toml_edit::TomlError> {
    let mut doc: DocumentMut = old.parse()?;
    let new = to_document(cfg);
    let defaults = to_document(&Config::default());
    merge(doc.as_table_mut(), new.as_table(), Some(defaults.as_table()));
    Ok(doc.to_string())
}

fn merge(dst: &mut Table, src: &Table, defaults: Option<&Table>) {
    let gone: Vec<String> = dst.iter().map(|(k, _)| k.to_owned()).filter(|k| !src.contains_key(k)).collect();
    for key in gone {
        dst.remove(&key);
    }
    for (key, new) in src {
        let default = defaults.and_then(|d| d.get(key));
        match (dst.get_mut(key), new) {
            // A key the user left out keeps following the default.
            (None, _) if default.is_some_and(|d| same(d, new)) => {}
            (None, _) => {
                dst.insert(key, new.clone());
            }
            (Some(old), _) if same(old, new) => {}
            // `[[mounts]]` that became empty: a plain `mounts = []` would lose
            // the section comment and its place, so the key goes away.
            (Some(Item::ArrayOfTables(_)), Item::Value(_)) if default.is_some_and(|d| same(d, new)) => {
                dst.remove(key);
            }
            (Some(Item::Table(old)), Item::Table(new)) => merge(old, new, default.and_then(Item::as_table)),
            (Some(Item::ArrayOfTables(old)), Item::ArrayOfTables(new)) if old.len() == new.len() => {
                for (o, n) in old.iter_mut().zip(new) {
                    merge(o, n, None);
                }
            }
            (Some(Item::Value(old)), Item::Value(new)) => {
                let decor = old.decor().clone();
                *old = new.clone();
                *old.decor_mut() = decor;
            }
            (Some(old), _) => *old = new.clone(),
        }
    }
}

/// Compares meaning, not formatting.
fn same(a: &Item, b: &Item) -> bool {
    fn value(item: &Item) -> Option<toml::Value> {
        let mut doc = DocumentMut::new();
        doc.insert("x", item.clone());
        toml::from_str::<toml::Table>(&doc.to_string()).ok()?.remove("x")
    }
    match (value(a), value(b)) {
        (Some(a), Some(b)) => a == b,
        (None, None) => true,
        _ => false,
    }
}

/// Program-wide preferences, separate from profiles.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// Profile used when `--profile` is not given.
    pub default_profile: Option<String>,
    /// Name of a colour theme, see `cage theme`.
    pub theme: Option<String>,
}

impl Settings {
    pub fn load(paths: &Paths) -> Result<Self, StoreError> {
        let path = paths.settings_file();
        match fs::read_to_string(&path) {
            Ok(t) => toml::from_str(&t).map_err(|e| StoreError::Parse { path, message: e.to_string() }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(source) => Err(StoreError::Io { path, source }),
        }
    }

    /// Changes one preference and keeps the others.
    pub fn update(paths: &Paths, change: impl FnOnce(&mut Self)) -> Result<(), StoreError> {
        let mut settings = Self::load(paths)?;
        change(&mut settings);
        let path = paths.settings_file();
        let text = toml::to_string_pretty(&settings).expect("settings are representable as TOML");
        write_private(&path, text.as_bytes()).map_err(|source| StoreError::Io { path, source })
    }
}

/// Names of saved profiles, sorted. Files with invalid names are ignored.
pub fn list_profiles(paths: &Paths) -> Result<Vec<ProfileName>, StoreError> {
    let dir = paths.profiles_dir();
    let entries = match fs::read_dir(&dir) {
        Ok(e) => e,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => return Err(StoreError::Io { path: dir, source }),
    };
    let mut names: Vec<ProfileName> = entries
        .filter_map(|e| {
            let path = e.ok()?.path();
            (path.extension()? == "toml").then(|| path.file_stem()?.to_str()?.parse().ok())?
        })
        .collect();
    names.sort();
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Agent, AgentMode, Module, Mount, MountMode};

    fn sample() -> Config {
        let mut c = Config::default();
        c.environment.modules = vec![Module::Node, Module::Git];
        c.environment.env.insert("FOO".into(), "a \"b\"".into());
        c.mounts.push(Mount { host: "~/work".into(), container: "/home/dev/work".into(), mode: MountMode::Rw });
        c.agents.push(Agent { command: "claude".into(), mode: AgentMode::Block, alias: Some("ai".into()) });
        c
    }

    #[test]
    fn new_file_round_trips_and_is_commented() {
        for cfg in [Config::default(), sample()] {
            let text = render_new(&cfg);
            assert_eq!(toml::from_str::<Config>(&text).unwrap(), cfg, "{text}");
            assert!(text.contains("\n# Routes."), "{text}");
        }
    }

    #[test]
    fn empty_file_is_the_default_config() {
        assert_eq!(toml::from_str::<Config>("").unwrap(), Config::default());
    }

    #[test]
    fn errors_name_the_place_but_not_the_value() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.toml");
        for (line, place) in [
            ("api_key = \"hunter2\"", "line 3, api_key: "),
            ("api_kye = \"hunter2\"", "line 3, api_kye: "),
            ("api_key = \"hunter2", "line 3, api_key: "),
            ("hunter2", "line 3: "),
        ] {
            fs::write(&path, format!("version = 1\n[reputation]\n{line}\n")).unwrap();
            let text = load(&path).unwrap_err().to_string();
            assert!(text.contains(place), "{text}");
            assert!(!text.contains("hunter2"), "{text}");
        }
    }

    #[test]
    fn unknown_keys_are_rejected() {
        assert!(toml::from_str::<Config>("[security]\nread_onyl = false\n").is_err());
        assert!(toml::from_str::<Config>("[securty]\n").is_err());
    }

    #[test]
    fn update_keeps_comments_and_minimal_style() {
        let old = "# my notes\nversion = 1\n\n[routing]\ndefault = \"proxy\" # keep me\ndirect = [\n  \"a.com\", # home\n]\n\n[[mounts]]\nhost = \"/a\"\ncontainer = \"/b\" # b\n";
        let mut cfg: Config = toml::from_str(old).unwrap();
        cfg.routing.default = crate::Route::Direct;
        cfg.resources.cpus = 6.0;
        cfg.mounts[0].mode = MountMode::Rw;
        let new = update(old, &cfg).unwrap();
        assert_eq!(toml::from_str::<Config>(&new).unwrap(), cfg, "{new}");
        for kept in ["# my notes", "# keep me", "\"a.com\", # home", "# b"] {
            assert!(new.contains(kept), "{kept} lost in:\n{new}");
        }
        assert!(!new.contains("[security]"), "defaults must not be written out:\n{new}");
    }

    #[test]
    fn update_handles_added_and_removed_entries() {
        let old = render_new(&sample());
        let mut cfg = sample();
        cfg.mounts.clear();
        cfg.environment.env.clear();
        cfg.agents.push(Agent { command: "codex".into(), mode: AgentMode::Wrap, alias: None });
        let new = update(&old, &cfg).unwrap();
        assert_eq!(toml::from_str::<Config>(&new).unwrap(), cfg, "{new}");
        assert!(!new.contains("mounts"), "{new}");
    }

    #[test]
    fn save_load_and_list() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        let name: ProfileName = "work".parse().unwrap();
        assert!(matches!(load(&paths.profile_file(&name)), Err(StoreError::NotFound(_))));
        save(&paths.profile_file(&name), &sample()).unwrap();
        assert_eq!(load(&paths.profile_file(&name)).unwrap(), sample());
        fs::write(paths.profiles_dir().join("Bad Name.toml"), "").unwrap();
        assert_eq!(list_profiles(&paths).unwrap(), std::slice::from_ref(&name));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(paths.profile_file(&name)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }
}
