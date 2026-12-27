//! Ready-made answers. They only prefill lists the user then edits: nothing
//! here is applied behind the user's back.

use cage_core::{
    Config, Route,
    config::{Agent, AgentMode, Routing},
    routing::Pattern,
};

pub struct AgentPreset {
    pub name: &'static str,
    pub npm: &'static str,
    pub command: &'static str,
}

pub const AGENTS: [AgentPreset; 3] = [
    AgentPreset { name: "Claude Code", npm: "@anthropic-ai/claude-code", command: "claude" },
    AgentPreset { name: "Codex CLI", npm: "@openai/codex", command: "codex" },
    AgentPreset { name: "Gemini CLI", npm: "@google/gemini-cli", command: "gemini" },
];

/// `@scope/name@1.2` -> `@scope/name`.
fn npm_name(spec: &str) -> &str {
    match spec.char_indices().skip(1).find(|(_, c)| *c == '@') {
        Some((i, _)) => &spec[..i],
        None => spec,
    }
}

impl AgentPreset {
    pub fn installed(&self, cfg: &Config) -> bool {
        cfg.environment.npm.iter().any(|p| npm_name(p) == self.npm)
    }

    /// Keeps a pinned version, mode and alias when the agent is already there.
    pub fn set(&self, cfg: &mut Config, wanted: bool) {
        match (self.installed(cfg), wanted) {
            (false, true) => {
                cfg.environment.npm.push(self.npm.into());
                if !cfg.agents.iter().any(|a| a.command == self.command) {
                    cfg.agents.push(Agent { command: self.command.into(), mode: AgentMode::Wrap, alias: None });
                }
            }
            (true, false) => {
                cfg.environment.npm.retain(|p| npm_name(p) != self.npm);
                cfg.agents.retain(|a| a.command != self.command);
            }
            _ => {}
        }
    }
}

fn is_agent_package(spec: &str) -> bool {
    AGENTS.iter().any(|a| a.npm == npm_name(spec))
}

/// npm packages the user added on top of the agent presets.
pub fn extra_npm(cfg: &Config) -> Vec<String> {
    cfg.environment.npm.iter().filter(|p| !is_agent_package(p)).cloned().collect()
}

pub fn set_extra_npm(cfg: &mut Config, extra: Vec<String>) {
    cfg.environment.npm.retain(|p| is_agent_package(p));
    for p in extra {
        if !cfg.environment.npm.contains(&p) {
            cfg.environment.npm.push(p);
        }
    }
}

pub struct RouteTemplate {
    pub name: &'static str,
    pub about: &'static str,
    /// Whether leaving the proxy for these hosts is a reasonable suggestion.
    pub fine_direct: bool,
    pub rules: &'static [&'static str],
}

pub const ROUTES: [RouteTemplate; 3] = [
    RouteTemplate {
        name: "AI-провайдеры",
        about: "Anthropic, OpenAI, Google",
        fine_direct: false,
        rules: &[
            "*.anthropic.com",
            "claude.ai",
            "*.claude.ai",
            "claude.com",
            "*.claude.com",
            "*.openai.com",
            "chatgpt.com",
            "*.chatgpt.com",
            "generativelanguage.googleapis.com",
            "cloudcode-pa.googleapis.com",
            "oauth2.googleapis.com",
            "accounts.google.com",
        ],
    },
    RouteTemplate {
        name: "реестры пакетов",
        about: "npm, PyPI, crates.io, Go, Debian",
        fine_direct: true,
        rules: &[
            "registry.npmjs.org",
            "pypi.org",
            "files.pythonhosted.org",
            "crates.io",
            "*.crates.io",
            "proxy.golang.org",
            "sum.golang.org",
            "deb.debian.org",
            "security.debian.org",
        ],
    },
    RouteTemplate {
        name: "Git-хостинги",
        about: "GitHub, GitLab, Bitbucket, Codeberg",
        fine_direct: true,
        rules: &[
            "github.com",
            "*.github.com",
            "*.githubusercontent.com",
            "gitlab.com",
            "*.gitlab.com",
            "bitbucket.org",
            "*.bitbucket.org",
            "codeberg.org",
        ],
    },
];

