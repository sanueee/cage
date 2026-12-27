//! Container, network, clipboard, security and git. A new profile asks only for
//! the two names of the container, the rest is in `configure`.

use cage_core::{Config, config::Isolation};

use crate::{
    ui,
    wizard::{
        check_draft,
        paths::rename_user,
        prompt::{self, Entry},
        summary::{isolation_name, yes_no},
    },
};

/// Menu over the fields of a section; `None` when the user is done with it.
fn field_menu<T: Clone>(question: &str, fields: &[(T, &str, String)]) -> anyhow::Result<Option<T>> {
    let mut options: Vec<_> =
        fields.iter().map(|(v, name, now)| (Some(v.clone()), (*name).to_owned(), now.clone())).collect();
    options.push((None, "Done".into(), String::new()));
    Ok(prompt::choose(question, options, 0)?.flatten())
}

#[derive(Clone, Copy)]
enum ContainerField {
    User,
    Hostname,
    Shell,
    Workdir,
}

pub fn container(cfg: &mut Config) -> anyhow::Result<()> {
    while let Some(field) = field_menu(
        "Container:",
        &[
            (ContainerField::User, "User", cfg.container.user.clone()),
            (ContainerField::Hostname, "Host name", cfg.container.hostname.clone()),
            (ContainerField::Shell, "Shell", cfg.container.shell.clone()),
            (ContainerField::Workdir, "Starting folder", cfg.container.effective_workdir()),
        ],
    )? {
        match field {
            ContainerField::User => {
                let old = cfg.container.home();
                if ask_user(cfg)? && cfg.container.home() != old {
                    ui::note(format!("the folder paths in the container moved to {}", cfg.container.home()));
                }
            }
            ContainerField::Hostname => drop(ask_hostname(cfg)?),
            ContainerField::Shell => {
                let check = |s: &str| check_draft(cfg, "container.shell", |c| c.container.shell = s.into());
                let help = "bash is always there; add another shell as an apt package in the Tools section";
                if let Some(shell) = prompt::text("Shell:", &cfg.container.shell, help, check)? {
                    cfg.container.shell = shell;
                }
            }
            ContainerField::Workdir => {
                let help = "Path in the container where the terminal opens. Empty line: the home folder";
                let check = |s: &str| check_draft(cfg, "container.workdir", |c| c.container.workdir = s.into());
                if let Some(dir) = prompt::text("Starting folder:", &cfg.container.workdir, help, check)? {
                    cfg.container.workdir = dir;
                }
            }
        }
    }
    Ok(())
}

