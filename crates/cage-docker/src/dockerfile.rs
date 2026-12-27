//! Dockerfile of the sandbox. Every value in it has passed `validate_static`;
//! mounts, limits and variables stay out so that changing them needs no
//! rebuild. Steps go from the rarely changed to the often changed ones.

use cage_core::{
    Config,
    config::{Environment, Module},
};

use crate::{HostIds, quote::shell};

const SHELL: &str = r#"SHELL ["/bin/bash", "-euo", "pipefail", "-c"]"#;

pub fn render(cfg: &Config, ids: HostIds, has_wrappers: bool) -> String {
    let modules = cfg.environment.resolved_modules();
    let mut steps = vec![
        format!("# Создано cage из профиля, правки будут потеряны.\nFROM {}", cfg.environment.base),
        format!("{SHELL}\nENV LANG=C.UTF-8\nARG DEBIAN_FRONTEND=noninteractive"),
        format!("# Основа и пакеты выбранных модулей.\n{}", apt_install(&module_packages(&modules))),
    ];
    for m in &modules {
        match m {
            Module::Node => steps.push(node(&cfg.environment)),
            Module::Python => steps.push(python()),
            Module::Rust => steps.push(rust(&cfg.environment)),
            Module::Go => steps.push(go(&cfg.environment)),
            Module::Pdf => steps.push(pdf()),
            Module::Git | Module::Gh | Module::Chromium => {}
        }
    }
    steps.extend(user_packages(&cfg.environment));
    if !cfg.environment.dockerfile.trim().is_empty() {
        steps.push(format!("# Инструкции из environment.dockerfile.\n{}", fragment(&cfg.environment.dockerfile)));
    }
    // COPY --chmod gives the parent folders it creates the mode of the file,
    // and nobody but root could enter `/opt/cage`.
    steps.push(format!(
        "# Дальше только файлы cage: после чужих инструкций, чтобы те их не задели.\n\
         USER root\nWORKDIR /\n{SHELL}\nENTRYPOINT []\n\
         RUN install -d -m 0755 /opt/cage /opt/cage/bin"
    ));
    steps.push(user(&cfg.container.user, ids));
    steps.push(cage_files(&modules, cfg.git.per_repo_tokens, has_wrappers));
    steps.push(runtime_env(&cfg.container.home(), &modules));
    steps.push(format!("USER {0}\nWORKDIR {1}", cfg.container.user, cfg.container.home()));
    steps.join("\n\n") + "\n"
}

fn apt_install(packages: &[&str]) -> String {
    let mut words: Vec<_> = packages.iter().map(|p| shell(p)).collect();
    words.sort();
    words.dedup();
    format!(
        "RUN apt-get update \\\n    && apt-get install -y --no-install-recommends \\\n        {} \\\n    \
         && rm -rf /var/lib/apt/lists/*",
        words.join(" \\\n        ")
    )
}

fn module_packages(modules: &[Module]) -> Vec<&'static str> {
    // `less` is the pager of git and gh, `curl` does the pre-flight.
    let mut out = vec!["bash", "ca-certificates", "curl", "less", "procps"];
    for m in modules {
        out.extend_from_slice(match m {
            Module::Git => &["git", "openssh-client"],
            Module::Gh => &["gh"],
            // Libraries the official Node binary is linked with.
            Module::Node => &["libatomic1", "libstdc++6"],
            Module::Python => &["python3", "python3-pip", "python3-venv"],
            Module::Rust => &["build-essential", "pkg-config"],
            Module::Go => &[],
            Module::Chromium => {
                &["chromium", "fonts-liberation", "fonts-noto-cjk", "fonts-noto-color-emoji", "fonts-noto-core"]
            }
            Module::Pdf => &["poppler-utils", "qpdf"],
        });
    }
    out
}

// The images carry upstream binaries built for an old glibc. Their bookworm
// variants are not newer than the default base either, and unlike trixie they
// have tags for versions released before 2025.

fn node(env: &Environment) -> String {
    let image = format!("node:{}-bookworm-slim", env.versions.node);
    format!(
        "# Node.js из официального образа. Corepack в Node 25 и новее ставится отдельно.\n\
         COPY --from={image} /usr/local/bin/node /usr/local/bin/node\n\
         COPY --from={image} /usr/local/lib/node_modules /usr/local/lib/node_modules\n\
         RUN ln -sf ../lib/node_modules/npm/bin/npm-cli.js /usr/local/bin/npm \\\n    \
         && ln -sf ../lib/node_modules/npm/bin/npx-cli.js /usr/local/bin/npx \\\n    \
         && if [[ -d /usr/local/lib/node_modules/corepack ]]; then \\\n        \
         ln -sf ../lib/node_modules/corepack/dist/corepack.js /usr/local/bin/corepack; \\\n    \
         else \\\n        npm install --global corepack; \\\n    fi \\\n    \
         && corepack enable"
    )
}

fn go(env: &Environment) -> String {
    format!(
        "# Go из официального образа.\n\
         COPY --from=golang:{}-bookworm /usr/local/go /usr/local/go\n\
         ENV PATH=/usr/local/go/bin:$PATH",
        env.versions.go
    )
}

