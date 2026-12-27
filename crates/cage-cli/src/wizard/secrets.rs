//! Secrets entered in the wizard. They wait in memory until the profile is
//! saved, so leaving the wizard has no side effects.

use std::{collections::BTreeMap, path::PathBuf};

use anyhow::Context;
use cage_core::{
    Config, Paths, ProfileName, Secret, SecretRef,
    proxy::{ProxyList, parse_list},
    secret::{SecretError, keychain_delete, keychain_supported, keychain_write},
    store::{self, write_private},
};

use super::text::plural;

#[derive(Default)]
pub struct Pending {
    keychain: BTreeMap<String, Secret>,
    /// Create the commented proxy list at the default place.
    pub proxy_template: bool,
}

pub const PROXY_TEMPLATE: &str = "\
# Список SOCKS5-прокси для cage, по одному в строке. Пустые строки и строки с # пропускаются.
# Подходят форматы:
#   socks5://логин:пароль@адрес:порт#название
#   логин:пароль@адрес:порт
#   адрес:порт:логин:пароль
#   адрес:порт
# Файл остаётся на этом компьютере, контейнер его не видит.
";

/// Names of the entries the wizard itself creates for a profile.
pub fn proxy_entry(p: &ProfileName) -> String {
    format!("proxies-{p}")
}

pub fn key_entry(p: &ProfileName) -> String {
    format!("reputation-{p}")
}

pub fn refers(cfg: &Config, name: &str) -> bool {
    [&cfg.proxy.source, &cfg.reputation.api_key].iter().any(|r| matches!(r, SecretRef::Keychain(n) if n == name))
}

impl Pending {
    pub fn put(&mut self, name: String, value: Secret) -> SecretRef {
        self.keychain.insert(name.clone(), value);
        SecretRef::Keychain(name)
    }

    /// Everything [`Self::commit`] would store, for the final confirmation.
    /// Answers the user changed their mind about are not in it.
    pub fn planned(&self, cfg: &Config, paths: &Paths) -> Vec<String> {
        let entries = self.used(cfg).map(|(name, _)| format!("запись {name} в системном хранилище"));
        entries.chain(self.new_file(cfg, paths).map(|f| format!("новый файл {}", f.display()))).collect()
    }

    fn used(&self, cfg: &Config) -> impl Iterator<Item = (&String, &Secret)> {
        self.keychain.iter().filter(|(name, _)| refers(cfg, name))
    }

    fn new_file(&self, cfg: &Config, paths: &Paths) -> Option<PathBuf> {
        let file = paths.default_proxy_file();
        let wanted = self.proxy_template && cfg.proxy.source.file_path().as_ref() == Some(&file);
        (wanted && !file.exists()).then_some(file)
    }

    /// Reads a secret, preferring the value that is not stored yet.
    pub fn read(&self, source: &SecretRef) -> Result<Option<Secret>, SecretError> {
        match source {
            SecretRef::Keychain(name) if self.keychain.contains_key(name) => Ok(self.keychain.get(name).cloned()),
            _ => source.read(),
        }
    }

    /// Stores what the final config refers to. Returns the created proxy list
    /// file, if any.
    pub fn commit(&self, cfg: &Config, paths: &Paths) -> anyhow::Result<Option<PathBuf>> {
        for (name, value) in self.used(cfg) {
            keychain_write(name, value)?;
        }
        let Some(file) = self.new_file(cfg, paths) else { return Ok(None) };
        write_private(&file, PROXY_TEMPLATE.as_bytes())
            .with_context(|| format!("не удалось создать {}", file.display()))?;
        Ok(Some(file))
    }
}

/// The profile's own keychain entries that neither `current` nor any other
/// profile uses. Empty when some profile cannot be read: it might use them.
pub fn unused_entries(paths: &Paths, profile: &ProfileName, current: Option<&Config>) -> Vec<String> {
    let others = store::list_profiles(paths).and_then(|all| {
        all.iter().filter(|p| *p != profile).map(|p| store::load(&paths.profile_file(p))).collect::<Result<Vec<_>, _>>()
    });
    others
        .map(|mut all| {
            all.extend(current.cloned());
            orphans(profile, &all)
        })
        .unwrap_or_default()
}

