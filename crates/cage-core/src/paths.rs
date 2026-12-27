//! Locations of everything cage keeps on the host.

use std::{
    fmt,
    path::{Path, PathBuf},
    str::FromStr,
};

/// Lowercase letters, digits and `-`: valid as a file name, a Docker image
/// name and a compose project name at once.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ProfileName(String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "profile name: up to 32 characters, lowercase Latin letters, digits and hyphens, starting with a letter or a digit"
)]
pub struct BadProfileName;

impl FromStr for ProfileName {
    type Err = BadProfileName;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let ok = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
        let valid = s.len() <= 32
            && s.bytes().next().is_some_and(ok)
            && s.bytes().last().is_some_and(ok)
            && s.bytes().all(|b| ok(b) || b == b'-');
        if valid { Ok(Self(s.into())) } else { Err(BadProfileName) }
    }
}

impl Default for ProfileName {
    fn default() -> Self {
        Self("default".into())
    }
}

impl fmt::Display for ProfileName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl ProfileName {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Compose project name, also the prefix of images and volumes.
    pub fn project(&self) -> String {
        format!("cage-{}", self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    pub config_dir: PathBuf,
    pub state_dir: PathBuf,
}

impl Paths {
    /// Standard OS directories; `CAGE_HOME` overrides both (portable setups
    /// and tests). `None` when the OS reports no home directory.
    pub fn discover() -> Option<Self> {
        if let Some(root) = std::env::var_os("CAGE_HOME").filter(|v| !v.is_empty()) {
            return Some(Self::under(Path::new(&root)));
        }
        let dirs = directories::ProjectDirs::from("", "", "cage")?;
        Some(Self { config_dir: dirs.config_dir().into(), state_dir: dirs.data_local_dir().join("state") })
    }

    pub fn under(root: &Path) -> Self {
        Self { config_dir: root.join("config"), state_dir: root.join("state") }
    }

    pub fn profiles_dir(&self) -> PathBuf {
        self.config_dir.join("profiles")
    }

    pub fn profile_file(&self, p: &ProfileName) -> PathBuf {
        self.profiles_dir().join(format!("{p}.toml"))
    }

    pub fn settings_file(&self) -> PathBuf {
        self.config_dir.join("settings.toml")
    }

    /// Default place offered by the wizard for a plain-text proxy list.
    pub fn default_proxy_file(&self) -> PathBuf {
        self.config_dir.join("proxies.txt")
    }

    pub fn profile_state_dir(&self, p: &ProfileName) -> PathBuf {
        self.state_dir.join(p.as_str())
    }

    /// Docker build context generated from the profile.
    pub fn build_dir(&self, p: &ProfileName) -> PathBuf {
        self.profile_state_dir(p).join("build")
    }

    pub fn state_file(&self, p: &ProfileName) -> PathBuf {
        self.profile_state_dir(p).join("state.json")
    }

    pub fn session_file(&self, p: &ProfileName) -> PathBuf {
        self.profile_state_dir(p).join("session.json")
    }

    /// JSON lines written by the network bridge.
    pub fn log_file(&self, p: &ProfileName) -> PathBuf {
        self.profile_state_dir(p).join("bridge.jsonl")
    }
}

pub fn home_dir() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|d| d.home_dir().to_owned())
}

/// Expands a leading `~`, `~/` or `~\`.
pub fn expand_home(path: &Path) -> PathBuf {
    let Some(s) = path.to_str() else { return path.to_owned() };
    let rest = match s.strip_prefix('~') {
        Some("") => "",
        Some(r) if r.starts_with(['/', '\\']) => &r[1..],
        _ => return path.to_owned(),
    };
    match home_dir() {
        Some(home) if rest.is_empty() => home,
        Some(home) => home.join(rest),
        None => path.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_names() {
        for ok in ["default", "a", "work-2"] {
            assert!(ok.parse::<ProfileName>().is_ok(), "{ok}");
        }
        for bad in ["", "-a", "a-", "Work", "a b", "../x", "a_b", &"x".repeat(33)] {
            assert!(bad.parse::<ProfileName>().is_err(), "{bad}");
        }
    }

    #[test]
    fn expands_only_a_leading_tilde() {
        let home = home_dir().unwrap();
        assert_eq!(expand_home(Path::new("~")), home);
        assert_eq!(expand_home(Path::new("~/x")), home.join("x"));
        assert_eq!(expand_home(Path::new("~bob/x")), Path::new("~bob/x"));
        assert_eq!(expand_home(Path::new("/a/~/x")), Path::new("/a/~/x"));
    }
}
