//! The docker CLI wrapper against a fake `docker` that records its calls.
#![cfg(unix)]

use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::PathBuf,
    sync::LazyLock,
};

use cage_core::ProfileName;
use cage_docker::{Docker, EngineError, SessionEnv};
use cage_net::GateToken;

/// One script for all tests: writing it again while another test starts a
/// process would make the kernel refuse to run it. Every test has a link to
/// it, and the folder of the link holds the answers and the record.
static SCRIPT: LazyLock<PathBuf> = LazyLock::new(|| {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("fake-docker-{}", std::process::id()));
    fs::write(
        &path,
        r#"#!/bin/sh
here=$(dirname "$0")
echo "$*" >> "$here/calls"
env > "$here/env"
case "$1 $2" in "compose version") name=compose-version ;; *) name=answer ;; esac
cat "$here/$name.out" 2>/dev/null
cat "$here/$name.err" >&2 2>/dev/null
exit "$(cat "$here/$name.code" 2>/dev/null || echo 0)"
"#,
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
});

struct Fake {
    dir: tempfile::TempDir,
    docker: Docker,
}

impl Fake {
    fn new(stdout: &str, stderr: &str, code: i32) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("docker");
        symlink(&*SCRIPT, &bin).unwrap();
        let fake = Self { dir, docker: Docker { bin } };
        fake.answer("answer", stdout, stderr, code);
        fake.answer("compose-version", "v2.40.0\n", "", 0);
        fake
    }

    fn answer(&self, name: &str, stdout: &str, stderr: &str, code: i32) {
        for (kind, text) in [("out", stdout), ("err", stderr), ("code", &code.to_string())] {
            fs::write(self.dir.path().join(format!("{name}.{kind}")), text).unwrap();
        }
    }

    fn calls(&self) -> Vec<String> {
        let text = fs::read_to_string(self.dir.path().join("calls")).unwrap_or_default();
        text.lines().map(String::from).collect()
    }

    fn env(&self, name: &str) -> Option<String> {
        let text = fs::read_to_string(self.dir.path().join("env")).unwrap();
        text.lines().find_map(|l| l.strip_prefix(&format!("{name}=")).map(String::from))
    }
}

fn profile() -> ProfileName {
    "work".parse().unwrap()
}

fn session() -> SessionEnv {
    SessionEnv { token: GateToken::random(), proxy_port: 5001, clipboard_port: Some(5002), expected_ip: None }
}