fn orphans(profile: &ProfileName, used_by: &[Config]) -> Vec<String> {
    [proxy_entry(profile), key_entry(profile)]
        .into_iter()
        .filter(|name| !used_by.iter().any(|c| refers(c, name)))
        .collect()
}

/// Deletes entries where the OS has a keychain; elsewhere there are none.
pub fn delete_entries(names: &[String]) -> Result<(), SecretError> {
    if keychain_supported() { names.iter().try_for_each(|n| keychain_delete(n)) } else { Ok(()) }
}

/// Recognised proxies and one message per bad line, never the content.
pub fn list_report(list: &ProxyList) -> (String, Vec<String>) {
    let bad = list.errors.iter().map(|(line, why)| format!("строка {line}: {why}")).collect();
    (format!("распознано: {}", plural(list.proxies.len(), ["прокси", "прокси", "прокси"])), bad)
}

/// Raw lines of a stored list with the text that is safe to show for each.
pub fn list_lines(text: &str) -> Vec<(Secret, String)> {
    text.lines()
        .filter_map(|line| {
            let shown = parse_list(line).proxies.first()?.to_string();
            Some((Secret::new(line.trim()), shown))
        })
        .collect()
}

pub fn join_lines(lines: &[(Secret, String)]) -> Secret {
    Secret::new(lines.iter().map(|(raw, _)| raw.expose()).collect::<Vec<_>>().join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_has_only_comments() {
        let list = parse_list(PROXY_TEMPLATE);
        assert!(list.proxies.is_empty() && list.errors.is_empty());
    }

    #[test]
    fn reports_never_quote_the_list() {
        let text = "bob:hunter2@h.net:1080\n\n# x\nhunter2 garbage\nhttp://bob:hunter2@h:1\n";
        let (summary, bad) = list_report(&parse_list(text));
        assert_eq!(summary, "распознано: 1 прокси");
        assert_eq!(bad.len(), 2);
        assert!(bad[0].starts_with("строка 4:") && bad[1].starts_with("строка 5:"), "{bad:?}");
        assert!(!format!("{summary}{bad:?}").contains("hunter2"));
        let lines = list_lines(text);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].1, "h.net:1080");
        assert_eq!(join_lines(&lines).expose(), "bob:hunter2@h.net:1080");
    }

    #[test]
    fn only_the_answers_in_use_are_written() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        let mut pending = Pending { proxy_template: true, ..Pending::default() };
        let mut cfg = Config::default();
        cfg.proxy.source = SecretRef::Env("P".into());
        assert_eq!(pending.commit(&cfg, &paths).unwrap(), None);
        assert!(!paths.default_proxy_file().exists());

        cfg.proxy.source = SecretRef::File(paths.default_proxy_file());
        assert_eq!(pending.planned(&cfg, &paths).len(), 1);
        assert_eq!(pending.commit(&cfg, &paths).unwrap(), Some(paths.default_proxy_file()));
        assert!(pending.planned(&cfg, &paths).is_empty());
        std::fs::write(paths.default_proxy_file(), "mine").unwrap();
        assert_eq!(pending.commit(&cfg, &paths).unwrap(), None);
        assert_eq!(std::fs::read_to_string(paths.default_proxy_file()).unwrap(), "mine");

        let stored = pending.put("proxies-x".into(), Secret::new("v"));
        assert_eq!(pending.read(&stored).unwrap().unwrap().expose(), "v");
    }

    #[test]
    fn shared_entries_are_not_orphans() {
        let work: ProfileName = "work".parse().unwrap();
        let mut other = Config::default();
        other.proxy.source = SecretRef::Keychain("proxies-work".into());
        assert_eq!(orphans(&work, &[other]), ["reputation-work"]);
        assert_eq!(orphans(&work, &[]).len(), 2);
    }
}
