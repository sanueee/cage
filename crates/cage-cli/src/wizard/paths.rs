//! Host folder logic: completion, the suggested place in the container and
//! the immediate check of a single mount.

use std::path::Path;

use cage_core::{
    Config, Paths, SecretRef,
    config::Mount,
    paths::{expand_home, home_dir},
    validate::{self, Issue, Severity},
};

/// Directories (or everything, for a file prompt) that continue the typed
/// path. The spelling of the typed part, including `~`, is kept.
pub fn suggest(input: &str, with_files: bool) -> Vec<String> {
    let input = input.trim_start();
    let is_sep = |c: char| c == '/' || (cfg!(windows) && c == '\\');
    let (typed, dir, prefix) = match input.rfind(is_sep) {
        Some(i) => (&input[..=i], expand_home(Path::new(&input[..=i])), &input[i + 1..]),
        None if input.is_empty() || input == "~" => ("~/", expand_home(Path::new("~")), ""),
        None => return Vec::new(),
    };
    if !dir.is_absolute() {
        return Vec::new();
    }
    let wanted = prefix.to_lowercase();
    let mut out: Vec<String> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            // `path().is_dir()` follows symlinks, `file_type()` does not.
            let is_dir = e.path().is_dir();
            let visible = !name.starts_with('.') || prefix.starts_with('.');
            let shown = visible && (is_dir || with_files) && name.to_lowercase().starts_with(&wanted);
            shown.then(|| format!("{typed}{name}{}", if is_dir && with_files { "/" } else { "" }))
        })
        .collect();
    out.sort_by_key(|s| s.to_lowercase());
    out
}

/// What Tab inserts when no suggestion is highlighted: the only match, with a
/// separator to go deeper into a directory, or the common beginning of all.
pub fn complete(input: &str, suggestions: &[String], with_files: bool) -> Option<String> {
    let first = suggestions.first()?;
    if suggestions.len() == 1 {
        // With files in the list, directories already end with a separator.
        return Some(if with_files { first.clone() } else { format!("{first}/") });
    }
    let common = suggestions.iter().skip(1).fold(first.as_str(), |acc, s| {
        let end = acc.char_indices().zip(s.chars()).find(|((_, a), b)| a != b).map(|((i, _), _)| i);
        &acc[..end.unwrap_or(acc.len().min(s.len()))]
    });
    (common.len() > input.len()).then(|| common.to_owned())
}

/// `/home/<user>/<dirname>`, made valid and unique among `taken`.
pub fn suggest_target(host: &str, cfg: &Config, skip: Option<usize>) -> String {
    let real = expand_home(Path::new(host.trim()));
    let name: String = real
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
        .chars()
        .map(|c| if c.is_control() || ":\"'\\$`".contains(c) { '-' } else { c })
        .collect();
    let name = if name.is_empty() { "work" } else { name.as_str() };
    let base = format!("{}/{name}", cfg.container.home());
    let taken =
        |p: &str| cfg.mounts.iter().enumerate().any(|(i, m)| Some(i) != skip && m.container.trim_end_matches('/') == p);
    (1..)
        .map(|n| if n == 1 { base.clone() } else { format!("{base}-{n}") })
        .find(|p| !taken(p))
        .expect("the numbering is endless")
}

/// Shortens the user's home directory to `~` for storage and display.
pub fn tidy_host(input: &str) -> String {
    let trimmed = input.trim();
    // A trailing separator left by completion, but not the one in `/` or `C:\`.
    let cut = trimmed.trim_end_matches(['/', '\\']);
    let kept = if cut.is_empty() || cut.ends_with(':') { trimmed } else { cut };
    match home_dir().and_then(|h| Path::new(kept).strip_prefix(h).ok().map(Path::to_owned)) {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        Some(rest) if cfg!(windows) => format!("~/{}", rest.display().to_string().replace('\\', "/")),
        Some(rest) => format!("~/{}", rest.display()),
        None => kept.into(),
    }
}

/// Issues of one mount as if it stood at `index` (or at the end), found by the
/// same rules that guard the saved config.
fn check_mount(cfg: &Config, paths: &Paths, index: usize, mount: Mount, field: &str) -> Vec<Issue> {
    let mut draft = cfg.clone();
    match draft.mounts.get_mut(index) {
        Some(m) => *m = mount,
        None => draft.mounts.push(mount),
    }
    let key = format!("mounts[{index}].{field}");
    let mut issues = validate::validate(&draft, paths);
    issues.retain(|i| i.key == key);
    issues
}

