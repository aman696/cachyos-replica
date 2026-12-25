//! What was found in the source files of this run, so that a folder is parsed once and later only what changed. Only in memory.

use super::Parsed;
use std::collections::HashMap;
use std::fs::Metadata;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Bytes that are kept; with more, everything is forgotten and it starts again.
const KEEP_MAX: usize = 48 << 20;

/// Size, time of the last change, and time and number of the file's entry: these differ also where a program sets the first time back.
pub(super) type Stamp = (u64, i64, i64, i64, i64, u64);

#[derive(Default)]
struct Cache {
    files: HashMap<PathBuf, (Stamp, Arc<Parsed>)>,
    size: usize,
}

static CACHE: Mutex<Option<Cache>> = Mutex::new(None);

fn lock() -> MutexGuard<'static, Option<Cache>> {
    CACHE.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(super) fn stamp(m: &Metadata) -> Stamp {
    (m.len(), m.mtime(), m.mtime_nsec(), m.ctime(), m.ctime_nsec(), m.ino())
}

pub(super) fn get(p: &Path, now: Stamp) -> Option<Arc<Parsed>> {
    lock().as_ref()?.files.get(p).filter(|(then, _)| *then == now).map(|(_, f)| f.clone())
}

/// `then`: from before the file was read, so a change in between is noticed the next time.
pub(super) fn put(p: &Path, then: Stamp, f: &Arc<Parsed>) {
    let mut cache = lock();
    let c = cache.get_or_insert_default();
    if c.size + f.size > KEEP_MAX {
        *c = Cache::default();
    }
    c.size += f.size;
    if let Some((_, old)) = c.files.insert(p.into(), (then, f.clone())) {
        c.size -= old.size;
    }
}