/// Templates only make sense as exceptions, so they get the route opposite to
/// the default. AI providers are never offered as an exception that would show
/// them the user's own address.
pub fn templates_for(default: Route) -> (Route, Vec<&'static RouteTemplate>) {
    match default {
        Route::Proxy => (Route::Direct, ROUTES.iter().filter(|t| t.fine_direct).collect()),
        Route::Direct => (Route::Proxy, ROUTES.iter().collect()),
    }
}

fn same_rule(a: &str, b: &str) -> bool {
    matches!((Pattern::parse(a), Pattern::parse(b)), (Ok(a), Ok(b)) if a == b)
}

/// Adds the rules that are not in either list yet and returns how many: a rule
/// the user already routed differently stays as it is.
pub fn apply_template(routing: &mut Routing, template: &RouteTemplate, route: Route) -> usize {
    let mut added = 0;
    for rule in template.rules {
        if !routing.proxy.iter().chain(&routing.direct).any(|r| same_rule(r, rule)) {
            match route {
                Route::Proxy => routing.proxy.push((*rule).into()),
                Route::Direct => routing.direct.push((*rule).into()),
            }
            added += 1;
        }
    }
    added
}

#[cfg(test)]
mod tests {
    use super::*;
    use cage_core::{Router, validate::is_npm_package};

    #[test]
    fn agent_presets_can_be_added_and_removed() {
        let mut c = Config::default();
        AGENTS[0].set(&mut c, true);
        AGENTS[1].set(&mut c, true);
        assert!(c.environment.npm.iter().all(|p| is_npm_package(p)));
        c.agents[0].alias = Some("ai".into());
        c.environment.npm[0] = "@anthropic-ai/claude-code@2.1.0".into();
        AGENTS[0].set(&mut c, true);
        assert_eq!(c.environment.npm.len(), 2, "a pinned version is the same agent");
        assert_eq!(c.agents[0].alias.as_deref(), Some("ai"));
        AGENTS[0].set(&mut c, false);
        assert_eq!(c.environment.npm, ["@openai/codex"]);
        assert_eq!(c.agents.iter().map(|a| a.command.as_str()).collect::<Vec<_>>(), ["codex"]);
    }

    #[test]
    fn extra_packages_do_not_touch_agents() {
        let mut c = Config::default();
        AGENTS[2].set(&mut c, true);
        set_extra_npm(&mut c, vec!["prettier@3".into(), "@google/gemini-cli".into()]);
        assert_eq!(c.environment.npm, ["@google/gemini-cli", "prettier@3"]);
        assert_eq!(extra_npm(&c), ["prettier@3"]);
        set_extra_npm(&mut c, Vec::new());
        assert_eq!(c.environment.npm, ["@google/gemini-cli"]);
    }

    #[test]
    fn every_template_is_valid_for_every_default() {
        for default in [Route::Proxy, Route::Direct] {
            let mut routing = Routing { default, ..Routing::default() };
            let (route, templates) = templates_for(default);
            assert_ne!(route, default);
            for t in &templates {
                assert_eq!(apply_template(&mut routing, t, route), t.rules.len(), "{}", t.name);
                assert_eq!(apply_template(&mut routing, t, route), 0, "{}", t.name);
            }
            Router::new(&routing).unwrap();
        }
        assert!(templates_for(Route::Proxy).1.iter().all(|t| !t.rules.contains(&"*.anthropic.com")));
    }

    #[test]
    fn templates_respect_existing_rules() {
        let mut routing = Routing { proxy: vec!["GitHub.com.".into()], ..Routing::default() };
        apply_template(&mut routing, &ROUTES[2], Route::Direct);
        assert!(!routing.direct.contains(&"github.com".to_owned()));
        Router::new(&routing).unwrap();
    }
}