/// `Err` explains why the folder cannot be mounted, `Ok` carries warnings.
pub fn check_host(cfg: &Config, paths: &Paths, host: &str) -> Result<Vec<String>, String> {
    if host.trim().is_empty() {
        return Err("give a folder, for example ~/work".into());
    }
    if expand_home(Path::new(host.trim())).is_file() {
        return Err("this is a file, a folder is needed".into());
    }
    let mount = Mount { host: tidy_host(host), container: "/x".into(), mode: Default::default() };
    let issues = check_mount(cfg, paths, cfg.mounts.len(), mount, "host");
    match issues.iter().find(|i| i.severity == Severity::Error) {
        Some(e) => Err(e.message.clone()),
        None => Ok(issues.into_iter().map(|i| i.message).collect()),
    }
}

/// `index` is the mount being edited, `cfg.mounts.len()` for a new one.
pub fn check_target(cfg: &Config, paths: &Paths, index: usize, target: &str) -> Result<(), String> {
    // Duplicates are reported on the later mount, so the edited one goes last.
    let mut draft = cfg.clone();
    if index < draft.mounts.len() {
        draft.mounts.remove(index);
    }
    let last = draft.mounts.len();
    let mount = Mount { host: "~".into(), container: target.trim().into(), mode: Default::default() };
    match check_mount(&draft, paths, last, mount, "container").into_iter().next() {
        Some(i) => Err(i.message),
        None => Ok(()),
    }
}

/// A list or key file must not lie inside a folder the container sees.
pub fn check_secret_file(cfg: &Config, paths: &Paths, source: &SecretRef) -> Result<(), String> {
    let mut draft = cfg.clone();
    draft.proxy.source = source.clone();
    let before = validate::validate(cfg, paths);
    let hit = validate::validate(&draft, paths)
        .into_iter()
        .find(|i| i.severity == Severity::Error && i.key.starts_with("mounts[") && !before.contains(i));
    match hit {
        Some(i) => {
            let index = i.key["mounts[".len()..].split(']').next().and_then(|n| n.parse::<usize>().ok());
            let folder = index.and_then(|n| cfg.mounts.get(n)).map_or("a folder", |m| m.host.as_str());
            Err(format!(
                "the container would see this file: it is inside {folder}, which is mounted. Choose another place"
            ))
        }
        None => Ok(()),
    }
}

