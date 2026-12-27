//! `cage init`: the step-by-step wizard.

use std::process::ExitCode;

use anyhow::Context;
use cage_core::{
    Config,
    store::{self, Settings},
    validate,
};

use crate::{
    App, InitArgs, preflight, ui,
    wizard::{
        self, Wizard, prompt,
        sections::{self, for_this_machine, routing_first_run},
        summary::{Section, brief, overview},
        text::wrap,
    },
};

const STEPS: [(Section, &str); 6] = [
    (
        Section::Folders,
        "Контейнер видит только те папки этого компьютера, которые ты здесь подключишь. Остальное ему недоступно.",
    ),
    (Section::Tools, "Что установить в образ. Программы переживут перезапуск контейнера."),
    (
        Section::Proxy,
        "Через какие SOCKS5-прокси выходить в интернет. Список остаётся на этом компьютере, контейнер его не видит.",
    ),
    (Section::Routing, "Какие сайты открывать через прокси, а какие напрямую."),
    (
        Section::Reputation,
        "При старте cage может спросить у внешнего сервиса, не числится ли IP прокси в чёрных списках.",
    ),
    (Section::Limits, "Сколько ресурсов этого компьютера может занять контейнер."),
];

pub async fn run(app: &App, args: InitArgs) -> anyhow::Result<ExitCode> {
    ui::require_terminal()?;
    ui::setup_prompts();
    let file = app.paths.profile_file(&app.profile);
    if file.exists() && !args.force {
        anyhow::bail!(
            "профиль `{0}` уже есть: {1}\nИзменить его: cage configure --profile {0}\nСоздать заново: cage init --force --profile {0}",
            app.profile,
            file.display()
        );
    }
    match create(app) {
        Ok(true) => wizard::offer_build(app, "Собрать образ сейчас? Первая сборка займёт несколько минут").await,
        other => wizard::cancelled(other.map(drop)),
    }
}

/// `true` when the profile has been saved.
fn create(app: &App) -> anyhow::Result<bool> {
    ui::title(format!("Новый профиль {}", app.profile));
    prompt::say(
        "Шесть коротких шагов: папки, инструменты, прокси, маршруты, проверка IP и лимиты. На седьмом ты увидишь \
         итог и решишь, сохранять ли его. До этого ничего не записывается: Esc возвращает на шаг назад или \
         выходит из мастера, Ctrl+C выходит сразу.",
    );
    let mut cfg = Config { resources: for_this_machine(), ..Config::default() };
    let mut wiz = Wizard::new(app);

    let mut n = 0;
    while let Some((section, about)) = STEPS.get(n) {
        ui::step(n + 1, STEPS.len() + 1, section.title(), &wrap(about, prompt::width()));
        let done = match section {
            Section::Routing => routing_first_run(&mut cfg)?,
            _ => sections::edit(*section, &mut cfg, &mut wiz)?,
        };
        if done {
            n += 1;
        } else {
            match ask_way_out(n)? {
                Some(next) => n = next,
                None => return Ok(false),
            }
        }
    }
    confirm_and_save(app, &mut cfg, &mut wiz)
}

/// The step to continue with after Esc, `None` to leave the wizard.
fn ask_way_out(n: usize) -> anyhow::Result<Option<usize>> {
    let mut options = vec![(Some(n), "Продолжить этот шаг".into(), String::new())];
    if n > 0 {
        options.push((Some(n - 1), "Вернуться на шаг назад".into(), STEPS[n - 1].0.title().into()));
    }
    options.push((None, "Выйти без сохранения".into(), String::new()));
    Ok(prompt::choose("Что дальше?", options, 0)?.flatten())
}

#[derive(Clone, Copy)]
enum Final {
    Save,
    Fix,
    Leave,
}

fn confirm_and_save(app: &App, cfg: &mut Config, wiz: &mut Wizard) -> anyhow::Result<bool> {
    loop {
        let total = STEPS.len() + 1;
        ui::step(total, total, "Итог", "Проверь профиль. Любой раздел можно поправить сейчас или позже.");
        prompt::show_table(&overview(cfg, &STEPS.map(|s| s.0)));
        let issues = validate::validate(cfg, &app.paths);
        preflight::print_issues(&issues);

        let mut options = Vec::new();
        if !validate::has_errors(&issues) {
            options.push((Final::Save, "Сохранить".to_owned(), String::new()));
        }
        options.push((Final::Fix, "Исправить раздел".into(), String::new()));
        options.push((Final::Leave, "Выйти без сохранения".into(), String::new()));
        match prompt::choose("Что дальше?", options, 0)? {
            Some(Final::Save) => match save(app, cfg, wiz) {
                Ok(()) => return Ok(true),
                Err(e) => ui::fail(format!("профиль не сохранён: {e:#}")),
            },
            Some(Final::Fix) => {
                let menu = STEPS.iter().map(|(s, _)| (*s, s.title().into(), brief(*s, cfg))).collect();
                if let Some(section) = prompt::choose("Раздел:", menu, 0)? {
                    sections::edit(section, cfg, wiz)?;
                }
            }
            None if prompt::confirm("Выйти без сохранения?", false)? == Some(false) => {}
            Some(Final::Leave) | None => return Ok(false),
        }
    }
}

fn save(app: &App, cfg: &Config, wiz: &Wizard) -> anyhow::Result<()> {
    let created = wiz.pending.commit(cfg, &app.paths)?;
    let file = app.paths.profile_file(&app.profile);
    // `store::save` would merge into the file that `--force` must replace.
    store::write_private(&file, store::render_new(cfg).as_bytes())
        .with_context(|| format!("не удалось записать {}", file.display()))?;
    ui::ok(format!("профиль сохранён: {}", file.display()));
    if let Some(list) = created {
        ui::warn(format!("впиши прокси в файл {}, без них cage start не запустится", list.display()));
    }
    let first = store::list_profiles(&app.paths)?.iter().all(|p| *p == app.profile);
    if first {
        Settings { default_profile: Some(app.profile.to_string()) }.save(&app.paths)?;
    }
    Ok(())
}
