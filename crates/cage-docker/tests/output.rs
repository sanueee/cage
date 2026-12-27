//! `Artifacts::write_to` replaces its own output and nothing else.

use std::{collections::BTreeSet, fs, path::Path};

use cage_docker::Artifacts;

fn artifacts(files: &[(&str, &str)]) -> Artifacts {
    Artifacts {
        files: files.iter().map(|(path, text)| (path.to_string(), text.to_string())).collect(),
        image_hash: String::new(),
    }
}

/// Relative paths of the generated files, without the marker.
fn listing(root: &Path) -> BTreeSet<String> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeSet<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let relative = path.strip_prefix(root).unwrap().to_str().unwrap().replace('\\', "/");
                out.insert(relative);
            }
        }
    }
    let mut out = BTreeSet::new();
    walk(root, root, &mut out);
    assert!(out.remove(".cage-generated"));
    out
}

#[test]
fn a_second_render_removes_what_is_no_longer_needed() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("state/build");
    artifacts(&[("compose.yaml", "1"), ("sandbox/bin/claude", "x"), ("sandbox/gh", "x")]).write_to(&dir).unwrap();
    artifacts(&[("compose.yaml", "2"), ("sandbox/Dockerfile", "y")]).write_to(&dir).unwrap();
    assert_eq!(listing(&dir), ["compose.yaml", "sandbox/Dockerfile"].map(String::from).into());
    assert!(!dir.join("sandbox/bin").exists());
    assert_eq!(fs::read_to_string(dir.join("compose.yaml")).unwrap(), "2");
}

#[test]
fn a_file_can_take_the_place_of_a_folder() {
    let tmp = tempfile::tempdir().unwrap();
    artifacts(&[("a/b/c", "1")]).write_to(tmp.path()).unwrap();
    artifacts(&[("a", "2")]).write_to(tmp.path()).unwrap();
    artifacts(&[("a/b", "3")]).write_to(tmp.path()).unwrap();
    assert_eq!(listing(tmp.path()), ["a/b".to_owned()].into());
}

#[test]
fn a_folder_with_other_files_is_left_alone() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("thesis.md"), "mine").unwrap();
    let error = artifacts(&[("compose.yaml", "1")]).write_to(tmp.path()).unwrap_err();
    assert!(error.to_string().contains("not created by cage"), "{error}");
    let names: Vec<_> = fs::read_dir(tmp.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(names, ["thesis.md"]);
}

#[cfg(unix)]
#[test]
fn links_are_replaced_and_not_followed() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let (dir, outside) = (tmp.path().join("build"), tmp.path().join("outside"));
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("Dockerfile"), "mine").unwrap();
    artifacts(&[("compose.yaml", "1")]).write_to(&dir).unwrap();
    symlink(&outside, dir.join("sandbox")).unwrap();
    symlink(outside.join("Dockerfile"), dir.join("extra")).unwrap();

    artifacts(&[("compose.yaml", "1"), ("sandbox/Dockerfile", "new")]).write_to(&dir).unwrap();
    assert_eq!(fs::read_to_string(outside.join("Dockerfile")).unwrap(), "mine");
    assert_eq!(fs::read_to_string(dir.join("sandbox/Dockerfile")).unwrap(), "new");
    assert!(!dir.join("sandbox").is_symlink() && !dir.join("extra").exists());
}
