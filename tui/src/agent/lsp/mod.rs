//! Type errors after `write` and `edit`, from a language server (rust-analyzer, pyright) that the user has installed. Off
//! unless KESTREL_LSP or settings.toml says "on". Nobody waits longer than a moment: what comes later is told with the
//! next step. One server per language, in a thread of its own here; it starts with the first edit and ends after some idle
//! minutes, when memory gets low, when a stranger's text or files come into the chat, and with kestrel.
//!
//! - `kind.rs`: which server, from where, and which projects it may read
//! - `server.rs`: the process and its messages; `wire.rs`: their framing
//! - `diag.rs`: which errors are new, and the text for Qwen

mod diag;
mod kind;
mod server;
#[cfg(test)]
mod tests;
mod wire;

use super::memory_limit::{fuse_works, scope_end, ScopeEnd};
use diag::Diag;
use kind::{Kind, KINDS};
use server::Server;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const KEY: &str = "KESTREL_LSP";
/// How often a server that has nothing to do is looked after.
const TICK: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(50);
/// After so many edits in a row for which the answer came too late, nobody waits for it any more.
const MISSES: u32 = 3;

#[derive(Clone)]
pub(super) struct Limits {
    /// Start the server with a memory limit. False in tests only: without systemd there is no server.
    pub fuse: bool,
    /// An edit waits this long.
    pub wait: Duration,
    /// Reading the project.
    pub start: Duration,
    /// The errors after one edit.
    pub answer: Duration,
    pub idle: Duration,
    pub free: fn() -> u64,
}

const LIMITS: Limits = Limits {
    fuse: true,
    wait: Duration::from_secs(2),
    start: Duration::from_secs(120),
    answer: Duration::from_secs(60),
    idle: Duration::from_secs(300),
    free: crate::vision::mem_available,
};

/// One change of a file.
struct Edit {
    file: PathBuf,
    before: Option<String>,
    now: String,
    /// It does not parse now, and Qwen was told: the next edit decides.
    held: bool,
    seq: u64,
}

struct Found {
    /// The text that the errors are about.
    text: String,
    all: Vec<Diag>,
    new: Vec<Diag>,
}

/// The server of one language, and what is known of its project.
struct Slot {
    root: PathBuf,
    id: u64,
    edits: Vec<Edit>,
    /// The errors of each open file that Qwen knows of, or that were there before.
    known: BTreeMap<PathBuf, Vec<Diag>>,
    /// Not told yet.
    found: BTreeMap<PathBuf, Found>,
    /// The last edit that was looked at.
    done: u64,
    misses: u32,
    ready: bool,
}

#[derive(Default)]
struct State {
    slots: BTreeMap<Kind, Slot>,
    /// Not started again until kestrel is.
    dropped: BTreeSet<Kind>,
    /// For the user.
    notices: Vec<String>,
    count: u64,
    /// The slots whose process runs, also those that are not wanted any more.
    running: BTreeSet<u64>,
}

#[derive(Default)]
pub(crate) struct Pool {
    state: Mutex<State>,
    news: Condvar,
}

static POOL: LazyLock<Arc<Pool>> = LazyLock::new(Default::default);

fn lock(p: &Pool) -> MutexGuard<'_, State> {
    p.state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// End all servers and wait for that. Cheap if there is none.
pub fn stop() {
    if let Some(p) = LazyLock::get(&POOL) {
        p.stop();
    }
}

impl Pool {
    pub(super) fn stop(&self) {
        let mut st = lock(self);
        st.slots.clear();
        self.news.notify_all();
        let end = Instant::now() + Duration::from_secs(3);
        while !st.running.is_empty() && Instant::now() < end {
            st = self.news.wait_timeout(st, POLL).unwrap_or_else(PoisonError::into_inner).0;
        }
    }
}

/// What one turn needs to ask for type errors.
pub struct Checker {
    /// The folder the user works in.
    top: PathBuf,
    home: Option<PathBuf>,
    path: OsString,
    limits: Limits,
    pool: Arc<Pool>,
}

impl Checker {
    /// None: the user has not turned it on. Only for a turn in which no stranger's code can be in the project.
    pub fn wanted(top: &Path) -> Option<Checker> {
        let on = crate::settings::text(KEY).is_some_and(|v| is_on(&v)) && !super::inside::is_inside();
        let c = on.then(|| Checker { top: top.into(), home: std::env::var_os("HOME").map(PathBuf::from), path: std::env::var_os("PATH").unwrap_or_default(), limits: LIMITS, pool: POOL.clone() })?;
        c.new_turn();
        Some(c)
    }

    /// What was not told in the last turn is old by now.
    fn new_turn(&self) {
        lock(&self.pool).slots.values_mut().for_each(|s| s.found.clear());
    }

    /// Lines for the user, for example that a server is not used any more.
    pub fn notices(&self) -> Vec<String> {
        std::mem::take(&mut lock(&self.pool).notices)
    }

