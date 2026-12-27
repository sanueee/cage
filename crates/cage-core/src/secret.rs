//! Host-side secrets: a redacting wrapper and references that point to where a
//! secret lives, so the config file itself never has to contain one.

use std::{fmt, fs, path::PathBuf, str::FromStr};

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

/// A string that never shows up in `Debug`, logs or error messages.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(Zeroizing<String>);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(Zeroizing::new(value.into()))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

/// Where a secret is stored. Text form: `none`, `keychain:NAME`, `env:VAR`,
/// `file:PATH`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum SecretRef {
    #[default]
    None,
    /// macOS Keychain or Windows Credential Manager.
    Keychain(String),
    Env(String),
    File(PathBuf),
}

#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    #[error("неизвестный источник секрета: нужен none, keychain:ИМЯ, env:ПЕРЕМЕННАЯ или file:ПУТЬ")]
    BadRef,
    #[error("переменная окружения {0} не задана")]
    EnvMissing(String),
    #[error("не удалось прочитать {path}: {source}")]
    File { path: PathBuf, source: std::io::Error },
    #[error("в системном хранилище нет записи `{0}`")]
    KeychainMissing(String),
    #[error("системное хранилище паролей: {0}")]
    Keychain(String),
    #[error("секрет не помещается в Windows Credential Manager (лимит 2560 байт), используй источник file:")]
    KeychainTooLong,
    #[error("на этой ОС системное хранилище не поддерживается, используй источник file: или env:")]
    KeychainUnsupported,
}

impl FromStr for SecretRef {
    type Err = SecretError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        if s.is_empty() || s == "none" {
            return Ok(Self::None);
        }
        match s.split_once(':') {
            Some((_, "")) | None => Err(SecretError::BadRef),
            Some(("keychain", name)) => Ok(Self::Keychain(name.into())),
            Some(("env", var)) => Ok(Self::Env(var.into())),
            Some(("file", path)) => Ok(Self::File(path.into())),
            // The value is not echoed: it may be a secret pasted by mistake.
            Some(_) => Err(SecretError::BadRef),
        }
    }
}

impl TryFrom<String> for SecretRef {
    type Error = SecretError;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        s.parse()
    }
}

impl From<SecretRef> for String {
    fn from(r: SecretRef) -> Self {
        r.to_string()
    }
}

impl fmt::Display for SecretRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::None => f.write_str("none"),
            Self::Keychain(n) => write!(f, "keychain:{n}"),
            Self::Env(v) => write!(f, "env:{v}"),
            Self::File(p) => write!(f, "file:{}", p.display()),
        }
    }
}

impl SecretRef {
    pub fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    /// Absolute path of a `file:` reference with `~` expanded.
    pub fn file_path(&self) -> Option<PathBuf> {
        match self {
            Self::File(p) => Some(crate::paths::expand_home(p)),
            _ => None,
        }
    }

    /// Reads the secret; `Ok(None)` for [`SecretRef::None`].
    pub fn read(&self) -> Result<Option<Secret>, SecretError> {
        match self {
            Self::None => Ok(None),
            Self::Env(var) => {
                std::env::var(var).map(|v| Some(Secret::new(v))).map_err(|_| SecretError::EnvMissing(var.clone()))
            }
            Self::File(p) => {
                let path = crate::paths::expand_home(p);
                match fs::read_to_string(&path) {
                    Ok(text) => Ok(Some(Secret::new(text))),
                    Err(source) => Err(SecretError::File { path, source }),
                }
            }
            Self::Keychain(name) => keychain::read(name).map(Some),
        }
    }
}

pub use keychain::{delete as keychain_delete, supported as keychain_supported, write as keychain_write};

#[cfg(any(target_os = "macos", windows))]
mod keychain {
    use super::{Secret, SecretError};

    const SERVICE: &str = "cage";

    pub fn supported() -> bool {
        true
    }

    fn entry(name: &str) -> Result<keyring::Entry, SecretError> {
        keyring::Entry::new(SERVICE, name).map_err(|e| convert(e, name))
    }

    fn convert(e: keyring::Error, name: &str) -> SecretError {
        match e {
            keyring::Error::NoEntry => SecretError::KeychainMissing(name.into()),
            keyring::Error::TooLong(..) => SecretError::KeychainTooLong,
            // `BadEncoding` carries the raw bytes, so only the kind is shown.
            keyring::Error::BadEncoding(_) => SecretError::Keychain("запись повреждена".into()),
            other => SecretError::Keychain(other.to_string()),
        }
    }

    pub fn read(name: &str) -> Result<Secret, SecretError> {
        entry(name)?.get_password().map(Secret::new).map_err(|e| convert(e, name))
    }

    pub fn write(name: &str, value: &Secret) -> Result<(), SecretError> {
        entry(name)?.set_password(value.expose()).map_err(|e| convert(e, name))
    }

    pub fn delete(name: &str) -> Result<(), SecretError> {
        match entry(name)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(convert(e, name)),
        }
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod keychain {
    use super::{Secret, SecretError};

    pub fn supported() -> bool {
        false
    }

    pub fn read(_: &str) -> Result<Secret, SecretError> {
        Err(SecretError::KeychainUnsupported)
    }

    pub fn write(_: &str, _: &Secret) -> Result<(), SecretError> {
        Err(SecretError::KeychainUnsupported)
    }

    pub fn delete(_: &str) -> Result<(), SecretError> {
        Err(SecretError::KeychainUnsupported)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_never_leaks() {
        assert_eq!(format!("{:?}", Secret::new("hunter2")), "Secret(***)");
    }

    #[test]
    fn refs_round_trip() {
        for s in ["none", "keychain:proxies", "env:CAGE_PROXIES", "file:/etc/p.txt"] {
            assert_eq!(s.parse::<SecretRef>().unwrap().to_string(), s);
        }
        assert_eq!("file:C:\\x\\p.txt".parse::<SecretRef>().unwrap(), SecretRef::File("C:\\x\\p.txt".into()));
    }

    #[test]
    fn pasted_secret_is_not_echoed() {
        for s in ["socks5://bob:hunter2@h:1", "hunter2", "env:"] {
            let msg = s.parse::<SecretRef>().unwrap_err().to_string();
            assert!(!msg.contains("hunter2"), "{msg}");
        }
    }
}
