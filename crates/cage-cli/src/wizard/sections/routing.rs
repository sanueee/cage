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

const RULES: [&str; 2] = ["rule", "rules"];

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
        prompt::say("No proxy is set, so all traffic goes directly and there is nothing to choose from.");
        return Ok(true);
    }
    let routing = &mut cfg.routing;
    while let Some(item) = {
        let count = |rules: &[String]| plural(rules.len(), RULES);
        let options = vec![
            (Item::Default, "Default".into(), route_name(routing.default).into()),
            (Item::Rules(Route::Proxy), "Always through the proxy".into(), count(&routing.proxy)),
            (Item::Rules(Route::Direct), "Always directly".into(), count(&routing.direct)),
            (Item::Templates, "Add a ready-made set".into(), "popular services as one list".into()),
            (Item::Done, "Done".into(), String::new()),
        ];
        prompt::choose("Routes:", options, 4)?
    } {
        match item {
            Item::Default => drop(ask_default(routing)?),
            Item::Rules(route) => edit_rules(routing, route)?,
            Item::Templates => drop(ask_templates(routing)?),
            Item::Done => {
                if Router::new(routing).is_ok_and(|r| !r.uses_proxy()) {
                    ui::note("the proxy is not used yet: the list \"Always through the proxy\" is empty");
                }
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn ask_default(routing: &mut Routing) -> anyhow::Result<bool> {
    let options = vec![
        (Route::Proxy, "proxy".into(), "everything through the proxy except your list".into()),
        (Route::Direct, "direct".into(), "everything from your IP, only your list through the proxy".into()),
    ];
    let start = usize::from(routing.default == Route::Direct);
    let Some(route) = prompt::choose("Default route:", options, start)? else {
        return Ok(false);
    };
    routing.default = route;
    Ok(true)
}

fn ask_templates(routing: &mut Routing) -> anyhow::Result<bool> {
    let (route, templates) = templates_for(routing.default);
    let question = match route {
        Route::Direct => {
            prompt::say(
                "The direct route is faster, but these services will see your real IP. You can leave all of them unchecked.",
            );
            "Send directly:"
        }
        Route::Proxy => {
            prompt::say("Check what needs the proxy. You can add your own addresses in the next menu.");
            "Send through the proxy:"
        }
    };
    let options = templates.iter().map(|t| (t.name.into(), t.about.into())).collect();
    let Some(picked) = prompt::choose_many(question, options, &[])? else { return Ok(false) };
    let added: usize = picked.into_iter().map(|i| apply_template(routing, templates[i], route)).sum();
    if added > 0 {
        ui::ok(format!("added: {}. The list can be edited", plural(added, RULES)));
    }
    Ok(true)
}

fn edit_rules(routing: &mut Routing, route: Route) -> anyhow::Result<()> {
    let (question, mut rules) = match route {
        Route::Proxy => ("Always through the proxy:", routing.proxy.clone()),
        Route::Direct => ("Always directly:", routing.direct.clone()),
    };
    let with = |rules: &[String]| {
        let mut draft = routing.clone();
        match route {
            Route::Proxy => draft.proxy = rules.to_vec(),
            Route::Direct => draft.direct = rules.to_vec(),
        }
        draft
    };
    let help = "example.com is only that domain, *.example.com is all its subdomains without it";
    let check = |rules: &[String]| Router::new(&with(rules)).map(drop).map_err(|e| e.to_string());
    prompt::edit_list(question, &mut rules, Entry::Words, help, check)?;
    *routing = with(&rules);
    Ok(())
}
