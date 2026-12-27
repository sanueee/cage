//! Host folders the container can see.

use cage_core::{
    Config,
    config::{Mount, MountMode},
};

use crate::{
    ui,
    wizard::{
        Wizard,
        paths::{check_host, check_target, suggest_target, tidy_host},
        prompt::{self, ItemAction, ListPick},
    },
};

pub fn edit(cfg: &mut Config, wiz: &mut Wizard) -> anyhow::Result<bool> {
    while let Some(pick) = {
        let lines: Vec<_> = cfg.mounts.iter().map(|m| format!("{} -> {}  {}", m.host, m.container, m.mode)).collect();
        prompt::list_menu("Folders for the container:", &lines, "Add a folder")?
    } {
        match pick {
            ListPick::Done => {
                if cfg.mounts.is_empty() {
                    ui::note("no folders: the container will see only its own home folder");
                }
                return Ok(true);
            }
            ListPick::Add => {
                if let Some(m) = ask_mount(cfg, wiz, None)? {
                    cfg.mounts.push(m);
                }
            }
            ListPick::Item(i) => match prompt::item_action(&cfg.mounts[i].host)? {
                Some(ItemAction::Edit) => {
                    if let Some(m) = ask_mount(cfg, wiz, Some(i))? {
                        cfg.mounts[i] = m;
                    }
                }
                Some(ItemAction::Remove) => drop(cfg.mounts.remove(i)),
                None => {}
            },
        }
    }
    Ok(false)
}

fn ask_mount(cfg: &Config, wiz: &Wizard, index: Option<usize>) -> anyhow::Result<Option<Mount>> {
    let old = index.map(|i| &cfg.mounts[i]);
    let check = |s: &str| check_host(cfg, wiz.paths, s).map(drop);
    let Some(host) = prompt::path("Folder on this computer:", old.map_or("", |m| &m.host), false, check)? else {
        return Ok(None);
    };
    let host = tidy_host(&host);
    for warning in check_host(cfg, wiz.paths, &host).unwrap_or_default() {
        ui::warn(warning);
    }

    let suggested = match old {
        Some(m) if m.host == host => m.container.clone(),
        _ => suggest_target(&host, cfg, index),
    };
    let slot = index.unwrap_or(cfg.mounts.len());
    let check = |s: &str| check_target(cfg, wiz.paths, slot, s);
    let Some(container) = prompt::text("Where it appears in the container:", &suggested, "Enter accepts", check)?
    else {
        return Ok(None);
    };

    let modes = vec![
        (MountMode::Ro, "ro".into(), "read-only: programs cannot change the files".into()),
        (MountMode::Rw, "rw".into(), "read and write: edits go straight to your folder".into()),
    ];
    let start = usize::from(old.is_some_and(|m| m.mode == MountMode::Rw));
    let Some(mode) = prompt::choose("Access:", modes, start)? else { return Ok(None) };
    Ok(Some(Mount { host, container: container.trim_end_matches('/').into(), mode }))
}