fn message(e: EngineError) -> String {
    match e {
        EngineError::Failed { message, .. } => message,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn info_reads_the_engine() {
    let json = r#"{"ServerVersion":"28.1.1","OperatingSystem":"OrbStack","OSType":"linux","NCPU":8,"MemTotal":17179869184,"ClientInfo":{}}"#;
    let info = Fake::new(json, "", 0).docker.info().await.unwrap();
    assert_eq!((info.server_version.as_str(), info.compose_version.as_str()), ("28.1.1", "2.40.0"));
    assert_eq!((info.platform.as_str(), info.cpus, info.memory_bytes), ("OrbStack", 8, 16 << 30));
}

#[tokio::test]
async fn info_explains_what_is_wrong() {
    let info =
        async |stdout: &str, stderr: &str, code| Fake::new(stdout, stderr, code).docker.info().await.unwrap_err();
    for stderr in [
        "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?",
        "failed to connect to the docker API at unix:///x.sock; check if the path is correct",
        "error during connect: open //./pipe/dockerDesktopLinuxEngine: The system cannot find the file specified.",
    ] {
        assert!(matches!(info("", stderr, 1).await, EngineError::NotRunning), "{stderr}");
    }
    // Older versions exit with 0 and put the problem into the JSON.
    let old = r#"{"ServerErrors":["Cannot connect to the Docker daemon at unix:///x"]}"#;
    assert!(matches!(info(old, "", 0).await, EngineError::NotRunning));
    assert!(matches!(info(r#"{"OSType":"windows"}"#, "", 0).await, EngineError::WindowsContainers));
    assert!(message(info("", "permission denied", 1).await).contains("permission denied"));

    let fake = Fake::new(r#"{"OSType":"linux"}"#, "", 0);
    fake.answer("compose-version", "", "docker: unknown command: docker compose", 1);
    assert!(matches!(fake.docker.info().await, Err(EngineError::NoCompose)));
    let absent = Docker { bin: "/nonexistent/docker".into() };
    assert!(matches!(absent.info().await, Err(EngineError::NotInstalled)));
}

#[tokio::test]
async fn image_hash_needs_both_images_from_one_build() {
    let hash =
        async |stdout: &str, stderr: &str, code| Fake::new(stdout, stderr, code).docker.image_hash(&profile()).await;
    assert_eq!(hash("abc\nabc\n", "", 0).await.unwrap().as_deref(), Some("abc"));
    assert_eq!(hash("abc\nold\n", "", 0).await.unwrap().as_deref(), Some(""));
    assert_eq!(hash("abc\n", "Error response from daemon: No such image: cage-work:gate", 1).await.unwrap(), None);
    assert!(hash("", "something else", 1).await.is_err());
}

#[tokio::test]
async fn up_passes_secrets_through_the_environment_only() {
    let fake = Fake::new("", "", 0);
    let env = session();
    fake.docker.up(&profile(), "/state/build".as_ref(), &env).await.unwrap();
    assert_eq!(
        fake.calls(),
        ["compose --project-name cage-work --project-directory /state/build --file /state/build/compose.yaml \
          --ansi never up --detach --wait --wait-timeout 60 --force-recreate --no-build --remove-orphans"]
    );
    assert_eq!(fake.env("CAGE_GATE_TOKEN").as_deref(), Some(env.token.expose()));
    assert_eq!(fake.env("CAGE_HOST_PROXY_PORT").as_deref(), Some("5001"));
    assert_eq!(fake.env("CAGE_HOST_CLIPBOARD_PORT").as_deref(), Some("5002"));
    assert_eq!(fake.env("CAGE_EXPECTED_IP"), None);
}

#[tokio::test]
async fn a_failure_shows_the_end_of_stderr_without_the_token() {
    let env = session();
    let noise: String = (0..50).map(|i| format!("Container {i} Creating\n")).collect();
    let stderr = format!("{noise}\nError response from daemon: bad value {}\n", env.token.expose());
    let fake = Fake::new("", &stderr, 1);
    let text = message(fake.docker.up(&profile(), "/b".as_ref(), &env).await.unwrap_err());
    assert!(text.ends_with("Error response from daemon: bad value ***"), "{text}");
    assert_eq!(text.lines().count(), 8);
    let silent = Fake::new("", "", 1).docker.down(&profile()).await.unwrap_err();
    assert!(!message(silent).is_empty());
}

#[tokio::test]
async fn build_and_down() {
    let fake = Fake::new("", "", 0);
    fake.docker.build(&profile(), "/b".as_ref(), false).await.unwrap();
    fake.docker.build(&profile(), "/b".as_ref(), true).await.unwrap();
    fake.docker.down(&profile()).await.unwrap();
    let compose = "compose --project-name cage-work";
    assert_eq!(
        fake.calls(),
        [
            format!("{compose} --project-directory /b --file /b/compose.yaml build"),
            format!("{compose} --project-directory /b --file /b/compose.yaml build --no-cache --pull"),
            format!("{compose} --ansi never down --remove-orphans --timeout 2"),
        ]
    );
    let failed = Fake::new("", "", 17).docker.build(&profile(), "/b".as_ref(), false).await.unwrap_err();
    assert!(message(failed).contains("17"));
}

#[tokio::test]
async fn state_of_the_container() {
    assert!(Fake::new("0123abcd\n", "", 0).docker.is_running(&profile()).await.unwrap());
    assert!(!Fake::new("", "", 0).docker.is_running(&profile()).await.unwrap());

    let open = async |stdout: &str, stderr: &str, code| {
        Fake::new(stdout, stderr, code).docker.open_terminals(&profile()).await
    };
    assert_eq!(open("[\"a\",\"b\"]\n", "", 0).await.unwrap(), 2);
    assert_eq!(open("null\n", "", 0).await.unwrap(), 0);
    assert_eq!(open("", "Error response from daemon: No such container: cage-work", 1).await.unwrap(), 0);
}

#[tokio::test]
async fn finds_a_way_around_the_bridge() {
    const HEAD: &str = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n";
    const SUBNET: &str = "eth0\t000013AC\t00000000\t0001\t0\t0\t0\t0000FFFF\t0\t0\t0\n";
    const DEFAULT: &str = "eth0\t00000000\t010013AC\t0003\t0\t0\t0\t00000000\t0\t0\t0\n";
    let v6 = |prefix: &str, hop: &str, flags: &str, dev: &str| {
        let zero = "0".repeat(32);
        format!("{zero} {prefix} {zero} 00 {hop:0>32} ffffffff 00000001 00000000 {flags} {dev:>8}\n")
    };
    let refused = v6("00", "0", "00200200", "lo");
    let opened = v6("00", "fd000000000000000000000000000001", "00450003", "eth0");
    let subnet = v6("40", "0", "00000001", "eth0");
    for (table, leaks) in [
        (format!("{HEAD}{SUBNET}"), false),
        (format!("{HEAD}{SUBNET}{subnet}{refused}"), false),
        (format!("{HEAD}{DEFAULT}{SUBNET}"), true),
        (format!("{HEAD}{SUBNET}{refused}{opened}"), true),
    ] {
        let fake = Fake::new(&table, "", 0);
        assert_eq!(fake.docker.has_default_route(&profile()).await.unwrap(), leaks, "{table}");
    }
    // Not being able to look is not the same as finding nothing.
    assert!(Fake::new("", "no such file", 1).docker.has_default_route(&profile()).await.is_err());
}

#[tokio::test]
async fn exec_keeps_arguments_and_the_exit_code() {
    let fake = Fake::new("", "", 42);
    let argv = ["run-agent", "claude", "--tty", "a  b; id"].map(String::from);
    let status = fake.docker.exec(&profile(), &argv).await.unwrap();
    assert_eq!(status.code(), Some(42));
    let calls = fake.calls();
    assert!(calls[0].starts_with("exec --interactive "), "{calls:?}");
    assert!(calls[0].ends_with(" cage-work run-agent claude --tty a  b; id"), "{calls:?}");
}

#[tokio::test]
async fn remove_takes_the_volume_only_when_asked() {
    let fake = Fake::new("", "", 0);
    fake.docker.remove(&profile(), None).await.unwrap();
    assert_eq!(fake.calls()[1..], ["image rm --force cage-work cage-work:gate"]);
    fake.docker.remove(&profile(), Some("cage-work-home")).await.unwrap();
    assert_eq!(fake.calls().last().unwrap(), "volume rm --force cage-work-home");
}
