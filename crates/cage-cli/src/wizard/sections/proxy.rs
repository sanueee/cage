//! Where the SOCKS5 list lives. The list itself never reaches the screen.

use std::path::Path;

use cage_core::{
    Config, Route, Secret, SecretRef, paths::expand_home, proxy::parse_list, secret::keychain_supported,
    validate::is_env_name,
};

use crate::{
    ui,
    wizard::{
        Wizard,
        paths::{check_secret_file, tidy_host},
        prompt::{self, ItemAction, ListPick},
        secrets::{join_lines, list_lines, list_report, proxy_entry},
    },
};

#[derive(Clone, Copy, PartialEq)]
enum Place {
    Keychain,
    OwnFile,
    CageFile,
    Env,
    Nowhere,
}

/// What the OS calls the store, so that the user can find the entry there.
pub fn keychain_name() -> &'static str {
    if cfg!(windows) { "Windows Credential Manager" } else { "macOS Keychain" }
}

pub fn edit(cfg: &mut Config, wiz: &mut Wizard) -> anyhow::Result<bool> {
    let cage_file = wiz.paths.default_proxy_file();
    let mut places = Vec::new();
    if keychain_supported() {
        let about = format!("{}, no file on disk", keychain_name());
        places.push((Place::Keychain, "system password store".to_owned(), about));
    }
    let about = if cage_file.exists() {
        "use the list that is already there"
    } else {
        "cage creates it, you write the proxies in yourself"
    };
    places.extend([
        (Place::OwnFile, "your own file".into(), "give the path to a ready list".into()),
        (Place::CageFile, "cage file".into(), about.into()),
        (Place::Env, "environment variable".into(), "cage reads it at startup".into()),
        (Place::Nowhere, "no proxy".into(), "all traffic goes directly, from your IP".into()),
    ]);
    let current = match &cfg.proxy.source {
        SecretRef::File(_) if cfg.proxy.source.file_path().as_ref() == Some(&cage_file) => Place::CageFile,
        SecretRef::File(_) => Place::OwnFile,
        SecretRef::Env(_) => Place::Env,
        // A new profile routes through a proxy that is not chosen yet.
        SecretRef::None if cfg.routing.default == Route::Direct => Place::Nowhere,
        SecretRef::Keychain(_) | SecretRef::None => Place::Keychain,
    };
    let start = places.iter().position(|p| p.0 == current).unwrap_or(0);

    while let Some(place) = prompt::choose("Where to keep the proxy list?", places.clone(), start)? {
        let source = match place {
            Place::Keychain => keychain(cfg, wiz)?,
            Place::OwnFile => ask_file("File with the list:", &cfg.proxy.source, cfg, wiz)?,
            Place::CageFile => {
                wiz.pending.proxy_template = true;
                let source = SecretRef::File(tidy_host(&cage_file.display().to_string()).into());
                match check_secret_file(cfg, wiz.paths, &source) {
                    Ok(()) => Some(source),
                    Err(why) => {
                        ui::fail(why);
                        None
                    }
                }
            }
            Place::Env => {
                let help = "Proxies in the value of the variable are separated by line breaks";
                ask_env(&cfg.proxy.source, "CAGE_PROXIES", help)?
            }
            Place::Nowhere => {
                if !cfg.routing.proxy.is_empty()
                    && prompt::confirm("The rules for the proxy route will not be needed. Delete them?", true)?
                        != Some(true)
                {
                    continue;
                }
                cfg.routing.default = Route::Direct;
                cfg.routing.proxy.clear();
                Some(SecretRef::None)
            }
        };
        if let Some(source) = source {
            show_source(wiz, &source);
            let r = &cfg.routing;
            if !source.is_none() && r.default == Route::Direct && r.proxy.is_empty() {
                ui::warn(
                    "for now all traffic goes directly: choose in the Routes section what to send through the proxy",
                );
            }
            cfg.proxy.source = source;
            return Ok(true);
        }
    }
    Ok(false)
}

/// Tries the source right away: a typo is cheaper to fix here than at start.
fn show_source(wiz: &Wizard, source: &SecretRef) {
    if let Some(file) = source.file_path().filter(|p| *p == wiz.paths.default_proxy_file() && !p.exists()) {
        prompt::say(&format!(
            "After saving, the file {} appears with hints inside. Write your proxies into it before cage start.",
            tidy_host(&file.display().to_string())
        ));
        return;
    }
    match wiz.pending.read(source) {
        Ok(None) => ui::note("no proxy is used"),
        Ok(Some(text)) => {
            let list = parse_list(text.expose());
            let (summary, bad) = list_report(&list);
            if list.proxies.is_empty() {
                ui::warn(summary)
            } else {
                ui::ok(summary)
            }
            for line in bad {
                ui::warn(line);
            }
        }
        Err(e) => ui::warn(format!("{e}. Fix this before cage start")),
    }
}

