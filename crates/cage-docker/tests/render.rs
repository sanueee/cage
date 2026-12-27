//! What the generator puts into the compose file and the build contexts.

use cage_core::{
    Config, ProfileName, Route,
    config::{Agent, AgentMode, Isolation, Module, Mount, MountMode},
    paths::home_dir,
};
use cage_docker::{Artifacts, HASH_LABEL, HostIds, RenderError, render};
use serde_yaml_ng::Value;

fn profile() -> ProfileName {
    "work".parse().unwrap()
}

/// The default profile needs a proxy list; direct routing does not.
fn config() -> Config {
    let mut c = Config::default();
    c.routing.default = Route::Direct;
    c
}

fn everything() -> Config {
    let mut c = config();
    c.environment.modules = Module::ALL.to_vec();
    c.environment.apt = vec!["jq".into()];
    c.environment.pip = vec!["requests>=2,<3".into()];
    c.environment.npm = vec!["@scope/tool@^1.2".into()];
    c.environment.dockerfile = "RUN echo custom > /opt/custom".into();
    c.git.per_repo_tokens = true;
    c.agents = vec![
        Agent { command: "claude".into(), mode: AgentMode::Block, alias: Some("ai".into()) },
        Agent { command: "codex".into(), mode: AgentMode::Wrap, alias: None },
    ];
    c
}

fn mount(host: &str, container: &str, mode: MountMode) -> Mount {
    Mount { host: host.into(), container: container.into(), mode }
}

fn build(c: &Config) -> Artifacts {
    render(&profile(), c, HostIds::default()).unwrap()
}

fn compose(c: &Config) -> Value {
    serde_yaml_ng::from_str(&build(c).files["compose.yaml"]).unwrap()
}

/// `KEY=value` and `KEY` entries of a service.
fn env(service: &Value) -> Vec<&str> {
    service["environment"].as_sequence().unwrap().iter().map(|v| v.as_str().unwrap()).collect()
}

fn strings(v: &Value) -> Vec<&str> {
    v.as_sequence().unwrap().iter().map(|v| v.as_str().unwrap()).collect()
}

#[test]
fn the_default_sandbox_is_locked_down() {
    let y = compose(&config());
    assert_eq!(y["name"], "cage-work");
    let s = &y["services"]["sandbox"];
    assert_eq!((&s["image"], &s["container_name"]), (&"cage-work".into(), &"cage-work".into()));
    assert_eq!(strings(&s["networks"]), ["inner"]);
    assert_eq!(y["networks"]["inner"]["internal"], true);
    assert_eq!(s["read_only"], true);
    assert_eq!(strings(&s["cap_drop"]), ["ALL"]);
    assert!(strings(&s["cap_add"]).is_empty());
    assert_eq!(strings(&s["security_opt"]), ["no-new-privileges:true"]);
    assert_eq!(s["user"], "dev");
    assert_eq!(s["working_dir"], "/home/dev");
    assert_eq!(s["mem_limit"], s["memswap_limit"]);
    assert_eq!(s["pids_limit"], 1024);
    assert_eq!(strings(&s["tmpfs"])[0], "/tmp:rw,nosuid,nodev,noexec,size=512m,mode=1777");
    assert_eq!(s["volumes"].as_sequence().unwrap().len(), 1, "only the home volume");
    assert_eq!(s["volumes"][0]["target"], "/home/dev");
    assert_eq!(y["volumes"]["home"]["name"], "cage-work-home");
    for v in ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy"] {
        assert!(env(s).contains(&format!("{v}=http://gate:18080").as_str()), "{v}");
    }
}