fn rust(env: &Environment) -> String {
    let image = format!("rust:{}-slim-bookworm", env.versions.rust);
    format!(
        "# Rust из официального образа, в нём нет clippy и rustfmt.\n\
         COPY --from={image} /usr/local/rustup /usr/local/rustup\n\
         COPY --from={image} /usr/local/cargo /usr/local/cargo\n\
         ENV RUSTUP_HOME=/usr/local/rustup CARGO_HOME=/usr/local/cargo PATH=/usr/local/cargo/bin:$PATH\n\
         RUN rustup component add clippy rustfmt"
    )
}

fn python() -> String {
    "# Каталог системы и так только для чтения: pip ставит пакеты в домашнюю папку.\n\
     ENV PIP_BREAK_SYSTEM_PACKAGES=1"
        .into()
}

fn pdf() -> String {
    format!("RUN {}", pip_install(&["pypdf".into(), "pdfplumber".into()]))
}

fn pip_install(packages: &[String]) -> String {
    format!("PIP_ROOT_USER_ACTION=ignore python3 -m pip install --no-cache-dir -- {}", words(packages))
}

fn words(items: &[String]) -> String {
    items.iter().map(|i| shell(i)).collect::<Vec<_>>().join(" ")
}

/// Packages from the lists in the config, installed to `/usr/local`.
fn user_packages(env: &Environment) -> Vec<String> {
    let mut out = Vec::new();
    if !env.apt.is_empty() {
        let packages: Vec<_> = env.apt.iter().map(String::as_str).collect();
        out.push(format!("# Пакеты из environment.apt, pip и npm.\n{}", apt_install(&packages)));
    }
    if !env.pip.is_empty() {
        out.push(format!("RUN {}", pip_install(&env.pip)));
    }
    if !env.npm.is_empty() {
        out.push(format!(
            "RUN npm install --global --no-audit --no-fund -- {} \\\n    && npm cache clean --force",
            words(&env.npm)
        ));
    }
    out
}

/// The user's text as it is, but LF-only and without a trailing backslash:
/// that would swallow the next instruction.
fn fragment(raw: &str) -> String {
    let text = raw.replace("\r\n", "\n");
    text.trim_matches('\n').trim_end_matches(['\\', ' ', '\t', '\n']).to_owned()
}

fn user(name: &str, HostIds { uid, gid }: HostIds) -> String {
    format!(
        r#"# Пользователь без прав root. В образе ubuntu uid 1000 уже занят, поэтому
# прежние владельцы этого uid и имени удаляются.
COPY --chmod=0644 mount-points /opt/cage/mount-points
RUN for old in "$(id -nu {uid} 2>/dev/null || true)" {name}; do \
        if [[ -n $old ]] && id "$old" >/dev/null 2>&1; then userdel "$old"; fi; \
    done \
    && {{ getent group {gid} >/dev/null || groupadd --gid {gid} cage; }} \
    && useradd --no-log-init --uid {uid} --gid {gid} --create-home --shell /bin/bash {name} \
    && cd /home/{name} \
    && echo 'if [ -n "$BASH" ] && [ -f ~/.bashrc ]; then . ~/.bashrc; fi' > .profile \
    && mapfile -t dirs < /opt/cage/mount-points \
    && mkdir -p -- "${{dirs[@]}}" \
    && chown -R {uid}:{gid} ."#
    )
}

fn cage_files(modules: &[Module], per_repo_tokens: bool, has_wrappers: bool) -> String {
    let mut out = String::from("COPY --chmod=0644 gitconfig /etc/gitconfig\n");
    if modules.contains(&Module::Chromium) {
        out.push_str("COPY --chmod=0644 chromium-flags /etc/chromium.d/cage\n");
    }
    out.push_str("COPY --chmod=0755 run-agent /usr/local/bin/run-agent");
    if per_repo_tokens && modules.contains(&Module::Gh) {
        out.push_str("\nCOPY --chmod=0755 gh /usr/local/bin/gh");
    }
    if has_wrappers {
        out.push_str("\nCOPY --chmod=0755 bin/ /opt/cage/bin/");
    }
    out
}

fn runtime_env(home: &str, modules: &[Module]) -> String {
    let mut env = vec![format!("PATH=/opt/cage/bin:{home}/.local/bin:{home}/.cargo/bin:{home}/go/bin:$PATH")];
    let mut add = |vars: &[&str]| env.extend(vars.iter().map(|v| v.replace('~', home)));
    for m in modules {
        match m {
            Module::Node => add(&["NPM_CONFIG_PREFIX=~/.local"]),
            // `/tmp` is noexec, and these tools run what they have just built.
            Module::Go => add(&["GOTMPDIR=/var/tmp"]),
            Module::Rust => add(&["CARGO_HOME=~/.cargo", "TMPDIR=/var/tmp"]),
            Module::Chromium => add(&[
                "CHROME_BIN=/usr/bin/chromium",
                "PUPPETEER_EXECUTABLE_PATH=/usr/bin/chromium",
                "PUPPETEER_SKIP_DOWNLOAD=true",
                "PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1",
            ]),
            _ => {}
        }
    }
    format!(
        "# Во время работы: свои программы и кеши живут в домашней папке. Оболочка\n\
         # входа сбрасывает PATH в /etc/profile, последняя строка его возвращает.\n\
         ENV {}\n\
         RUN printf 'export PATH=%q\\n' \"$PATH\" > /etc/profile.d/cage.sh",
        env.join(" \\\n    ")
    )
}
