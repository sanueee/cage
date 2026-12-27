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
        prompt::list_menu("Папки для контейнера:", &lines, "Добавить папку")?
    } {
        match pick {
            ListPick::Done => {
                if cfg.mounts.is_empty() {
                    ui::note("папок нет: контейнер увидит только свою домашнюю папку");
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
    let Some(host) = prompt::path("Папка на этом компьютере:", old.map_or("", |m| &m.host), false, check)?
    else {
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
    let Some(container) = prompt::text("Где она появится в контейнере:", &suggested, "Enter принимает", check)?
    else {
        return Ok(None);
    };

    let modes = vec![
        (MountMode::Ro, "ro".into(), "только чтение: программы не смогут изменить файлы".into()),
        (MountMode::Rw, "rw".into(), "чтение и запись: правки сразу попадут в твою папку".into()),
    ];
    let start = usize::from(old.is_some_and(|m| m.mode == MountMode::Rw));
    let Some(mode) = prompt::choose("Доступ:", modes, start)? else { return Ok(None) };
    Ok(Some(Mount { host, container: container.trim_end_matches('/').into(), mode }))
}
