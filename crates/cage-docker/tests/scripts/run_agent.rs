//! The pre-flight and the wrappers around agents.

use std::{net::TcpListener, process::Output};

use crate::{Image, Server, run, stderr, stdout};

/// An image with agents that report how they were started.
fn image() -> Image {
    let image = Image::new(|_| ());
    for name in ["claude", "codex", "lonely"] {
        image.script(&format!("usr/{name}"), &format!("#!/bin/bash\necho \"{name} ran:\" \"$@\"\n"));
    }
    image
}

fn start(image: &Image, program: &str, args: &[&str], port: u16, env: &[(&str, &str)]) -> Output {
    run(image
        .command(program)
        .args(args)
        .env("HTTP_PROXY", format!("http://localhost:{port}"))
        .env("NO_PROXY", "localhost,ip.test")
        .env("CAGE_IP_CHECK_URL", "http://ip.test/")
        .env("CAGE_CONNECT_TIMEOUT", "5")
        .envs(env.iter().copied()))
}

/// A port nobody listens on.
fn closed_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

#[test]
fn a_working_network_starts_the_program() {
    let image = image();
    let proxy = Server::ok("203.0.113.7\n");
    let out = start(&image, "run-agent", &["claude", "a b", "--", "-x"], proxy.port, &[]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(stdout(&out), "claude ran: a b -- -x\n");
    assert_eq!(stderr(&out).lines().filter(|l| l.starts_with("[ ok ] ")).count(), 4, "{}", stderr(&out));
    assert!(stderr(&out).contains("203.0.113.7"));
    // Asked through the proxy, although NO_PROXY lists the name.
    assert_eq!(proxy.requests(), ["GET http://ip.test/ HTTP/1.1"]);
}

#[test]
fn the_exit_code_is_that_of_the_program() {
    let image = image();
    image.script("usr/fails", "#!/bin/bash\nexit 42\n");
    let out = start(&image, "run-agent", &["fails"], Server::ok("203.0.113.7").port, &[]);
    assert_eq!(out.status.code(), Some(42));
}

#[test]
fn answers_with_an_address() {
    let image = image();
    for (body, shown) in [
        ("203.0.113.7", "203.0.113.7"),
        (" 203.0.113.7\r\n", "203.0.113.7"),
        ("{\"country\": \"NL\", \"ip\" : \"203.0.113.7\"}", "203.0.113.7"),
        ("{\n  \"ip\": \"2001:DB8::7\"\n}", "2001:db8::7"),
    ] {
        let out = start(&image, "run-agent", &["claude"], Server::ok(body).port, &[]);
        assert!(out.status.success() && stderr(&out).contains(shown), "{body:?}: {out:?}");
    }
}

#[test]
fn anything_else_is_refused_and_not_shown() {
    let image = image();
    let huge = "9".repeat(20_000);
    for body in ["", "999.1.1.1", "<html>evil</html>", "\u{1b}]0;evil\u{7}", "{\"ip\": \"\u{1b}[31mevil\"}", &huge] {
        let out = start(&image, "run-agent", &["claude"], Server::ok(body).port, &[]);
        assert_eq!((out.status.code(), stdout(&out)), (Some(1), ""), "{body:.40}");
        let shown = stderr(&out);
        assert!(shown.contains("[fail] 4/4") && !shown.contains("evil") && !shown.contains('\u{1b}'), "{shown}");
        assert!(shown.len() < 1000);
    }
}

#[test]
fn another_address_is_only_a_warning() {
    let image = image();
    let proxy = Server::ok("203.0.113.7");
    let out = start(&image, "run-agent", &["claude"], proxy.port, &[("CAGE_EXPECTED_IP", "203.0.113.9")]);
    assert!(out.status.success());
    let warning = stderr(&out).lines().find(|l| l.starts_with("[warn]")).unwrap();
    assert!(warning.contains("203.0.113.7") && warning.contains("203.0.113.9"), "{warning}");
    let out = start(&image, "run-agent", &["claude"], proxy.port, &[("CAGE_EXPECTED_IP", "203.0.113.7")]);
    assert!(!stderr(&out).contains("[warn]"));
}

#[test]
fn every_failure_names_the_step_and_the_way_out() {
    let image = image();
    let refusal = Server::new("HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n");
    let silent = Server::new("");
    let https = [("CAGE_IP_CHECK_URL", "https://ip.test/")];
    type Env<'a> = &'a [(&'a str, &'a str)];
    let cases: [(u16, Env, &str, &str); 7] = [
        (1, &[("HTTP_PROXY", "")], "1/4", "cage attach"),
        (1, &[("HTTP_PROXY", "socks5://u:hunter2@h:1")], "1/4", "cage attach"),
        (1, &[("HTTP_PROXY", "http://no-such-host.invalid:1")], "2/4", "cage start"),
        (closed_port(), &[], "3/4", "cage start"),
        // The gate accepts, but the bridge behind it is gone.
        (silent.port, &[], "4/4 the bridge on the host does not answer", "cage start"),
        (refusal.port, &[], "response code 502", "cage logs --failed"),
        (refusal.port, &https, "(code 502)", "cage logs --failed"),
    ];
    for (port, env, what, hint) in cases {
        let out = start(&image, "run-agent", &["claude"], port, env);
        let shown = stderr(&out);
        assert_eq!((out.status.code(), stdout(&out)), (Some(1), ""), "{env:?} {shown}");
        assert!(shown.contains("[fail]") && shown.contains(what) && shown.contains(hint), "{env:?} {shown}");
        assert!(!shown.contains("hunter2"));
    }
}

#[test]
fn wrappers_check_the_network_once() {
    let image = image();
    let proxy = Server::ok("203.0.113.7");
    // `codex` starts `claude`, which is blocked outside of a checked tree.
    image.script("usr/codex", "#!/bin/bash\necho codex\nclaude nested\n");
    let out = start(&image, "codex", &[], proxy.port, &[]);
    assert_eq!(stdout(&out), "codex\nclaude ran: nested\n", "{out:?}");
    assert_eq!(proxy.requests().len(), 1);
    let out = start(&image, "ai", &["x"], proxy.port, &[]);
    assert_eq!(stdout(&out), "claude ran: x\n");
    assert_eq!(proxy.requests().len(), 2);
}

#[test]
fn a_blocked_agent_names_the_command_to_use() {
    let image = image();
    let proxy = Server::ok("203.0.113.7");
    for (program, hint) in [("claude", "type: ai"), ("lonely", "type: run-agent lonely")] {
        let out = start(&image, program, &[], proxy.port, &[]);
        assert_eq!((out.status.code(), stdout(&out)), (Some(126), ""));
        assert!(stderr(&out).contains(hint), "{out:?}");
    }
    assert!(proxy.requests().is_empty());
}

#[test]
fn unknown_programs_and_missing_arguments() {
    let image = image();
    let out = start(&image, "run-agent", &["no-such-\u{1b}[31mprogram"], 1, &[]);
    assert_eq!(out.status.code(), Some(127));
    assert!(stderr(&out).contains("cage build") && !stderr(&out).contains('\u{1b}'), "{out:?}");
    assert_eq!(start(&image, "run-agent", &[], 1, &[]).status.code(), Some(2));
}
