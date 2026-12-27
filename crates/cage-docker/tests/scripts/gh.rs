//! The `gh` wrapper picks the token of the right repository.

use std::fs;

use crate::{Image, run, stderr, stdout};

const CREDENTIALS: &str = "\
https://me:other-host@example.com/owner/app
https://me:whole-host@github.com
https://only-a-name@github.com/owner/app
https://me:tok-app@github.com/Owner/App.git
https://me:tok%2Dlib%25%5C@github.com/owner/lib\r
https://me:second@github.com/owner/app";

fn image() -> Image {
    let image = Image::new(|_| ());
    // The real gh and git: one reports what it was given, the other knows
    // the origin of the current folder.
    image.script("usr/gh", "#!/bin/bash\necho \"token=${GH_TOKEN-none}\"\nprintf 'arg=%s\\n' \"$@\"\n");
    image.script("usr/git", "#!/bin/bash\n[[ \"$*\" == 'remote get-url origin' ]] && cat ~/origin 2>/dev/null\n");
    fs::write(image.path("home/.git-credentials"), CREDENTIALS).unwrap();
    image
}

/// Token the real gh sees; checks that the arguments arrive untouched.
fn token(image: &Image, args: &[&str], env: &[(&str, &str)]) -> String {
    let out = run(image.command("gh").args(args).envs(env.iter().copied()));
    assert!(out.status.success(), "{out:?}");
    assert_eq!(stderr(&out), "", "{args:?}");
    let (token, rest) = stdout(&out).split_once('\n').unwrap();
    let shown: Vec<_> = rest.lines().collect();
    let expected: Vec<_> = args.iter().map(|a| format!("arg={a}")).collect();
    assert_eq!(shown, if args.is_empty() { vec!["arg=".to_owned()] } else { expected });
    token.strip_prefix("token=").unwrap().to_owned()
}

#[test]
fn every_spelling_of_the_repository_option() {
    let image = image();
    for args in [
        &["pr", "list", "-R", "owner/app"][..],
        &["pr", "list", "-Rowner/app"],
        &["pr", "list", "-R=owner/app"],
        &["pr", "list", "--repo", "owner/app"],
        &["pr", "list", "--repo=owner/app"],
        &["-R", "OWNER/App", "pr", "list"],
        &["pr", "list", "-R", "github.com/owner/app"],
        &["pr", "list", "-R", "GitHub.com/owner/app"],
        &["pr", "list", "-R", "https://github.com/owner/app"],
        &["pr", "list", "-R", "https://github.com/owner/app.git"],
        &["pr", "list", "-R", "https://www.github.com/owner/app/"],
        &["pr", "list", "-R", "https://me@github.com:443/owner/app"],
        &["pr", "list", "-R", "ssh://git@github.com/owner/app.git"],
        &["pr", "list", "-R", "git@github.com:owner/app.git"],
        &["pr", "list", "-R", "owner/lib", "--repo", "owner/app"],
        &["pr", "create", "--title", "a b", "--body", "", "-R", "owner/app"],
    ] {
        assert_eq!(token(&image, args, &[]), "tok-app", "{args:?}");
    }
}

#[test]
fn other_repositories_and_hosts_get_no_token() {
    let image = image();
    fs::write(image.path("home/origin"), "https://github.com/owner/app\n").unwrap();
    for repo in [
        "owner/unknown",
        "example.com/owner/app",
        "https://example.com/owner/app",
        "https://github.com.example.com/owner/app",
        "https://github.com@example.com/owner/app",
        "git@example.com:owner/app",
        "https://github.com/owner/app/pull/1",
        "owner",
        "own*/app",
        "owner/ap.",
    ] {
        assert_eq!(token(&image, &["pr", "list", "-R", repo], &[]), "none", "{repo}");
    }
    assert_eq!(token(&image, &["pr", "list", "-R", "owner/app"], &[("GH_HOST", "example.com")]), "none");
}

#[test]
fn the_password_is_decoded() {
    assert_eq!(token(&image(), &["pr", "list", "-R", "owner/lib"], &[]), "tok-lib%\\");
}

#[test]
fn the_option_beats_the_variable_and_the_variable_beats_origin() {
    let image = image();
    fs::write(image.path("home/origin"), "https://github.com/owner/lib.git\n").unwrap();
    let app = [("GH_REPO", "owner/app")];
    assert_eq!(token(&image, &["pr", "list", "-R", "owner/lib"], &app), "tok-lib%\\");
    assert_eq!(token(&image, &["pr", "list"], &app), "tok-app");
    assert_eq!(token(&image, &["pr", "list"], &[("GH_REPO", "github.com/owner/app")]), "tok-app");
    assert_eq!(token(&image, &["pr", "list"], &[]), "tok-lib%\\");
    assert_eq!(token(&image, &[], &[]), "tok-lib%\\");
}

#[test]
fn forms_of_origin() {
    let image = image();
    for origin in [
        "https://github.com/Owner/App",
        "https://github.com/owner/app.git",
        "https://me@github.com/owner/app.git",
        "git@github.com:owner/app.git",
        "git@github.com:owner/app",
        "ssh://git@github.com/owner/app.git",
        "ssh://git@github.com:22/owner/app",
        "ssh://git@ssh.github.com:443/owner/app.git",
    ] {
        fs::write(image.path("home/origin"), format!("{origin}\n")).unwrap();
        assert_eq!(token(&image, &["pr", "list"], &[]), "tok-app", "{origin}");
    }
    for origin in ["/srv/git/app.git", "../app", "https://example.com/owner/app.git", ""] {
        fs::write(image.path("home/origin"), format!("{origin}\n")).unwrap();
        assert_eq!(token(&image, &["pr", "list"], &[]), "none", "{origin}");
    }
}

#[test]
fn arguments_after_a_double_dash_are_not_options() {
    let image = image();
    assert_eq!(token(&image, &["alias", "x", "--", "-R", "owner/app"], &[]), "none");
    assert_eq!(token(&image, &["pr", "-R", "owner/lib", "--", "-R", "owner/app"], &[]), "tok-lib%\\");
}

#[test]
fn an_explicit_token_wins() {
    let image = image();
    let args = ["pr", "list", "-R", "owner/app"];
    assert_eq!(token(&image, &args, &[("GH_TOKEN", "mine")]), "mine");
    // gh reads GITHUB_TOKEN itself.
    assert_eq!(token(&image, &args, &[("GITHUB_TOKEN", "mine")]), "none");
    assert_eq!(token(&image, &args, &[("GH_TOKEN", "")]), "tok-app");
}

#[test]
fn missing_credentials_and_odd_arguments_do_no_harm() {
    let image = image();
    assert_eq!(token(&image, &["pr", "list", "-R"], &[]), "none");
    assert_eq!(token(&image, &["pr", "list", "--repo="], &[]), "none");
    assert_eq!(token(&image, &["api", "$(id)", "-R", "`id`/$HOME"], &[]), "none");
    fs::remove_file(image.path("home/.git-credentials")).unwrap();
    assert_eq!(token(&image, &["pr", "list", "-R", "owner/app"], &[]), "none");
}