#[test]
fn the_config_controls_the_sandbox() {
    let mut c = config();
    c.network.isolation = Isolation::Soft;
    c.security.read_only = false;
    c.security.no_new_privileges = false;
    c.security.tmp_noexec = false;
    c.security.cap_drop = vec!["NET_RAW".into()];
    c.security.cap_add = vec!["CHOWN".into()];
    c.resources.memory = "2GB".into();
    c.resources.tmp_size = "64mb".into();
    c.resources.cpus = 1.5;
    c.volumes.home = "shared".into();
    c.container.workdir = "/work".into();
    let y = compose(&c);
    let s = &y["services"]["sandbox"];
    assert_eq!(strings(&s["networks"]), ["inner", "outer"]);
    assert_eq!(s["read_only"], false);
    assert!(strings(&s["security_opt"]).is_empty());
    assert_eq!((strings(&s["cap_drop"]), strings(&s["cap_add"])), (vec!["NET_RAW"], vec!["CHOWN"]));
    // The kernel rejects `size=64mb`.
    assert_eq!(strings(&s["tmpfs"])[0], "/tmp:rw,nosuid,nodev,size=64m,mode=1777");
    assert_eq!((&s["mem_limit"], &s["cpus"]), (&"2G".into(), &Value::from(1.5)));
    assert_eq!(y["volumes"]["home"]["name"], "shared");
    assert_eq!(s["working_dir"], "/work");
}

#[test]
fn only_the_gate_leaves_the_inner_network_and_knows_the_token() {
    let artifacts = build(&everything());
    let y: Value = serde_yaml_ng::from_str(&artifacts.files["compose.yaml"]).unwrap();
    let (sandbox, gate) = (&y["services"]["sandbox"], &y["services"]["gate"]);
    assert_eq!(strings(&gate["networks"]), ["inner", "outer"]);
    assert_eq!(strings(&gate["cap_drop"]), ["ALL"]);
    assert_eq!(gate["read_only"], true);
    assert_eq!(env(gate), ["CAGE_GATE_TOKEN", "CAGE_HOST_PROXY_PORT", "CAGE_HOST_CLIPBOARD_PORT"]);
    assert!(!env(sandbox).iter().any(|e| e.contains("TOKEN") || e.contains("HOST_")));
    assert!(env(sandbox).contains(&"CAGE_EXPECTED_IP"), "passed through without a value");
    for (path, text) in artifacts.files.iter().filter(|(path, _)| path.starts_with("sandbox/")) {
        assert!(!text.contains("CAGE_GATE_TOKEN"), "{path}");
    }
}

#[test]
fn a_disabled_clipboard_leaves_no_trace() {
    let mut c = config();
    assert!(build(&c).files["gate/haproxy.cfg"].contains("18081"));
    c.clipboard.enabled = false;
    let artifacts = build(&c);
    assert!(!artifacts.files.keys().any(|k| k.contains("xclip") || k.contains("wl-paste")));
    for (path, text) in &artifacts.files {
        assert!(!text.contains("18081") && !text.contains("CLIPBOARD"), "{path}");
    }
    assert!(!artifacts.files["sandbox/Dockerfile"].contains("COPY --chmod=0755 bin/"), "the folder would not exist");
}

