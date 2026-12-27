//! IP reputation provider and its key.

use cage_core::{
    Config, Secret, SecretRef,
    config::{Provider, Reputation},
    secret::keychain_supported,
};

use super::proxy::{ask_env, ask_file, keychain_name};
use crate::{
    ui,
    wizard::{
        Wizard, check_draft, prompt,
        secrets::key_entry,
        summary::{provider_name, source_name},
    },
};

const SERVICES: [(Provider, &str); 5] = [
    (Provider::None, "cage shows only the external IP"),
    (Provider::CleanIp, "score and grade, needs a free key from cleanip.io"),
    (Provider::IpapiIs, "shows risks only with a key"),
    (Provider::ProxycheckIo, "works without a key, but allows fewer requests"),
    (Provider::IpQualityScore, "needs a key from ipqualityscore.com"),
];

pub fn edit(cfg: &mut Config, wiz: &mut Wizard) -> anyhow::Result<bool> {
    let position = |provider| SERVICES.iter().position(|s| s.0 == provider).unwrap_or(0);
    let options = SERVICES.map(|(p, about)| (p, provider_name(p).to_owned(), about.to_owned())).to_vec();
    let mut start = position(cfg.reputation.provider);
    while let Some(provider) = prompt::choose("Who rates the IP of the proxy?", options.clone(), start)? {
        // Esc in the questions about the key returns to the same line.
        start = position(provider);
        let key = if provider == Provider::None {
            Some(SecretRef::None)
        } else if provider == cfg.reputation.provider && !cfg.reputation.api_key.is_none() {
            change_key(provider, cfg, wiz)?
        } else {
            new_key(provider, &SecretRef::None, cfg, wiz)?
        };
        if let Some(api_key) = key {
            cfg.reputation = Reputation { provider, api_key };
            return Ok(true);
        }
    }
    Ok(false)
}

/// Asks the rules that saving applies.
fn works_without_key(provider: Provider, cfg: &Config) -> bool {
    let without = Reputation { provider, api_key: SecretRef::None };
    check_draft(cfg, "reputation.api_key", |c| c.reputation = without).is_ok()
}

#[derive(Clone, Copy, PartialEq)]
enum KeyAnswer {
    Keep,
    New,
    Without,
}

/// The service stays the same and its key is already saved.
fn change_key(provider: Provider, cfg: &Config, wiz: &mut Wizard) -> anyhow::Result<Option<SecretRef>> {
    let current = &cfg.reputation.api_key;
    let mut options = vec![
        (KeyAnswer::Keep, "keep the current one".to_owned(), source_name(current)),
        (KeyAnswer::New, "set a new one".into(), String::new()),
    ];
    if works_without_key(provider, cfg) {
        options.push((KeyAnswer::Without, "without a key".into(), String::new()));
    }
    while let Some(answer) = prompt::choose("API key:", options.clone(), 0)? {
        let key = match answer {
            KeyAnswer::Keep => Some(current.clone()),
            KeyAnswer::Without => Some(SecretRef::None),
            KeyAnswer::New => new_key(provider, current, cfg, wiz)?,
        };
        if key.is_some() {
            return Ok(key);
        }
    }
    Ok(None)
}

/// `current` is the key to replace.
fn new_key(
    provider: Provider,
    current: &SecretRef,
    cfg: &Config,
    wiz: &mut Wizard,
) -> anyhow::Result<Option<SecretRef>> {
    // The menu for replacing a key has its own line for going without one.
    let optional = current.is_none() && works_without_key(provider, cfg);
    if !keychain_supported() {
        return ask_reference(current, optional, cfg, wiz);
    }
    let site = if provider == Provider::IpQualityScore { "ipqualityscore.com" } else { provider_name(provider) };
    let place = keychain_name();
    let mut help = format!(
        "get the key at {site}, in your account. The input is hidden, the key stays on this computer, in {place}"
    );
    if optional {
        help += ". Leave it empty to go without a key";
    }
    let check = move |input: &str| match parse_key(input)? {
        None if !optional => Err("the key is empty: paste it, or press Esc to go back".into()),
        _ => Ok(()),
    };
    let Some(input) = prompt::secret("API key:", &help, check)? else { return Ok(None) };
    let key = parse_key(input.expose()).map_err(anyhow::Error::msg)?;
    Ok(Some(key.map_or(SecretRef::None, |key| wiz.pending.put(key_entry(wiz.profile), key))))
}

/// `Ok(None)` for an empty answer. The key is sent in an HTTP header, and the
/// check before a session refuses the same characters.
fn parse_key(input: &str) -> Result<Option<Secret>, String> {
    // A pasted key often comes with spaces or a line break around it.
    let key = input.trim();
    if !key.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("this key cannot be used: it has spaces or unusual characters inside".into());
    }
    Ok((!key.is_empty()).then(|| Secret::new(key)))
}

#[derive(Clone, Copy)]
enum Place {
    File,
    Env,
    Nowhere,
}

/// Where there is no keychain, the config can only point to the key.
fn ask_reference(current: &SecretRef, optional: bool, cfg: &Config, wiz: &Wizard) -> anyhow::Result<Option<SecretRef>> {
    let mut places = vec![
        (Place::File, "file".into(), "the file contains only the key".into()),
        (Place::Env, "environment variable".into(), "cage reads it at startup".into()),
    ];
    if optional {
        places.push((Place::Nowhere, "without a key".into(), String::new()));
    }
    let start = usize::from(matches!(current, SecretRef::Env(_)));
    let source = match prompt::choose("Where is the key?", places, start)? {
        None => None,
        Some(Place::File) => ask_file("File with the key:", current, cfg, wiz)?,
        Some(Place::Env) => ask_env(current, "CAGE_REPUTATION_KEY", "Do not type the key itself here")?,
        Some(Place::Nowhere) => Some(SecretRef::None),
    };
    if let Some(Err(e)) = source.as_ref().map(SecretRef::read) {
        ui::warn(format!("{e}. Fix this before cage start"));
    }
    Ok(source)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pasted_keys() {
        let key = |input: &str| parse_key(input).map(|k| k.map(|k| k.expose().to_owned()));
        assert_eq!(key(" \tcip_a1B2\r\n"), Ok(Some("cip_a1B2".into())));
        for empty in ["", " \n"] {
            assert_eq!(key(empty), Ok(None));
        }
        for bad in ["hunter2 cip_a1", "hunter2\ncip_a1", "hunter2\u{200b}", "\u{430}hunter2", "hunter2\u{1b}[A"] {
            let why = key(bad).unwrap_err();
            assert!(!why.contains("hunter2"));
        }
    }

    #[test]
    fn a_missing_key_is_accepted_only_where_saving_accepts_it() {
        let optional = SERVICES.map(|(provider, _)| works_without_key(provider, &Config::default()));
        assert_eq!(optional, [true, false, true, true, false]);
    }
}