/// Asks for an existing file outside the folders the container sees.
pub fn ask_file(question: &str, current: &SecretRef, cfg: &Config, wiz: &Wizard) -> anyhow::Result<Option<SecretRef>> {
    let initial = match current {
        SecretRef::File(p) if current.file_path() != Some(wiz.paths.default_proxy_file()) => p.display().to_string(),
        _ => String::new(),
    };
    let check = |s: &str| {
        let path = expand_home(Path::new(s));
        if !path.is_absolute() {
            return Err("must be a full path or a path starting with ~".into());
        }
        if !path.is_file() {
            return Err("file not found".into());
        }
        check_secret_file(cfg, wiz.paths, &SecretRef::File(path))
    };
    let answer = prompt::path(question, &initial, true, check)?;
    Ok(answer.map(|s| SecretRef::File(tidy_host(&s).into())))
}

pub fn ask_env(current: &SecretRef, example: &str, help: &str) -> anyhow::Result<Option<SecretRef>> {
    let initial = match current {
        SecretRef::Env(v) => v.as_str(),
        _ => example,
    };
    let check = |s: &str| {
        if is_env_name(s) { Ok(()) } else { Err("must be the name of a variable, not its value".into()) }
    };
    Ok(prompt::text("Variable name:", initial, help, check)?.map(SecretRef::Env))
}

/// Windows keeps at most 2560 bytes of UTF-16 per entry.
fn fits_keychain(list: &Secret) -> bool {
    !cfg!(windows) || list.expose().encode_utf16().count() * 2 <= 2560
}

fn keychain(cfg: &Config, wiz: &mut Wizard) -> anyhow::Result<Option<SecretRef>> {
    let stored = match &cfg.proxy.source {
        SecretRef::Keychain(_) => wiz.pending.read(&cfg.proxy.source),
        _ => Ok(None),
    };
    let mut lines = match stored {
        Ok(text) => text.map(|t| list_lines(t.expose())).unwrap_or_default(),
        Err(e) => {
            ui::warn(format!("{e}. Enter the list again"));
            Vec::new()
        }
    };
    if lines.is_empty() {
        add_proxies(&mut lines)?;
    }
    loop {
        let shown: Vec<_> = lines.iter().map(|(_, s)| s.clone()).collect();
        match prompt::list_menu("Proxy list:", &shown, "Add")? {
            None => return Ok(None),
            Some(ListPick::Add) => add_proxies(&mut lines)?,
            Some(ListPick::Item(i)) => match prompt::item_action(&shown[i])? {
                Some(ItemAction::Edit) => {
                    let mut new = Vec::new();
                    add_proxies(&mut new)?;
                    if !new.is_empty() {
                        lines.splice(i..=i, new);
                    }
                }
                Some(ItemAction::Remove) => drop(lines.remove(i)),
                None => {}
            },
            Some(ListPick::Done) if lines.is_empty() => {
                ui::warn("the list is empty: add at least one proxy, or press Esc and choose another source");
            }
            Some(ListPick::Done) => {
                let list = join_lines(&lines);
                if fits_keychain(&list) {
                    return Ok(Some(wiz.pending.put(proxy_entry(wiz.profile), list)));
                }
                ui::fail("the list does not fit into Windows Credential Manager: remove some proxies or choose a file");
            }
        }
    }
}

/// A terminal with bracketed paste delivers a whole list as one answer, the
/// others send it line by line; both end up here.
fn add_proxies(lines: &mut Vec<(Secret, String)>) -> anyhow::Result<()> {
    prompt::say(
        "Paste the proxies one per line, the input is masked with asterisks. Formats: \
         socks5://user:password@host:port#name, host:port:user:password, host:port.",
    );
    while let Some(input) = prompt::secret("Proxy:", "Enter on an empty line ends the input", |_| Ok(()))? {
        if input.expose().trim().is_empty() {
            break;
        }
        for (raw, shown) in list_lines(input.expose()) {
            if lines.iter().any(|(old, _)| *old == raw) {
                ui::note(format!("already in the list: {shown}"));
            } else {
                ui::ok(format!("added {shown}"));
                lines.push((raw, shown));
            }
        }
        for (_, why) in parse_list(input.expose()).errors {
            ui::fail(format!("line skipped: {why}"));
        }
    }
    Ok(())
}
