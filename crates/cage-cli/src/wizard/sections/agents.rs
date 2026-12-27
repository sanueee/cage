//! Commands that pass the network check before they run.

use cage_core::{
    Config,
    config::{Agent, AgentMode},
};

use crate::wizard::{
    check_draft,
    prompt::{self, ItemAction, ListPick},
    summary::agent_line,
};

pub fn edit(cfg: &mut Config) -> anyhow::Result<()> {
    prompt::say(
        "Before one of these commands runs, cage checks that the IP in the container is the one you confirmed at \
         startup. The program itself is installed in the Tools section.",
    );
    while let Some(pick) = {
        let lines: Vec<_> = cfg.agents.iter().map(agent_line).collect();
        prompt::list_menu("Agents:", &lines, "Add a command")?
    } {
        match pick {
            ListPick::Done => break,
            ListPick::Add => {
                if let Some(a) = ask(cfg, None)? {
                    cfg.agents.push(a);
                }
            }
            ListPick::Item(i) => match prompt::item_action(&cfg.agents[i].command)? {
                Some(ItemAction::Edit) => {
                    if let Some(a) = ask(cfg, Some(i))? {
                        cfg.agents[i] = a;
                    }
                }
                Some(ItemAction::Remove) => drop(cfg.agents.remove(i)),
                None => {}
            },
        }
    }
    Ok(())
}

fn ask(cfg: &Config, index: Option<usize>) -> anyhow::Result<Option<Agent>> {
    let old = index.map(|i| &cfg.agents[i]);
    let check = |s: &str| check_name(cfg, index, s, None);
    let help = "Command name without a path, for example claude";
    let Some(command) = prompt::text("Command:", old.map_or("", |a| &a.command), help, check)? else {
        return Ok(None);
    };

    let modes = vec![
        (AgentMode::Wrap, "wrap".into(), "the check runs on its own at every launch".into()),
        (AgentMode::Block, "block".into(), "a plain launch is refused, only run-agent or the short name works".into()),
    ];
    let start = usize::from(old.is_some_and(|a| a.mode == AgentMode::Block));
    let Some(mode) = prompt::choose("Mode:", modes, start)? else { return Ok(None) };

    let check = |s: &str| if s.is_empty() { Ok(()) } else { check_name(cfg, index, &command, Some(s)) };
    let help = "Runs the command through the network check. Empty line: not needed";
    let initial = old.and_then(|a| a.alias.as_deref()).unwrap_or("");
    let Some(alias) = prompt::text("Short name:", initial, help, check)? else { return Ok(None) };
    let alias = (!alias.is_empty()).then_some(alias);
    Ok(Some(Agent { command, mode, alias }))
}

/// Names collide with the other agents, with cage and with the shell. The
/// checked entry goes last because the later of two equal names is reported.
fn check_name(cfg: &Config, index: Option<usize>, command: &str, alias: Option<&str>) -> Result<(), String> {
    let last = cfg.agents.len() - usize::from(index.is_some());
    let field = if alias.is_some() { "alias" } else { "command" };
    check_draft(cfg, &format!("agents[{last}].{field}"), |c| {
        if let Some(i) = index {
            c.agents.remove(i);
        }
        c.agents.push(Agent { command: command.into(), mode: AgentMode::Wrap, alias: alias.map(Into::into) });
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_must_be_free() {
        let agent =
            |c: &str, a: Option<&str>| Agent { command: c.into(), mode: AgentMode::Wrap, alias: a.map(Into::into) };
        let agents = vec![agent("claude", Some("ai")), agent("codex", None)];
        let cfg = Config { agents, ..Config::default() };
        assert!(check_name(&cfg, None, "gemini", None).is_ok());
        assert!(check_name(&cfg, None, "ai", None).is_err());
        assert!(check_name(&cfg, None, "gemini", Some("codex")).is_err());
        assert!(check_name(&cfg, None, "gemini", Some("gemini")).is_err());
        assert!(check_name(&cfg, Some(0), "claude", Some("ai")).is_ok(), "an entry does not collide with itself");
        assert!(check_name(&cfg, Some(0), "codex", None).is_err());
        assert!(check_name(&cfg, None, "bash", None).is_err());
    }
}