    /// After `write` or `edit`. `before`: the text until then, None for a new file. `broken`: it does not parse now, so
    /// nothing is said. What comes back is for Qwen.
    pub(super) fn after_edit(&self, file: &Path, before: Option<&str>, broken: bool, cancel: &AtomicBool) -> Option<String> {
        let kind = Kind::of(file)?;
        let file = file.canonicalize().ok()?;
        let top = self.top.canonicalize().ok()?;
        let root = kind.root(&file, &top, self.home.as_deref())?;
        let now = super::broken::text_of(&file)?;
        let mut st = lock(&self.pool);
        if st.dropped.contains(&kind) {
            return None;
        }
        if st.slots.get(&kind).is_none_or(|s| s.root != root) {
            // everything below the folder the user works in is a project, unless that is the home folder
            let projects: Vec<&Path> = [root.as_path()].into_iter().chain(Some(top.as_path()).filter(|t| !self.home.as_ref().is_some_and(|h| h.starts_with(t)))).collect();
            let path = kind::safe_path(&self.path, &projects);
            let prog = kind::find(kind.program(), &path, &projects)?;
            st.count += 1;
            let id = st.count;
            // the thread of a server for another project sees that it is not wanted any more
            st.slots.insert(kind, Slot { root: root.clone(), id, edits: Vec::new(), known: BTreeMap::new(), found: BTreeMap::new(), done: 0, misses: 0, ready: false });
            let w = Worker { kind, id, root, prog, path, home: self.home.clone(), limits: self.limits.clone(), pool: self.pool.clone() };
            std::thread::spawn(move || w.run());
        }
        st.count += 1;
        let seq = st.count;
        let slot = st.slots.get_mut(&kind)?;
        slot.found.remove(&file);
        add(&mut slot.edits, Edit { file, before: before.map(str::to_string), now, held: broken, seq });
        // reading a Rust project takes much longer than anyone would wait
        let wait = !broken && slot.misses < MISSES && (slot.ready || !kind.tells_when_ready());
        self.pool.news.notify_all();
        if !wait {
            return None;
        }
        let end = Instant::now() + self.limits.wait;
        while st.slots.get(&kind).is_some_and(|s| s.done < seq) {
            if Instant::now() >= end || cancel.load(Ordering::SeqCst) {
                if let Some(s) = st.slots.get_mut(&kind) {
                    s.misses += 1;
                }
                return None;
            }
            st = self.pool.news.wait_timeout(st, POLL).unwrap_or_else(PoisonError::into_inner).0;
        }
        if let Some(s) = st.slots.get_mut(&kind) {
            s.misses = 0;
        }
        drop(st);
        self.late()
    }

    /// What has been found and not told yet, if the files are still as they were then.
    pub(super) fn late(&self) -> Option<String> {
        let top = self.top.canonicalize().ok()?;
        let mut st = lock(&self.pool);
        let mut notes = Vec::new();
        for (kind, slot) in st.slots.iter_mut() {
            let mut found = Vec::new();
            for (file, f) in std::mem::take(&mut slot.found) {
                if std::fs::read_to_string(&file).is_ok_and(|t| t == f.text) {
                    found.push((file.strip_prefix(&top).unwrap_or(&file).to_string_lossy().into_owned(), f.new));
                    slot.known.insert(file, f.all);
                }
            }
            if !found.is_empty() {
                notes.push(diag::note(kind.name(), &found));
            }
        }
        (!notes.is_empty()).then(|| notes.join("\n"))
    }
}

pub(crate) fn is_on(v: &str) -> bool {
    ["on", "1", "yes", "true"].contains(&v.trim().to_lowercase().as_str())
}

/// The programs that are there, for `kestrel setup`; the same ones that an edit in `top` would start.
pub(crate) fn installed(path: &std::ffi::OsStr) -> Vec<PathBuf> {
    let path = kind::safe_path(path, &[]);
    KINDS.iter().filter_map(|k| kind::find(k.program(), &path, &[])).collect()
}

/// Put an edit into the queue. If one of the same file still waits there and nobody else changed the file since, the two are
/// one: the errors that were there before the first are the old ones.
fn add(edits: &mut Vec<Edit>, mut e: Edit) {
    if let Some(i) = edits.iter().position(|o| o.file == e.file) {
        let old = edits.remove(i);
        if e.before.as_ref() == Some(&old.now) {
            e.before = old.before;
        }
    }
    edits.push(e);
}

/// The thread of one server.
struct Worker {
    kind: Kind,
    id: u64,
    root: PathBuf,
    prog: PathBuf,
    path: OsString,
    home: Option<PathBuf>,
    limits: Limits,
    pool: Arc<Pool>,
}

/// Nobody wants this server any more; no reason to tell.
const UNWANTED: &str = "";

