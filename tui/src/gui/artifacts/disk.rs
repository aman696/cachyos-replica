//! Files for the panel: only regular ones, and only when the path is the real one at the moment of reading.

use super::kinds::{self, Kind};
use std::fs::{self, File, Metadata};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

const O_NONBLOCK: i32 = 0o4000;

/// Time, size and inode: another one means that the file was changed.
pub type Stamp = (i64, i64, u64, u64);

#[derive(Debug, PartialEq)]
pub enum Why {
    /// Not there, not a regular file, or not readable: the same answer for all.
    Gone,
    TooLarge,
}

fn stamp(m: &Metadata) -> Stamp {
    (m.mtime(), m.mtime_nsec(), m.len(), m.ino())
}

pub fn stamp_of(p: &Path) -> Option<Stamp> {
    fs::metadata(p).ok().filter(Metadata::is_file).map(|m| stamp(&m))
}

/// `real` has no links in it. If one was put in its place since that was checked, this fails.
fn open(real: &Path) -> Option<(File, Metadata)> {
    // looked at first, because opening a device can already do something
    if !fs::metadata(real).ok()?.is_file() {
        return None;
    }
    let f = File::options().read(true).custom_flags(O_NONBLOCK).open(real).ok()?;
    let m = f.metadata().ok().filter(Metadata::is_file)?;
    let opened = fs::read_link(format!("/proc/self/fd/{}", std::os::fd::AsRawFd::as_raw_fd(&f))).ok()?;
    (opened == real).then_some((f, m))
}

/// The whole file, if it has at most `max` bytes.
pub fn read(real: &Path, max: u64) -> Result<(Vec<u8>, Metadata), Why> {
    let (f, m) = open(real).ok_or(Why::Gone)?;
    if m.len() > max {
        return Err(Why::TooLarge);
    }
    let mut data = Vec::with_capacity(m.len() as usize);
    f.take(max + 1).read_to_end(&mut data).map_err(|_| Why::Gone)?; // it can grow meanwhile
    if data.len() as u64 > max { Err(Why::TooLarge) } else { Ok((data, m)) }
}

/// None: the panel cannot show it.
pub fn kind_of(real: &Path) -> Option<Kind> {
    if let Some(k) = kinds::by_name(real) {
        return Some(k);
    }
    let mut head = Vec::new();
    open(real)?.0.take(1024).read_to_end(&mut head).ok()?;
    kinds::by_content(&head)
}

/// A file as it is now.
pub struct Look {
    pub stamp: Stamp,
    pub size: u64,
    /// Of a text file that is small enough to keep.
    pub text: Option<String>,
}

pub fn look(real: &Path, kind: Kind, max: u64) -> Option<Look> {
    if kind.is_text() {
        match read(real, max) {
            Ok((data, m)) => return Some(Look { stamp: stamp(&m), size: data.len() as u64, text: String::from_utf8(data).ok() }),
            Err(Why::Gone) => return None,
            Err(Why::TooLarge) => {}
        }
    }
    let m = open(real)?.1;
    Some(Look { stamp: stamp(&m), size: m.len(), text: None })
}

/// The file `rel` below `dir` that a page may load. `made`: was it made in this session?
pub fn below(dir: &Path, rel: &str, home: Option<&Path>, made: &dyn Fn(&Metadata) -> bool) -> Option<PathBuf> {
    // no part starts with a dot, so neither ".." nor a hidden file
    let visible = |p: &Path| p.components().all(|c| matches!(c, std::path::Component::Normal(n) if !n.to_string_lossy().starts_with('.')));
    if rel.contains('\0') || rel.split('/').any(str::is_empty) || !visible(Path::new(rel)) {
        return None;
    }
    let real = dir.join(rel).canonicalize().ok()?;
    if !visible(real.strip_prefix(dir).ok()?) {
        return None;
    }
    let m = fs::metadata(&real).ok().filter(Metadata::is_file)?;
    let private = home.is_none_or(|h| h.starts_with(dir));
    (made(&m) || (!private && kinds::is_page_part(&real))).then_some(real)
}