#[test]
fn host_paths_reach_compose_unchanged() {
    let mut c = config();
    c.mounts = vec![
        mount("~/my projects", "/home/dev/work/", MountMode::Rw),
        mount(r"C:\Users\Я\a$b", "/win", MountMode::Ro),
        mount("/data/\"q\" #1", "/q", MountMode::Ro),
    ];
    let y = compose(&c);
    let volumes = y["services"]["sandbox"]["volumes"].as_sequence().unwrap();
    let sources: Vec<_> = volumes[1..].iter().map(|v| v["source"].as_str().unwrap()).collect();
    let home = home_dir().unwrap().join("my projects");
    // Compose turns `$$` back into `$`. Windows gets its own separators.
    let last = if cfg!(windows) { r#"\data\"q" #1"# } else { "/data/\"q\" #1" };
    assert_eq!(sources, [home.to_str().unwrap(), r"C:\Users\Я\a$$b", last]);
    for v in &volumes[1..] {
        assert_eq!((&v["type"], &v["bind"]["create_host_path"]), (&"bind".into(), &Value::from(false)));
    }
    assert_eq!((&volumes[1]["target"], &volumes[1]["read_only"]), (&"/home/dev/work".into(), &Value::from(false)));
    assert_eq!(volumes[2]["read_only"], true);
}

#[test]
fn variables_are_quoted_and_override_the_defaults() {
    let mut c = config();
    let vars = [("A", "a \"b\" ${HOME} \\ é: #"), ("NODE_USE_ENV_PROXY", "0"), ("E", ""), ("ESC", "\u{1b}[31m")];
    c.environment.env = vars.map(|(k, v)| (k.to_owned(), v.to_owned())).into();
    let y = compose(&c);
    let env = env(&y["services"]["sandbox"]);
    for wanted in ["A=a \"b\" $${HOME} \\ é: #", "NODE_USE_ENV_PROXY=0", "E=", "ESC=\u{1b}[31m"] {
        assert!(env.contains(&wanted), "{wanted:?}");
    }
    assert!(!env.contains(&"NODE_USE_ENV_PROXY=1"));
}

#[test]
fn hostile_values_stay_data() {
    let mut c = config();
    c.git.user_name = "x\"\n[core]\n\tpager = id".into();
    c.mounts = vec![mount("/a\"\nprivileged: true", "/x", MountMode::Ro)];
    let artifacts = build(&c);
    let y: Value = serde_yaml_ng::from_str(&artifacts.files["compose.yaml"]).unwrap();
    assert!(y["services"]["sandbox"].get("privileged").is_none() && y.get("privileged").is_none());
    let source = y["services"]["sandbox"]["volumes"][1]["source"].as_str().unwrap();
    assert!(source.ends_with("a\"\nprivileged: true"), "{source:?}");
    let gitconfig = &artifacts.files["sandbox/gitconfig"];
    assert!(!gitconfig.lines().any(|l| l.trim_start().starts_with("[core]")), "{gitconfig}");

    // Everything that reaches the Dockerfile is refused before rendering.
    c.environment.apt = vec!["jq; id".into()];
    c.environment.base = "debian\nRUN id".into();
    match render(&profile(), &c, HostIds::default()) {
        Err(RenderError::Invalid(issues)) => {
            let keys: Vec<_> = issues.iter().map(|i| i.key.as_str()).collect();
            assert_eq!(keys, ["environment.base", "environment.apt[0]"]);
        }
        other => panic!("{other:?}"),
    }
}

/// Position of a line in the Dockerfile.
fn at(dockerfile: &str, line: &str) -> usize {
    dockerfile.find(line).unwrap_or_else(|| panic!("no `{line}` in\n{dockerfile}"))
}

#[test]
fn dockerfile_steps_follow_the_config() {
    let d = &build(&everything()).files["sandbox/Dockerfile"];
    let order = [
        "FROM debian:trixie-slim",
        "COPY --from=node:24-bookworm-slim /usr/local/bin/node",
        "COPY --from=golang:1-bookworm /usr/local/go",
        "pip install --no-cache-dir -- pypdf pdfplumber",
        "        jq \\",
        "pip install --no-cache-dir -- 'requests>=2,<3'",
        "npm install --global --no-audit --no-fund -- '@scope/tool@^1.2'",
        "RUN echo custom > /opt/custom",
        "USER root",
        "COPY --chmod=0755 run-agent /usr/local/bin/run-agent",
        "COPY --chmod=0755 bin/ /opt/cage/bin/",
        "ENV PATH=/opt/cage/bin:/home/dev/.local/bin:/home/dev/.cargo/bin:/home/dev/go/bin:$PATH",
        "USER dev",
    ];
    let positions: Vec<_> = order.iter().map(|line| at(d, line)).collect();
    assert!(positions.is_sorted(), "{positions:?}\n{d}");
    assert!(at(d, "ENV RUSTUP_HOME=/usr/local/rustup") < at(d, "CARGO_HOME=/home/dev/.cargo"));

    let plain = &build(&config()).files["sandbox/Dockerfile"];
    for absent in ["node", "golang", "rust", "python", "chromium", "gh "] {
        assert!(!plain.contains(absent), "{absent}\n{plain}");
    }
}

#[test]
fn a_custom_fragment_cannot_swallow_what_follows() {
    let mut c = config();
    c.environment.dockerfile = "RUN echo one \\\r\n  two\r\n# comment\r\nUSER nobody\r\nRUN id \\\r\n".into();
    let d = &build(&c).files["sandbox/Dockerfile"];
    assert!(d.contains("RUN echo one \\\n  two\n# comment\nUSER nobody\nRUN id\n\n#"), "{d}");
    assert!(at(d, "USER nobody") < at(d, "USER root"));
}

#[test]
fn files_have_unix_line_endings() {
    for (path, text) in build(&everything()).files {
        assert!(!text.contains('\r'), "{path}");
        assert!(text.ends_with('\n'), "{path}");
    }
}

#[test]
fn the_user_gets_the_given_ids_and_owns_mount_points() {
    let mut c = config();
    c.container.user = "ann".into();
    c.container.workdir = "/home/ann/src/app".into();
    c.mounts = vec![mount("/a", "/home/ann/.config/gh", MountMode::Ro), mount("/b", "/data", MountMode::Ro)];
    let files = render(&profile(), &c, HostIds { uid: 1234, gid: 100 }).unwrap().files;
    let d = &files["sandbox/Dockerfile"];
    at(d, "--uid 1234 --gid 100 --create-home --shell /bin/bash ann");
    at(d, "chown -R 1234:100 .");
    let dirs: Vec<_> = files["sandbox/mount-points"].lines().collect();
    assert!(dirs.contains(&".config/gh") && dirs.contains(&"src/app"), "{dirs:?}");
    assert!(!dirs.iter().any(|d| d.is_empty() || d.starts_with('/') || d.contains("data")), "{dirs:?}");
}

#[test]
fn the_hash_follows_the_image_only() {
    let base = build(&everything());
    let same = |change: fn(&mut Config)| {
        let mut c = everything();
        change(&mut c);
        build(&c).image_hash == base.image_hash
    };
    assert!(same(|_| ()));
    assert!(same(|c| c.mounts = vec![mount("/a", "/home/dev/a", MountMode::Rw)]));
    assert!(same(|c| c.environment.env = [("A".into(), "b".into())].into()));
    assert!(same(|c| c.resources.memory = "8g".into()));
    assert!(same(|c| c.security.read_only = false));
    assert!(same(|c| c.network.isolation = Isolation::Soft));
    assert!(same(|c| c.volumes.home = "other".into()));
    assert!(same(|c| c.container.workdir = "/home/dev/x".into()));

    assert!(!same(|c| c.environment.base = "debian:bookworm-slim".into()));
    assert!(!same(|c| c.environment.versions.go = "1.26".into()));
    assert!(!same(|c| c.environment.dockerfile.push_str("\nRUN id")));
    assert!(!same(|c| c.agents[1].mode = AgentMode::Block));
    assert!(!same(|c| c.git.user_name = "Ann".into()));
    assert!(!same(|c| c.clipboard.enabled = false), "the gate is an image too");
    let other_ids = render(&profile(), &everything(), HostIds { uid: 501, gid: 20 }).unwrap();
    assert_ne!(other_ids.image_hash, base.image_hash);

    // Both images carry it.
    let y = compose(&everything());
    for service in ["sandbox", "gate"] {
        assert_eq!(y["services"][service]["build"]["labels"][HASH_LABEL], base.image_hash.as_str());
    }
}

#[test]
fn profiles_never_share_names() {
    let names = |profile: &str| {
        let files = render(&profile.parse().unwrap(), &config(), HostIds::default()).unwrap().files;
        let y: Value = serde_yaml_ng::from_str(&files["compose.yaml"]).unwrap();
        ["sandbox", "gate"].map(|s| (y["services"][s]["image"].clone(), y["services"][s]["container_name"].clone()))
    };
    let (work, work_gate) = (names("work"), names("work-gate"));
    assert_ne!(work[1].0, work_gate[0].0);
    assert_ne!(work[1].1, work_gate[0].1);
}
