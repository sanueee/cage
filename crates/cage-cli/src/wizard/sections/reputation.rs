//! IP reputation provider and its key.

use cage_core::{Config, Secret, SecretRef, config::Provider, secret::keychain_supported};

use super::proxy::{ask_env, ask_file, keychain_name};
use crate::{
    ui,
    wizard::{Wizard, prompt, secrets::key_entry, summary::source_name},
};

pub fn edit(cfg: &mut Config, wiz: &mut Wizard) -> anyhow::Result<bool> {
    let providers = [
        (Provider::None, "do not check", "cage shows only the external IP"),
        (Provider::IpapiIs, "ipapi.is", "shows risks only with a key"),
        (Provider::ProxycheckIo, "proxycheck.io", "works without a key, but allows fewer requests"),
        (Provider::IpQualityScore, "ipqualityscore", "needs a key from ipqualityscore.com"),
    ];
    let start = providers.iter().position(|p| p.0 == cfg.reputation.provider).unwrap_or(0);
    let options: Vec<_> = providers.iter().map(|(p, name, about)| (*p, (*name).into(), (*about).into())).collect();
    while let Some(provider) = prompt::choose("Who rates the IP of the proxy?", options.clone(), start)? {
        let key = if provider == Provider::None {
            Some(SecretRef::None)
        } else {
            let same = provider == cfg.reputation.provider;
            let current = if same { cfg.reputation.api_key.clone() } else { SecretRef::None };
            ask_key(&current, provider == Provider::IpQualityScore, cfg, wiz)?
        };
        if let Some(key) = key {
            cfg.reputation.provider = provider;
            cfg.reputation.api_key = key;
            return Ok(true);
        }
    }
    Ok(false)
}

#[derive(Clone, Copy, PartialEq)]
enum KeyAnswer {
    Keep,
    New,
    Without,
}

fn ask_key(current: &SecretRef, required: bool, cfg: &Config, wiz: &mut Wizard) -> anyhow::Result<Option<SecretRef>> {
    let mut options = Vec::new();
    if !current.is_none() {
        options.push((KeyAnswer::Keep, "keep the current one".to_owned(), source_name(current)));
    }
    let about = if keychain_supported() { keychain_name() } else { "give a file or an environment variable" };
    options.push((KeyAnswer::New, "set a key".into(), about.into()));
    if !required {
        options.push((KeyAnswer::Without, "without a key".into(), String::new()));
    }
    while let Some(answer) = prompt::choose("API key:", options.clone(), 0)? {
        let key = match answer {
            KeyAnswer::Keep => Some(current.clone()),
            KeyAnswer::Without => Some(SecretRef::None),
            KeyAnswer::New if keychain_supported() => {
                prompt::secret("Key:", "the input is hidden; the key stays on this computer")?
                    .map(|k| Secret::new(k.expose().trim()))
                    .filter(|k| !k.is_empty())
                    .map(|k| wiz.pending.put(key_entry(wiz.profile), k))
            }
            KeyAnswer::New => ask_reference(current, cfg, wiz)?,
        };
        if key.is_some() {
            return Ok(key);
        }
    }
    Ok(None)
}

/// Where there is no keychain, the config can only point to the key.
fn ask_reference(current: &SecretRef, cfg: &Config, wiz: &Wizard) -> anyhow::Result<Option<SecretRef>> {
    let places = vec![
        (false, "file".into(), "the file contains only the key".into()),
        (true, "environment variable".into(), "cage reads it at startup".into()),
    ];
    let start = usize::from(matches!(current, SecretRef::Env(_)));
    let source = match prompt::choose("Where is the key?", places, start)? {
        None => None,
        Some(false) => ask_file("File with the key:", current, cfg, wiz)?,
        Some(true) => ask_env(current, "CAGE_REPUTATION_KEY", "Do not type the key itself here")?,
    };
    if let Some(Err(e)) = source.as_ref().map(SecretRef::read) {
        ui::warn(format!("{e}. Fix this before cage start"));
    }
    Ok(source)
}
