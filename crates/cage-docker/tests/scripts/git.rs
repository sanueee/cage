//! `/etc/gitconfig` as the real git reads it.

use crate::{Image, run, stdout};

/// Runs git with the generated file as its only configuration.
fn git(image: &Image, args: &[&str]) -> String {
    let out = run(image
        .command("git")
        .args(args)
        .env("GIT_CONFIG_SYSTEM", image.path("local/gitconfig"))
        .env("GIT_CONFIG_GLOBAL", "/dev/null"));
    assert!(out.status.success(), "{args:?}: {out:?}");
    stdout(&out).trim_end().to_owned()
}

#[test]
fn names_survive_quoting() {
    let name = "Аня \"q\" \\ # ; $HOME `id`";
    let image = Image::new(|c| {
        c.git.user_name = name.into();
        c.git.user_email = "a@example.com".into();
    });
    assert_eq!(git(&image, &["config", "user.name"]), name);
    assert_eq!(git(&image, &["config", "user.email"]), "a@example.com");
}

#[test]
fn github_goes_through_https_with_a_token_per_repository() {
    let image = Image::new(|_| ());
    assert_eq!(git(&image, &["config", "credential.helper"]), "store");
    assert_eq!(git(&image, &["config", "--type=bool", "credential.useHttpPath"]), "true");
    git(&image, &["init", "-q", "repo"]);
    for url in ["git@github.com:owner/app.git", "ssh://git@github.com/owner/app.git"] {
        assert_eq!(git(&image, &["ls-remote", "--get-url", url]), "https://github.com/owner/app.git");
    }

    let plain = Image::new(|c| c.git.per_repo_tokens = false);
    assert_eq!(git(&plain, &["config", "--list", "--system"]), "safe.directory=*");
}
