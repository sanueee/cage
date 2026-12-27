//! `compose.yaml`: everything that can change without rebuilding the images.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use cage_core::{
    Config, ProfileName,
    config::{Isolation, MountMode},
    paths::expand_home,
    validate::check_container_path,
};

use crate::{GATE_HOST, GATE_PROXY_PORT, HASH_LABEL, quote::yaml};

pub fn render(profile: &ProfileName, cfg: &Config, image_hash: &str) -> String {
    let project = profile.project();
    let volume = if cfg.volumes.home.is_empty() { format!("{project}-home") } else { cfg.volumes.home.clone() };
    format!(
        r"# Создано cage из профиля, правки будут потеряны.
name: {name}

services:
{sandbox}
{gate}
networks:
  # Без выхода наружу: отсюда виден только шлюз.
  inner:
    internal: true
  # Через неё шлюз достаёт до хоста.
  outer: {{}}

volumes:
  # Домашняя папка переживает перезапуск и пересборку.
  home:
    name: {volume}
",
        name = yaml(&project),
        sandbox = sandbox(&project, cfg, image_hash),
        gate = gate(&project, cfg, image_hash),
        volume = yaml(&volume),
    )
}

/// The part of the names and tags that profile names cannot contain (`:` and
/// `_`) keeps the gate of `work` apart from the sandbox of `work-gate`.
fn gate(project: &str, cfg: &Config, image_hash: &str) -> String {
    let clipboard = if cfg.clipboard.enabled { "\n      - CAGE_HOST_CLIPBOARD_PORT" } else { "" };
    format!(
        r#"  # Шлюз: передаёт соединения песочницы мосту на хосте.
  gate:
    image: {image}
    container_name: {container}
    build:
      context: ./gate
      labels:
        {HASH_LABEL}: {hash}
    pull_policy: never
    # SIGUSR1 из образа ждёт закрытия всех туннелей.
    stop_signal: SIGTERM
    stop_grace_period: 2s
    networks: [inner, outer]
    extra_hosts: ["host.docker.internal:host-gateway"]
    # Только имена: значения cage start передаёт через своё окружение.
    environment:
      - CAGE_GATE_TOKEN
      - CAGE_HOST_PROXY_PORT{clipboard}
    read_only: true
    cap_drop: ["ALL"]
    security_opt: ["no-new-privileges:true"]
    mem_limit: 256m
    memswap_limit: 256m
    cpus: 1
    pids_limit: 64
"#,
        hash = yaml(image_hash),
        image = yaml(&format!("{project}:gate")),
        container = yaml(&format!("{project}_gate")),
    )
}

