//! Default route, exceptions and templates.

use cage_core::{Config, Route, Router, config::Routing};

use crate::{
    ui,
    wizard::{
        presets::{apply_template, templates_for},
        prompt::{self, Entry},
        summary::route_name,
        text::plural,
    },
};

const RULES: [&str; 3] = ["правило", "правила", "правил"];

#[derive(Clone, Copy)]
enum Item {
    Default,
    Rules(Route),
    Templates,
    Done,
}

/// Guided order for a new profile: the policy, ready-made exceptions, then the
/// same menu as in `configure`.
pub fn first_run(cfg: &mut Config) -> anyhow::Result<bool> {
    if !cfg.proxy.source.is_none() && !(ask_default(&mut cfg.routing)? && ask_templates(&mut cfg.routing)?) {
        return Ok(false);
    }
    edit(cfg)
}

pub fn edit(cfg: &mut Config) -> anyhow::Result<bool> {
    if cfg.proxy.source.is_none() {
        prompt::say("Прокси не задан, поэтому весь трафик идёт напрямую и выбирать не из чего.");
        return Ok(true);
    }
    let routing = &mut cfg.routing;
    while let Some(item) = {
        let count = |rules: &[String]| plural(rules.len(), RULES);
        let options = vec![
            (Item::Default, "По умолчанию".into(), route_name(routing.default).into()),
            (Item::Rules(Route::Proxy), "Всегда через прокси".into(), count(&routing.proxy)),
            (Item::Rules(Route::Direct), "Всегда напрямую".into(), count(&routing.direct)),
            (Item::Templates, "Добавить готовый набор".into(), "популярные сервисы одним списком".into()),
            (Item::Done, "Готово".into(), String::new()),
        ];
        prompt::choose("Маршруты:", options, 4)?
    } {
        match item {
            Item::Default => drop(ask_default(routing)?),
            Item::Rules(route) => edit_rules(routing, route)?,
            Item::Templates => drop(ask_templates(routing)?),
            Item::Done => {
                if Router::new(routing).is_ok_and(|r| !r.uses_proxy()) {
                    ui::note("прокси пока не используется: список «Всегда через прокси» пуст");
                }
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn ask_default(routing: &mut Routing) -> anyhow::Result<bool> {
    let options = vec![
        (Route::Proxy, "proxy".into(), "всё через прокси, кроме твоего списка".into()),
        (Route::Direct, "direct".into(), "всё с твоего IP, через прокси только твой список".into()),
    ];
    let start = usize::from(routing.default == Route::Direct);
    let Some(route) = prompt::choose("Маршрут по умолчанию:", options, start)? else {
        return Ok(false);
    };
    routing.default = route;
    Ok(true)
}

fn ask_templates(routing: &mut Routing) -> anyhow::Result<bool> {
    let (route, templates) = templates_for(routing.default);
    let question = match route {
        Route::Direct => {
            prompt::say("Напрямую быстрее, но эти сервисы увидят твой настоящий IP. Можно ничего не отмечать.");
            "Пустить напрямую:"
        }
        Route::Proxy => {
            prompt::say("Отметь, для чего нужен прокси. Свои адреса можно добавить в следующем меню.");
            "Пустить через прокси:"
        }
    };
    let options = templates.iter().map(|t| (t.name.into(), t.about.into())).collect();
    let Some(picked) = prompt::choose_many(question, options, &[])? else { return Ok(false) };
    let added: usize = picked.into_iter().map(|i| apply_template(routing, templates[i], route)).sum();
    if added > 0 {
        ui::ok(format!("добавлено: {}. Список можно поправить", plural(added, RULES)));
    }
    Ok(true)
}

fn edit_rules(routing: &mut Routing, route: Route) -> anyhow::Result<()> {
    let (question, mut rules) = match route {
        Route::Proxy => ("Всегда через прокси:", routing.proxy.clone()),
        Route::Direct => ("Всегда напрямую:", routing.direct.clone()),
    };
    let with = |rules: &[String]| {
        let mut draft = routing.clone();
        match route {
            Route::Proxy => draft.proxy = rules.to_vec(),
            Route::Direct => draft.direct = rules.to_vec(),
        }
        draft
    };
    let help = "example.com это только он сам, *.example.com это все поддомены без него";
    let check = |rules: &[String]| Router::new(&with(rules)).map(drop).map_err(|e| e.to_string());
    prompt::edit_list(question, &mut rules, Entry::Words, help, check)?;
    *routing = with(&rules);
    Ok(())
}