/// Moves everything that lived in the old home directory to the new one.
pub fn rename_user(cfg: &mut Config, user: &str) {
    let old = cfg.container.home();
    cfg.container.user = user.into();
    let new = cfg.container.home();
    let moved = |path: &str| match path.strip_prefix(&old) {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("{new}{rest}"),
        _ => path.to_owned(),
    };
    cfg.container.workdir = moved(&cfg.container.workdir);
    for m in &mut cfg.mounts {
        m.container = moved(&m.container);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn mount(host: &str, container: &str) -> Mount {
        Mount { host: host.into(), container: container.into(), mode: Default::default() }
    }

    #[test]
    fn completion_offers_directories_and_goes_deeper() {
        let dir = tempfile::tempdir().unwrap();
        for d in ["Work", "worker", "music", ".hidden"] {
            fs::create_dir(dir.path().join(d)).unwrap();
        }
        fs::write(dir.path().join("work.txt"), "").unwrap();
        let root = format!("{}/", dir.path().display());
        let names = |input: &str, files| -> Vec<String> {
            suggest(&format!("{root}{input}"), files).iter().map(|s| s[root.len()..].to_owned()).collect()
        };
        assert_eq!(names("wo", false), ["Work", "worker"]);
        assert_eq!(names("wo", true), ["work.txt", "Work/", "worker/"]);
        assert_eq!(names(".h", false), [".hidden"]);
        assert_eq!(names("", false), ["music", "Work", "worker"]);
        assert!(suggest("relative/x", false).is_empty());
        assert!(suggest(&format!("{root}missing/"), false).is_empty());

        let one = suggest(&format!("{root}mu"), false);
        assert_eq!(complete(&format!("{root}mu"), &one, false), Some(format!("{root}music/")));
        let file = suggest(&format!("{root}work."), true);
        assert_eq!(complete(&format!("{root}work."), &file, true), Some(format!("{root}work.txt")));
        let many = ["/a/project-x".to_owned(), "/a/project-y".to_owned()];
        assert_eq!(complete("/a/p", &many, false).as_deref(), Some("/a/project-"));
        assert_eq!(complete("/a/project-", &many, false), None);
    }

    #[test]
    fn suggested_target_is_valid_and_unique() {
        let mut c = Config::default();
        assert_eq!(suggest_target("/data/my: $dir/", &c, None), "/home/dev/my- -dir");
        assert_eq!(suggest_target("/", &c, None), "/home/dev/work");
        c.mounts = vec![mount("/a/x", "/home/dev/x"), mount("/b/x", "/home/dev/x-2/")];
        assert_eq!(suggest_target("/c/x", &c, None), "/home/dev/x-3");
        assert_eq!(suggest_target("/a/x", &c, Some(0)), "/home/dev/x");
    }

    #[test]
    fn hosts_are_stored_relative_to_home() {
        let home = home_dir().unwrap();
        assert_eq!(tidy_host(&format!("{}/work/", home.display())), "~/work");
        assert_eq!(tidy_host(home.to_str().unwrap()), "~");
        assert_eq!(tidy_host(" ~/work/ "), "~/work");
        assert_eq!(tidy_host("/"), "/");
        assert_eq!(tidy_host("/srv/data"), "/srv/data");
    }

    #[test]
    fn forbidden_folders_are_explained_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let paths = Paths::under(&root.join("cage"));
        fs::create_dir_all(paths.profiles_dir()).unwrap();
        fs::create_dir(root.join("code")).unwrap();
        fs::write(root.join("file"), "").unwrap();
        let c = Config::default();
        let host = |p: &str| root.join(p).display().to_string();
        assert_eq!(check_host(&c, &paths, &host("code")), Ok(vec![]));
        assert!(check_host(&c, &paths, &host("cage")).unwrap_err().contains("cage settings"));
        assert!(check_host(&c, &paths, &host("nope")).unwrap_err().contains("not found"));
        assert!(check_host(&c, &paths, &host("file")).unwrap_err().contains("is a file"));
        assert!(check_host(&c, &paths, " ").is_err());
    }

    #[test]
    fn target_conflicts_are_found_in_both_directions() {
        let paths = Paths::under(Path::new("/nonexistent"));
        let mounts = vec![mount("/a", "/home/dev/a"), mount("/b", "/home/dev/b")];
        let c = Config { mounts, ..Config::default() };
        assert!(check_target(&c, &paths, 2, "/home/dev/c").is_ok());
        assert!(check_target(&c, &paths, 2, "/home/dev/a").is_err());
        assert!(check_target(&c, &paths, 0, "/home/dev/b").is_err());
        assert!(check_target(&c, &paths, 0, "/home/dev/a").is_ok());
        assert!(check_target(&c, &paths, 2, "/etc").is_err());
    }

    #[test]
    fn secret_file_inside_a_mounted_folder_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(&dir.path().join("cage"));
        fs::create_dir(dir.path().join("code")).unwrap();
        let mounts = vec![mount(dir.path().join("code").to_str().unwrap(), "/home/dev/code")];
        let c = Config { mounts, ..Config::default() };
        let inside = SecretRef::File(dir.path().join("code/p.txt"));
        assert!(check_secret_file(&c, &paths, &inside).unwrap_err().contains("code"));
        assert!(check_secret_file(&c, &paths, &SecretRef::File(dir.path().join("p.txt"))).is_ok());
    }

    #[test]
    fn renaming_the_user_moves_paths_in_the_home_directory() {
        let mut c = Config::default();
        c.container.workdir = "/home/dev".into();
        c.mounts = vec![mount("/a", "/home/dev/a"), mount("/b", "/home/developer/b"), mount("/c", "/work")];
        rename_user(&mut c, "alice");
        assert_eq!(c.container.workdir, "/home/alice");
        let targets: Vec<_> = c.mounts.iter().map(|m| m.container.as_str()).collect();
        assert_eq!(targets, ["/home/alice/a", "/home/developer/b", "/work"]);
    }
}