/// The names every prompt in the container starts with. Esc on the second
/// question returns to the first.
pub fn container_first_run(cfg: &mut Config) -> anyhow::Result<bool> {
    while ask_user(cfg)? {
        if ask_hostname(cfg)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `false` means Esc, here and in [`ask_hostname`].
fn ask_user(cfg: &mut Config) -> anyhow::Result<bool> {
    let check = |s: &str| check_draft(cfg, "container.user", |c| c.container.user = s.into());
    let help = "The command whoami prints it. No root rights, the home folder is /home/<name>";
    let Some(user) = prompt::text("User name:", &cfg.container.user, help, check)? else { return Ok(false) };
    rename_user(cfg, &user);
    Ok(true)
}

fn ask_hostname(cfg: &mut Config) -> anyhow::Result<bool> {
    let check = |s: &str| check_draft(cfg, "container.hostname", |c| c.container.hostname = s.into());
    let help =
        format!("Follows @ in the prompt, for example {}@cage. The command hostname prints it", cfg.container.user);
    let Some(name) = prompt::text("Host name:", &cfg.container.hostname, &help, check)? else { return Ok(false) };
    cfg.container.hostname = name;
    Ok(true)
}

#[derive(Clone, Copy)]
enum NetworkField {
    Isolation,
    Timeout,
    IpUrl,
    LivenessUrl,
}

pub fn network(cfg: &mut Config) -> anyhow::Result<()> {
    while let Some(field) = field_menu(
        "Network:",
        &[
            (NetworkField::Isolation, "Isolation", isolation_name(cfg.network.isolation).into()),
            (NetworkField::Timeout, "Connection timeout", format!("{} s", cfg.network.connect_timeout_secs)),
            (NetworkField::IpUrl, "IP check address", cfg.network.ip_check_url.clone()),
            (NetworkField::LivenessUrl, "Proxy check address", cfg.network.liveness_url.clone()),
        ],
    )? {
        match field {
            NetworkField::Isolation => ask_isolation(cfg)?,
            NetworkField::Timeout => {
                let key = "network.connect_timeout_secs";
                let check = |s: &str| {
                    let secs = s.parse().map_err(|_| "must be a whole number of seconds".to_owned())?;
                    check_draft(cfg, key, |c| c.network.connect_timeout_secs = secs)
                };
                let now = cfg.network.connect_timeout_secs.to_string();
                let help = "How many seconds to wait for a connection through the proxy, from 1 to 300";
                if let Some(secs) = prompt::text("Timeout, seconds:", &now, help, check)? {
                    cfg.network.connect_timeout_secs = secs.parse()?;
                }
            }
            NetworkField::IpUrl => {
                let check = |s: &str| check_draft(cfg, "network.ip_check_url", |c| c.network.ip_check_url = s.into());
                let help = "A service that answers with your IP: as text or as JSON with an ip field";
                if let Some(url) = prompt::text("Address:", &cfg.network.ip_check_url, help, check)? {
                    cfg.network.ip_check_url = url;
                }
            }
            NetworkField::LivenessUrl => {
                let check = |s: &str| check_draft(cfg, "network.liveness_url", |c| c.network.liveness_url = s.into());
                let help = "A page that answers with code 204; the latency of the proxy is measured with it";
                if let Some(url) = prompt::text("Address:", &cfg.network.liveness_url, help, check)? {
                    cfg.network.liveness_url = url;
                }
            }
        }
    }
    Ok(())
}

fn ask_isolation(cfg: &mut Config) -> anyhow::Result<()> {
    let options = vec![
        (Isolation::Strict, "strict".into(), "the container has no way to the network past the bridge".into()),
        (Isolation::Soft, "soft".into(), "there is an ordinary Docker network, the bridge can be bypassed".into()),
    ];
    let start = usize::from(cfg.network.isolation == Isolation::Soft);
    let Some(picked) = prompt::choose("Isolation:", options, start)? else { return Ok(()) };
    if picked == Isolation::Soft && cfg.network.isolation == Isolation::Strict {
        ui::warn("soft removes the main protection of cage");
        prompt::say(
            "A program that does not look at HTTP_PROXY will reach the internet from your real IP. The routing rules \
             and the log do not apply to it. This is needed only for programs that cannot work through an HTTP \
             proxy.",
        );
        if prompt::confirm("Turn soft on anyway?", false)? != Some(true) {
            return Ok(());
        }
    }
    cfg.network.isolation = picked;
    Ok(())
}

#[derive(Clone, Copy)]
enum ClipboardField {
    Enabled,
    Size,
}

pub fn clipboard(cfg: &mut Config) -> anyhow::Result<()> {
    prompt::say(
        "Programs in the container can ask for an image from the clipboard, for example a screenshot. \
         They do not get text from the clipboard and cannot write anything to it.",
    );
    while let Some(field) = field_menu(
        "Clipboard:",
        &[
            (ClipboardField::Enabled, "Share images", yes_no(cfg.clipboard.enabled).into()),
            (ClipboardField::Size, "Size limit", format!("{} MB", cfg.clipboard.max_mb)),
        ],
    )? {
        match field {
            ClipboardField::Enabled => cfg.clipboard.enabled = !cfg.clipboard.enabled,
            ClipboardField::Size => {
                let check = |s: &str| {
                    let mb = s.parse().map_err(|_| "must be a whole number".to_owned())?;
                    check_draft(cfg, "clipboard.max_mb", |c| c.clipboard.max_mb = mb)
                };
                let now = cfg.clipboard.max_mb.to_string();
                if let Some(mb) = prompt::text("Size, MB:", &now, "From 1 to 256", check)? {
                    cfg.clipboard.max_mb = mb.parse()?;
                }
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum SecurityField {
    ReadOnly,
    NoNewPrivileges,
    TmpNoexec,
    CapDrop,
    CapAdd,
}

pub fn security(cfg: &mut Config) -> anyhow::Result<()> {
    use SecurityField::{CapAdd, CapDrop, NoNewPrivileges, ReadOnly, TmpNoexec};
    while let Some(field) = {
        let s = &cfg.security;
        let drops_all = s.cap_drop.iter().any(|c| c == "ALL");
        let extra = if s.cap_add.is_empty() { "none".into() } else { s.cap_add.join(", ") };
        let fields = [
            (ReadOnly, "Read-only root", yes_no(s.read_only).into()),
            (NoNewPrivileges, "Block privilege escalation", yes_no(s.no_new_privileges).into()),
            (TmpNoexec, "Block running programs from /tmp", yes_no(s.tmp_noexec).into()),
            (CapDrop, "Drop all capabilities", yes_no(drops_all).into()),
            (CapAdd, "Give back individual capabilities", extra),
        ];
        field_menu("Security:", &fields)?
    } {
        let s = &mut cfg.security;
        match field {
            ReadOnly => {
                let risk =
                    "A program in the container will be able to replace system files until the end of the session.";
                s.read_only = toggle(s.read_only, risk)?;
            }
            NoNewPrivileges => {
                let risk = "Programs with the setuid bit will be able to get root privileges inside the container.";
                s.no_new_privileges = toggle(s.no_new_privileges, risk)?;
            }
            TmpNoexec => {
                let risk = "It will be possible to run a file downloaded to /tmp.";
                s.tmp_noexec = toggle(s.tmp_noexec, risk)?;
            }
            CapDrop => {
                let now = s.cap_drop.iter().any(|c| c == "ALL");
                let risk =
                    "Processes with root privileges in the container will get the default set of Docker privileges.";
                if toggle(now, risk)? != now {
                    s.cap_drop = if now { Vec::new() } else { vec!["ALL".into()] };
                }
            }
            CapAdd => {
                prompt::say(
                    "A capability is a separate kernel privilege. Give back only the one a program does not work \
                     without. ALL, SYS_ADMIN, SYS_PTRACE, SYS_MODULE and NET_ADMIN make it possible to bypass the isolation.",
                );
                let mut caps = cfg.security.cap_add.clone();
                let check = |list: &[String]| {
                    (0..list.len()).try_for_each(|i| {
                        check_draft(cfg, &format!("security.cap_add[{i}]"), |c| c.security.cap_add = list.to_vec())
                            .map_err(|why| format!("`{}`: {why}", list[i]))
                    })
                };
                prompt::edit_list(
                    "Capabilities to give back:",
                    &mut caps,
                    Entry::Words,
                    "For example NET_BIND_SERVICE",
                    check,
                )?;
                let new: Vec<_> = caps.iter().filter(|c| !cfg.security.cap_add.contains(c)).cloned().collect();
                let question = format!("Give the container {}?", new.join(", "));
                if new.is_empty() || prompt::confirm(&question, false)? == Some(true) {
                    cfg.security.cap_add = caps;
                }
            }
        }
    }
    Ok(())
}

/// Switching a protection on is free, switching it off needs a confirmation.
fn toggle(on: bool, risk: &str) -> anyhow::Result<bool> {
    if !on {
        return Ok(true);
    }
    ui::warn("this weakens the protection");
    prompt::say(risk);
    Ok(prompt::confirm("Turn it off?", false)? != Some(true))
}

#[derive(Clone, Copy)]
enum GitField {
    Tokens,
    Name,
    Email,
}

pub fn git(cfg: &mut Config) -> anyhow::Result<()> {
    let or_unset = |s: &str| if s.is_empty() { "not set".to_owned() } else { s.to_owned() };
    while let Some(field) = field_menu(
        "Git:",
        &[
            (GitField::Tokens, "Token per repository", yes_no(cfg.git.per_repo_tokens).into()),
            (GitField::Name, "Author name", or_unset(&cfg.git.user_name)),
            (GitField::Email, "Author email", or_unset(&cfg.git.user_email)),
        ],
    )? {
        match field {
            GitField::Tokens => {
                cfg.git.per_repo_tokens = !cfg.git.per_repo_tokens;
                if cfg.git.per_repo_tokens {
                    prompt::say(
                        "Every repository will need its own fine-grained GitHub token. A leak of one token opens one \
                         repository, not the whole account. The tokens are kept in the volume of the home folder.",
                    );
                }
            }
            GitField::Name => {
                if let Some(name) = prompt::text("Author name:", &cfg.git.user_name, "For git commit", one_line)? {
                    cfg.git.user_name = name;
                }
            }
            GitField::Email => {
                let help = "For git commit. GitHub offers an address such as name@users.noreply.github.com";
                if let Some(mail) = prompt::text("Author email:", &cfg.git.user_email, help, one_line)? {
                    cfg.git.user_email = mail;
                }
            }
        }
    }
    Ok(())
}

/// Pasted text can contain line breaks.
fn one_line(s: &str) -> Result<(), String> {
    if s.chars().any(char::is_control) {
        Err("must be a single line without control characters".into())
    } else {
        Ok(())
    }
}
