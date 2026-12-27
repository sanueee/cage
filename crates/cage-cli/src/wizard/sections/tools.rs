//! What is installed in the image: modules, agents and extra packages.

use cage_core::{
    Config,
    config::Module,
    validate::{is_apt_package, is_npm_package, is_pip_requirement},
};

use crate::{
    ui,
    wizard::{
        presets::{AGENTS, extra_npm, set_extra_npm},
        prompt,
        text::{reject, split_list},
    },
};

pub fn edit(cfg: &mut Config) -> anyhow::Result<bool> {
    let mut draft = cfg.clone();

    let options = Module::ALL.iter().map(|m| (m.name().into(), m.summary().into())).collect();
    let checked = positions(&Module::ALL, |m| draft.environment.modules.contains(m));
    let Some(picked) = prompt::choose_many("Tools:", options, &checked)? else { return Ok(false) };
    draft.environment.modules = picked.into_iter().map(|i| Module::ALL[i]).collect();

    let options = AGENTS.iter().map(|a| (a.name.into(), format!("{}, command {}", a.npm, a.command))).collect();
    let checked = positions(&AGENTS, |a| a.installed(&draft));
    let Some(picked) = prompt::choose_many("AI agents:", options, &checked)? else { return Ok(false) };
    for (i, agent) in AGENTS.iter().enumerate() {
        agent.set(&mut draft, picked.contains(&i));
    }

    let env = &draft.environment;
    let has_extra = !(env.apt.is_empty() && env.pip.is_empty() && extra_npm(&draft).is_empty());
    let Some(more) = prompt::confirm("Add extra apt, pip or npm packages?", has_extra)? else {
        return Ok(false);
    };
    if more {
        let Some(apt) = packages("apt packages:", &env.apt, "For example: ripgrep jq", is_apt_package)? else {
            return Ok(false);
        };
        let Some(pip) = packages("pip packages:", &env.pip, "For example: ruff requests==2.32.3", is_pip_requirement)?
        else {
            return Ok(false);
        };
        let Some(npm) =
            packages("npm packages:", &extra_npm(&draft), "For example: prettier typescript@5", is_npm_package)?
        else {
            return Ok(false);
        };
        draft.environment.apt = apt;
        draft.environment.pip = pip;
        set_extra_npm(&mut draft, npm);
    }

    let implied = implied_modules(&draft);
    if !implied.is_empty() {
        ui::note(format!("added automatically because the others need them: {}", implied.join(", ")));
    }
    *cfg = draft;
    Ok(true)
}

fn positions<T>(all: &[T], wanted: impl Fn(&T) -> bool) -> Vec<usize> {
    (0..all.len()).filter(|i| wanted(&all[*i])).collect()
}

fn packages(
    question: &str,
    current: &[String],
    example: &str,
    ok: fn(&str) -> bool,
) -> anyhow::Result<Option<Vec<String>>> {
    let help = format!("{example}. Separate with spaces or commas, empty line: nothing");
    let check = |s: &str| reject(&split_list(s), ok, example).map_or(Ok(()), Err);
    Ok(prompt::text(question, &current.join(" "), &help, check)?.map(|s| split_list(&s)))
}

fn implied_modules(cfg: &Config) -> Vec<&'static str> {
    let env = &cfg.environment;
    env.resolved_modules().into_iter().filter(|m| !env.modules.contains(m)).map(Module::name).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn implied_modules_are_reported() {
        let mut c = Config::default();
        assert!(implied_modules(&c).is_empty());
        AGENTS[0].set(&mut c, true);
        c.environment.modules = vec![Module::Pdf];
        assert_eq!(implied_modules(&c), ["node", "python"]);
    }
}