impl Worker {
    fn slot<'a>(&self, st: &'a mut State) -> Option<&'a mut Slot> {
        st.slots.get_mut(&self.kind).filter(|s| s.id == self.id)
    }

    /// Must the server end now?
    fn check(&self) -> Result<(), String> {
        if self.slot(&mut lock(&self.pool)).is_none() {
            return Err(UNWANTED.into());
        }
        if (self.limits.free)() < crate::vision::KEEP_FREE {
            return Err("the laptop was running out of memory".into());
        }
        Ok(())
    }

    fn run(self) {
        let mut server: Option<Server> = None;
        let why = loop {
            match self.next(&mut server) {
                Ok(Some(edit)) => {
                    if let Err(e) = self.look(&mut server, edit) {
                        break e;
                    }
                }
                Ok(None) => self.end(&mut server),
                Err(e) => break e,
            }
        };
        let unit = server.as_ref().and_then(Server::unit);
        drop(server);
        let over = !why.is_empty() && unit.is_some_and(|u| scope_end(&u) == ScopeEnd::OverLimit);
        let mut st = lock(&self.pool);
        st.running.remove(&self.id);
        if self.slot(&mut st).is_some() {
            st.slots.remove(&self.kind);
            st.dropped.insert(self.kind);
            let why = if over { format!("it needed more than {} GiB of memory", self.kind.memory() >> 30) } else { why };
            st.notices.push(format!("{}: no more type errors after edits until kestrel is started again: {}", self.kind.name(), crate::sanitize::clean(&why)));
        }
        drop(st);
        self.pool.news.notify_all();
    }

    /// Wait for the next edit. None: there was none for a long time.
    fn next(&self, server: &mut Option<Server>) -> Result<Option<Edit>, String> {
        let since = Instant::now();
        loop {
            {
                let mut st = lock(&self.pool);
                let Some(slot) = self.slot(&mut st) else { return Err(UNWANTED.into()) };
                if let Some(i) = slot.edits.iter().position(|e| !e.held) {
                    return Ok(Some(slot.edits.remove(i)));
                }
                let _ = self.pool.news.wait_timeout(st, TICK.min(self.limits.idle));
            }
            let Some(s) = server else { continue };
            self.check()?;
            s.idle()?;
            if since.elapsed() >= self.limits.idle {
                return Ok(None);
            }
        }
    }

    /// Idle: the next edit starts it again.
    fn end(&self, server: &mut Option<Server>) {
        *server = None;
        let mut st = lock(&self.pool);
        st.running.remove(&self.id);
        if let Some(s) = self.slot(&mut st) {
            s.ready = false;
        }
    }

    fn start(&self) -> Result<Server, String> {
        let files = kind::files(self.kind, &self.root, self.home.as_deref())?;
        if self.limits.fuse && !fuse_works() {
            return Err("systemd gives no memory limit here, and without one it is not started".into());
        }
        let need = self.kind.memory() + crate::vision::KEEP_FREE;
        if (self.limits.free)() < need {
            return Err(format!("it needs {:.1} GiB of free memory to start", need as f64 / (1u64 << 30) as f64));
        }
        {
            let mut st = lock(&self.pool);
            self.slot(&mut st).ok_or(UNWANTED)?;
            st.running.insert(self.id);
        }
        Server::start(self.kind, &self.root, &self.prog, &self.path, files, &self.limits, &|| self.check())
    }

    /// Find the errors that are new with this edit.
    fn look(&self, server: &mut Option<Server>, e: Edit) -> Result<(), String> {
        let s = match server {
            Some(s) => {
                // each time: a file that would let the project start programs can be new
                s.files_are(kind::files(self.kind, &self.root, self.home.as_deref())?)?;
                s
            }
            None => server.insert(self.start()?),
        };
        let end = Instant::now() + self.limits.answer;
        let check = || self.check();
        // first the texts as they were: the errors in them are old
        let mut old = Vec::new();
        for f in s.open_files().into_iter().filter(|f| *f != e.file) {
            match std::fs::read_to_string(&f) {
                Ok(t) if s.text_of(&f) == Some(&t) => {}
                Ok(t) => {
                    s.set(&f, &t)?;
                    old.push(f);
                }
                Err(_) => s.close(&f)?,
            }
        }
        match &e.before {
            Some(b) if s.text_of(&e.file) != Some(b) => {
                s.set(&e.file, b)?;
                old.push(e.file.clone());
            }
            Some(_) => {}
            // a new file: every error in it is new
            None => drop(self.slot(&mut lock(&self.pool)).and_then(|slot| slot.known.remove(&e.file))),
        }
        if !old.is_empty() {
            let now = s.errors(end, &check)?;
            if let Some(slot) = self.slot(&mut lock(&self.pool)) {
                slot.known.extend(now.into_iter().filter(|(f, _)| old.contains(f)));
            }
        }
        s.set(&e.file, &e.now)?;
        let all = s.errors(end, &check)?;
        let mut st = lock(&self.pool);
        let Some(slot) = self.slot(&mut st) else { return Err(UNWANTED.into()) };
        for (file, all) in all {
            let new = diag::new_since(slot.known.get(&file).map_or(&[], Vec::as_slice), &all);
            if new.is_empty() {
                slot.found.remove(&file);
                slot.known.insert(file, all);
            } else if let Some(text) = s.text_of(&file) {
                slot.found.insert(file, Found { text: text.into(), all, new });
            }
        }
        (slot.done, slot.ready) = (e.seq, true);
        drop(st);
        self.pool.news.notify_all();
        Ok(())
    }
}
