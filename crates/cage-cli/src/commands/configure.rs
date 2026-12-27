//! `cage configure`: a menu over every section of the profile. Edits stay in
//! memory until the user has seen the list of changes.

use std::process::ExitCode;

use cage_core::{Config, store, validate};

use crate::{
    App, preflight, session, ui,
    wizard::{
        self, Wizard, prompt,
        secrets::{delete_entries, refers, unused_entries},
        sections,
        summary::{Section, brief, changes, needs_rebuild},
    },
};

pub async fn run(app: &App) -> anyhow::Result<ExitCode> {
    ui::require_terminal()?;
    ui::setup_prompts();
    let old = app.load()?;
    ui::title(format!("Профиль {}", app.profile));
    if session::is_alive(app, &old).await.is_some() {
        ui::warn("сессия этого профиля сейчас открыта: изменения подействуют со следующего cage start");
    }
    match edit(app, &old) {
        Ok(Outcome::Unchanged) => {
            ui::note("изменений нет");
            Ok(ExitCode::SUCCESS)
        }
        Ok(Outcome::Saved(new)) if needs_rebuild(&app.profile, &old, &new) => {
            wizard::offer_build(app, "Изменился состав образа, его нужно пересобрать.").await
        }
        Ok(Outcome::Saved(_)) => Ok(ExitCode::SUCCESS),
        Ok(Outcome::Discarded) => wizard::cancelled(Ok(())),
        Err(e) => wizard::cancelled(Err(e)),
    }
}

enum Outcome {
    Unchanged,
    Saved(Box<Config>),
    Discarded,
}

#[derive(Clone, Copy)]
enum Item {
    Section(Section),
    File,
    Done,
}

fn edit(app: &App, old: &Config) -> anyhow::Result<Outcome> {
    let mut cfg = old.clone();
    let mut wiz = Wizard::new(app);
    let mut start = 0;
    loop {
        let mut menu: Vec<_> =
            Section::ALL.iter().map(|s| (Item::Section(*s), s.title().to_owned(), brief(*s, &cfg))).collect();
        menu.push((Item::File, "Файл профиля".into(), "показать путь для правки руками".into()));
        menu.push((Item::Done, "Готово".into(), "проверить и сохранить".into()));
        match prompt::choose("Что изменить?", menu, start)? {
            Some(Item::Section(section)) => {
                start = Section::ALL.iter().position(|s| *s == section).unwrap_or(0);
                sections::edit(section, &mut cfg, &mut wiz)?;
            }
            Some(Item::File) => {
                prompt::say(&app.paths.profile_file(&app.profile).display().to_string());
                prompt::say("Сначала заверши это меню, потом открывай файл: иначе одни правки затрут другие.");
            }
            Some(Item::Done) | None => {
                if let Some(outcome) = finish(app, old, &cfg, &wiz)? {
                    return Ok(outcome);
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Final {
    Save,
    Back,
    Leave,
}

/// `None` returns to the menu with every edit in place.
fn finish(app: &App, old: &Config, cfg: &Config, wiz: &Wizard) -> anyhow::Result<Option<Outcome>> {
    let mut rows: Vec<(String, String)> = Vec::new();
    let mut last = None;
    for (section, text) in changes(old, cfg) {
        let title = if last == Some(section) { "" } else { section.title() };
        rows.push((title.into(), text));
        last = Some(section);
    }
    rows.extend(wiz.pending.planned(cfg, &app.paths).into_iter().map(|p| ("Запишется".into(), p)));
    if rows.is_empty() {
        return Ok(Some(Outcome::Unchanged));
    }
    ui::title("Изменения");
    prompt::show_table(&rows);

    let issues = validate::validate(cfg, &app.paths);
    preflight::print_issues(&issues);
    let mut options = Vec::new();
    if validate::has_errors(&issues) {
        prompt::say("С этими ошибками профиль не сохранить. Правки не потеряны: вернись в меню и поправь раздел.");
    } else {
        options.push((Final::Save, "Сохранить".to_owned(), String::new()));
    }
    options.push((Final::Back, "Вернуться в меню".into(), String::new()));
    options.push((Final::Leave, "Выйти без сохранения".into(), String::new()));
    match prompt::choose("Что дальше?", options, 0)? {
        Some(Final::Save) => match save(app, old, cfg, wiz) {
            Ok(true) => Ok(Some(Outcome::Saved(Box::new(cfg.clone())))),
            Ok(false) => Ok(None),
            Err(e) if e.is::<prompt::Interrupted>() => Err(e),
            Err(e) => {
                ui::fail(format!("профиль не сохранён: {e:#}"));
                Ok(None)
            }
        },
        Some(Final::Leave) => Ok(Some(Outcome::Discarded)),
        Some(Final::Back) | None => Ok(None),
    }
}

/// `false` when the user prefers the edits made in the file meanwhile.
fn save(app: &App, old: &Config, cfg: &Config, wiz: &Wizard) -> anyhow::Result<bool> {
    let file = app.paths.profile_file(&app.profile);
    if store::load(&file).is_ok_and(|now| now != *old) {
        ui::warn("файл профиля изменился, пока было открыто меню");
        if prompt::confirm("Заменить те правки своими?", false)? != Some(true) {
            return Ok(false);
        }
    }
    let created = wiz.pending.commit(cfg, &app.paths)?;
    store::save(&file, cfg)?;
    ui::ok(format!("профиль сохранён: {}", file.display()));
    if let Some(list) = created {
        ui::warn(format!("впиши прокси в файл {}, без них cage start не запустится", list.display()));
    }
    let mut stale = unused_entries(&app.paths, &app.profile, Some(cfg));
    stale.retain(|name| refers(old, name));
    if let Err(e) = delete_entries(&stale) {
        ui::warn(format!("старая запись осталась в системном хранилище: {e}"));
    }
    Ok(true)
}
