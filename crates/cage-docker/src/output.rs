//! Writes the build context to disk.

use std::{
    collections::{BTreeMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
};

use cage_core::store::write_private;

/// Marks a folder as generated. Without it nothing in the folder is touched.
const MARKER: &str = ".cage-generated";

pub fn write(files: &BTreeMap<String, String>, dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let marker = dir.join(MARKER);
    if !marker.is_file() && fs::read_dir(dir)?.next().is_some() {
        return Err(io::Error::other(format!(
            "{}: в папке лежат файлы, созданные не cage; перенеси их и повтори",
            dir.display()
        )));
    }
    write_private(&marker, "Папку создаёт cage, при следующей сборке её содержимое заменится.\n".as_bytes())?;

    let targets: BTreeMap<PathBuf, &String> = files.iter().map(|(path, text)| (dir.join(path), text)).collect();
    remove_stale(dir, &targets.keys().map(PathBuf::as_path).chain([marker.as_path()]).collect())?;
    for (path, text) in targets {
        write_private(&path, text.as_bytes())?;
    }
    Ok(())
}

/// Deletes everything in `dir` that is not a regular file from `keep`. Links
/// are deleted and never followed, so nothing outside `dir` is reached, now or
/// when the files are written.
fn remove_stale(dir: &Path, keep: &HashSet<&Path>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let (path, kind) = (entry.path(), entry.file_type()?);
        if kind.is_dir() {
            remove_stale(&path, keep)?;
            if !keep.iter().any(|k| *k != path && k.starts_with(&path)) {
                fs::remove_dir(&path)?;
            }
        } else if !kind.is_file() || !keep.contains(path.as_path()) {
            // A link to a folder counts as a folder on Windows.
            fs::remove_file(&path).or_else(|e| fs::remove_dir(&path).map_err(|_| e))?;
        }
    }
    Ok(())
}
