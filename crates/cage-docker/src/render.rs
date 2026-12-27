//! Puts the build contexts, the compose file and the image hash together.

use std::collections::BTreeMap;

use cage_core::{
    Config, ProfileName,
    config::{Agent, AgentMode, Module},
    validate::{has_errors, validate_static},
};
use sha2::{Digest, Sha256};

use crate::{
    Artifacts, HostIds, RenderError, compose, dockerfile,
    quote::{git, shell},
};

/// Lies in the build context but stays out of the hash. The list only shapes a
/// new home volume: a rebuild because of it would change nothing in the volume
/// that already exists.
const MOUNT_POINTS: &str = "sandbox/mount-points";

pub fn render(profile: &ProfileName, cfg: &Config, ids: HostIds) -> Result<Artifacts, RenderError> {
    let issues = validate_static(cfg);
    if has_errors(&issues) {
        return Err(RenderError::Invalid(issues));
    }
    let mut files = gate_files(cfg);
    files.extend(sandbox_files(cfg, ids));
    // A checkout with CRLF line endings must not produce broken scripts.
    for text in files.values_mut() {
        *text = text.replace("\r\n", "\n");
    }
    let image_hash = hash(&files);
    files.insert("compose.yaml".into(), compose::render(profile, cfg, &image_hash));
    Ok(Artifacts { files, image_hash })
}

fn hash(files: &BTreeMap<String, String>) -> String {
    let mut sha = Sha256::new();
    for (path, text) in files.iter().filter(|(path, _)| *path != MOUNT_POINTS) {
        // Lengths keep `ab` + `c` and `a` + `bc` apart.
        sha.update(format!("{path}\0{}\0", text.len()));
        sha.update(text);
    }
    sha.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn gate_files(cfg: &Config) -> BTreeMap<String, String> {
    let mut haproxy = include_str!("../templates/gate/haproxy.cfg").to_owned();
    if cfg.clipboard.enabled {
        haproxy.push_str(include_str!("../templates/gate/haproxy-clipboard.cfg"));
    }
    BTreeMap::from([
        ("gate/Dockerfile".into(), include_str!("../templates/gate/Dockerfile").into()),
        ("gate/haproxy.cfg".into(), haproxy),
    ])
}

fn sandbox_files(cfg: &Config, ids: HostIds) -> BTreeMap<String, String> {
    let modules = cfg.environment.resolved_modules();
    let mut wrappers = BTreeMap::new();
    for agent in &cfg.agents {
        wrappers.insert(agent.command.clone(), command_wrapper(agent));
        if let Some(alias) = &agent.alias {
            wrappers.insert(alias.clone(), checked_run(&agent.command));
        }
    }
    if cfg.clipboard.enabled {
        wrappers.insert("xclip".into(), include_str!("../templates/sandbox/xclip").into());
        wrappers.insert("wl-paste".into(), include_str!("../templates/sandbox/wl-paste").into());
    }

    let mut files = BTreeMap::from([
        ("sandbox/Dockerfile".into(), dockerfile::render(cfg, ids, !wrappers.is_empty())),
        ("sandbox/run-agent".into(), include_str!("../templates/sandbox/run-agent").into()),
        ("sandbox/gitconfig".into(), gitconfig(cfg)),
        (MOUNT_POINTS.into(), mount_points(cfg)),
    ]);
    if cfg.git.per_repo_tokens && modules.contains(&Module::Gh) {
        files.insert("sandbox/gh".into(), include_str!("../templates/sandbox/gh").into());
    }
    if modules.contains(&Module::Chromium) {
        files.insert("sandbox/chromium-flags".into(), include_str!("../templates/sandbox/chromium-flags").into());
    }
    files.extend(wrappers.into_iter().map(|(name, text)| (format!("sandbox/bin/{name}"), text)));
    files
}

/// Runs a command through the pre-flight.
fn checked_run(command: &str) -> String {
    format!(
        "#!/bin/bash\n# Создано cage: запуск после проверки сети.\nexec /usr/local/bin/run-agent {} \"$@\"\n",
        shell(command)
    )
}

fn command_wrapper(agent: &Agent) -> String {
    let run = checked_run(&agent.command);
    if agent.mode == AgentMode::Wrap {
        return run;
    }
    let checked = format!("run-agent {}", agent.command);
    let hint = agent.alias.as_ref().unwrap_or(&checked);
    let refusal = format!("[fail] {} запускается только после проверки сети, набери: {hint}", agent.command);
    let (head, exec) = run.split_at(run.find("exec").expect("the wrapper ends with exec"));
    format!(
        "{head}# Внутри уже проверенного дерева процессов отказ не нужен.\n\
         if [[ -z ${{CAGE_CHECKED:-}} ]]; then\n    printf '%s\\n' {} >&2\n    exit 126\nfi\n{exec}",
        shell(&refusal)
    )
}

fn gitconfig(cfg: &Config) -> String {
    // Host files may belong to an id that does not exist in the container, and
    // git refuses to work there. The check protects from other users of the
    // machine, and the sandbox has none. Listing the mounted folders instead
    // would need `/path/*`, which git older than 2.46 does not know.
    let mut out = String::from("# Создано cage из профиля.\n[safe]\n\tdirectory = *\n");
    let g = &cfg.git;
    if !(g.user_name.is_empty() && g.user_email.is_empty()) {
        out.push_str("[user]\n");
        for (key, value) in [("name", &g.user_name), ("email", &g.user_email)] {
            if !value.is_empty() {
                out.push_str(&format!("\t{key} = {}\n", git(value)));
            }
        }
    }
    if g.per_repo_tokens {
        out.push_str(
            "# У каждого репозитория свой токен в ~/.git-credentials.\n\
             [credential]\n\thelper = store\n\tuseHttpPath = true\n\
             # SSH не проходит через HTTP-мост.\n\
             [url \"https://github.com/\"]\n\
             \tinsteadOf = git@github.com:\n\tinsteadOf = ssh://git@github.com/\n",
        );
    }
    out
}

/// Folders created in advance in the home directory, relative to it. Docker
/// creates a missing mount point together with its parents as root, which
/// would leave, say, `~/.config` closed to the user.
fn mount_points(cfg: &Config) -> String {
    let home = cfg.container.home() + "/";
    let mut dirs: Vec<_> = [".cache", ".config", ".local/bin", ".local/share", ".local/state"].map(String::from).into();
    let workdir = cfg.container.effective_workdir();
    let targets = cfg.mounts.iter().map(|m| &m.container).chain([&workdir]);
    dirs.extend(targets.filter_map(|t| t.strip_prefix(&home)).filter(|t| !t.is_empty()).map(String::from));
    dirs.join("\n") + "\n"
}
