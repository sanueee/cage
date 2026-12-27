//! Reading a log that another process keeps appending to, rotates and may
//! truncate.

use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

use cage_net::events::old_log;

const CHUNK: usize = 64 * 1024;
/// Enough to cover the timestamp of the first event, which is unique.
const HEAD: usize = 96;

/// Lines appended to the log since the last [`Follower::poll`].
///
/// The file is opened anew on every poll and recognised by its first bytes.
/// That works on every OS, notices a log that was truncated in place and
/// regrew, and never keeps a handle that would stop Windows from renaming it.
pub struct Follower {
    path: PathBuf,
    head: Vec<u8>,
    /// Everything before this offset was delivered; always a line start.
    pos: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Item<'a> {
    /// A complete line without its line feed.
    Line(&'a [u8]),
    /// The log was replaced, what follows is the beginning of the new one.
    Restarted,
}

impl Follower {
    pub fn from_start(path: &Path) -> Self {
        Self { path: path.to_owned(), head: Vec::new(), pos: 0 }
    }

    pub fn poll(&mut self, mut each: impl FnMut(Item)) -> io::Result<()> {
        // A missing file is normal: no session yet, or the moment between the
        // two halves of a rotation.
        let Some(mut file) = open(&self.path)? else { return Ok(()) };
        if !self.recognise(&mut file)? {
            if let Some(mut old) = open(&old_log(&self.path))?
                && self.recognise(&mut old)?
            {
                self.read_new(&mut old, &mut each)?;
            }
            (self.head, self.pos) = (Vec::new(), 0);
            each(Item::Restarted);
            self.recognise(&mut file)?;
        }
        self.read_new(&mut file, &mut each)
    }

    /// Whether `file` starts with the bytes seen before; learns more of them
    /// while the log is still short.
    fn recognise(&mut self, file: &mut File) -> io::Result<bool> {
        let head = read_at(file, 0, HEAD)?;
        let same = head.starts_with(&self.head) && file.metadata()?.len() >= self.pos;
        if same {
            self.head = head;
        }
        Ok(same)
    }

    fn read_new(&mut self, file: &mut File, each: &mut impl FnMut(Item)) -> io::Result<()> {
        file.seek(SeekFrom::Start(self.pos))?;
        let mut buf = Vec::new();
        while file.by_ref().take(CHUNK as u64).read_to_end(&mut buf)? > 0 {
            // The rest is a line still being written. It is read again later.
            let Some(end) = buf.iter().rposition(|b| *b == b'\n') else { continue };
            for line in buf[..end].split(|b| *b == b'\n') {
                each(Item::Line(line));
            }
            self.pos += end as u64 + 1;
            buf.drain(..=end);
        }
        Ok(())
    }
}

/// The last `n` lines that `parse` accepts, oldest first, and a follower that
/// continues right after them. Reads backwards, so the size of the log does
/// not matter.
pub fn last<T>(path: &Path, n: usize, parse: impl Fn(&[u8]) -> Option<T>) -> io::Result<(Vec<T>, Follower)> {
    let mut follower = Follower::from_start(path);
    let mut found = Vec::new();
    let Some(mut file) = open(path)? else { return Ok((found, follower)) };
    follower.recognise(&mut file)?;

    let mut start = file.metadata()?.len();
    // Bytes from `start` up to the first line feed already dealt with.
    let mut pending: Vec<u8> = Vec::new();
    let mut end_known = false;
    while start > 0 && (found.len() < n || !end_known) {
        let size = start.min(CHUNK as u64);
        start -= size;
        let mut chunk = read_at(&mut file, start, size as usize)?;
        let Some(first) = chunk.iter().position(|b| *b == b'\n') else {
            chunk.append(&mut pending);
            pending = chunk;
            continue;
        };
        chunk.append(&mut pending);
        let last = chunk.iter().rposition(|b| *b == b'\n').unwrap_or(first);
        let end = if end_known {
            chunk.len()
        } else {
            // What follows the last line feed of the file is not a line yet.
            (follower.pos, end_known) = (start + last as u64 + 1, true);
            last
        };
        // Without its beginning the first line has to wait for the next chunk.
        let whole = chunk.get(first + 1..end).into_iter().flat_map(|c| c.rsplit(|b| *b == b'\n'));
        found.extend(whole.filter_map(&parse).take(n - found.len()));
        chunk.truncate(first);
        pending = chunk;
    }
    if start == 0 && end_known && found.len() < n {
        found.extend(parse(&pending));
    }
    found.reverse();
    Ok((found, follower))
}

fn open(path: &Path) -> io::Result<Option<File>> {
    match File::open(path) {
        Ok(f) => Ok(Some(f)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn read_at(file: &mut File, pos: u64, len: usize) -> io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(pos))?;
    let mut buf = Vec::with_capacity(len);
    file.take(len as u64).read_to_end(&mut buf)?;
    Ok(buf)
}

#[cfg(test)]
#[path = "tail_tests.rs"]
mod tests;