fn sandbox(project: &str, cfg: &Config, image_hash: &str) -> String {
    let (sec, res) = (&cfg.security, &cfg.resources);
    let networks = match cfg.network.isolation {
        Isolation::Strict => "[inner]",
        Isolation::Soft => "[inner, outer]",
    };
    let security_opt = if sec.no_new_privileges { r#"["no-new-privileges:true"]"# } else { "[]" };
    let noexec = if sec.tmp_noexec { ",noexec" } else { "" };
    let tmpfs =
        |path: &str, flags: &str, size: &str| yaml(&format!("{path}:rw,nosuid,nodev{flags},size={size},mode=1777"));
    format!(
        r#"  # Песочница: здесь работают оболочка и агенты.
  sandbox:
    image: {name}
    container_name: {name}
    build:
      context: ./sandbox
      labels:
        {HASH_LABEL}: {hash}
    # Образ собирает cage build, в реестре его нет.
    pull_policy: never
    depends_on: [gate]
    init: true
    command: ["sleep", "infinity"]
    stop_grace_period: 2s
    hostname: {hostname}
    user: {user}
    working_dir: {workdir}
    networks: {networks}
    read_only: {read_only}
    cap_drop: {cap_drop}
    cap_add: {cap_add}
    security_opt: {security_opt}
    mem_limit: {memory}
    # Равен mem_limit: без подкачки.
    memswap_limit: {memory}
    cpus: {cpus}
    pids_limit: {pids}
    shm_size: {shm}
    tmpfs:
      - {tmp}
      - {run}
      # Отсюда программы запускаются: go и cargo собирают и выполняют тесты
      # во временной папке.
      - {var_tmp}
    volumes:
{volumes}
    environment:
{environment}
"#,
        name = yaml(project),
        hash = yaml(image_hash),
        hostname = yaml(&cfg.container.hostname),
        user = yaml(&cfg.container.user),
        workdir = yaml(&cfg.container.effective_workdir()),
        read_only = sec.read_only,
        cap_drop = list(&sec.cap_drop),
        cap_add = list(&sec.cap_add),
        memory = yaml(size(&res.memory)),
        cpus = res.cpus,
        pids = res.pids_limit,
        shm = yaml(size(&res.shm_size)),
        tmp = tmpfs("/tmp", noexec, size(&res.tmp_size)),
        run = tmpfs("/run", noexec, "16m"),
        var_tmp = tmpfs("/var/tmp", "", size(&res.tmp_size)),
        volumes = volumes(cfg),
        environment = environment(cfg),
    )
}

fn environment(cfg: &Config) -> String {
    let proxy = format!("http://{GATE_HOST}:{GATE_PROXY_PORT}");
    let mut env = BTreeMap::new();
    for name in ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy"] {
        env.insert(name, proxy.clone());
    }
    for name in ["NO_PROXY", "no_proxy"] {
        env.insert(name, "localhost,127.0.0.1,::1".into());
    }
    // Node ignores the proxy variables unless it is told to use them.
    env.insert("NODE_USE_ENV_PROXY", "1".into());
    env.insert("CAGE_IP_CHECK_URL", cfg.network.ip_check_url.clone());
    env.insert("CAGE_CONNECT_TIMEOUT", cfg.network.connect_timeout_secs.to_string());
    let mut out = String::new();
    if cfg.clipboard.enabled {
        // Gemini CLI looks for xclip only in an X11 session. `DISPLAY` stays
        // unset: programs would take it for a screen they can open windows on.
        env.insert("XDG_SESSION_TYPE", "x11".into());
        out.push_str(
            "      # XDG_SESSION_TYPE нужна агентам, чтобы вставка картинок искала xclip.\n\
             \x20     # DISPLAY не задана намеренно: экрана в контейнере нет.\n",
        );
    }
    env.extend(cfg.environment.env.iter().map(|(name, value)| (name.as_str(), value.clone())));
    for (name, value) in env {
        out.push_str(&format!("      - {}\n", yaml(&format!("{name}={value}"))));
    }
    out.push_str("      # Значение cage start передаёт через своё окружение.\n      - CAGE_EXPECTED_IP");
    out
}

fn volumes(cfg: &Config) -> String {
    let mut out =
        format!("      - type: volume\n        source: home\n        target: {}", yaml(&cfg.container.home()));
    for m in &cfg.mounts {
        out.push_str(&format!(
            "\n      - type: bind\n        source: {}\n        target: {}\n        read_only: {}\n        \
             bind:\n          create_host_path: false",
            yaml(&host_path(&m.host)),
            yaml(check_container_path(&m.container).unwrap_or(&m.container)),
            m.mode == MountMode::Ro,
        ));
    }
    out
}

/// Rebuilding the path from its components gives it the separators of the
/// host OS: `~/work` on Windows would otherwise mix both kinds.
fn host_path(raw: &str) -> String {
    let path: PathBuf = expand_home(Path::new(raw.trim())).components().collect();
    path.to_string_lossy().into_owned()
}

/// The kernel understands `512m`, but not the `512mb` that Docker accepts.
fn size(raw: &str) -> &str {
    raw.trim().trim_end_matches(['b', 'B'])
}

/// YAML list of strings in one line.
fn list(items: &[String]) -> String {
    format!("[{}]", items.iter().map(|i| yaml(i)).collect::<Vec<_>>().join(", "))
}
