//! What Qwen made in this chat, for the side panel, and the answers of the preview server.
//!
//! What gets a card: every file shown with `open_result` or `/open`; every page, SVG, picture, PDF, Markdown, CSV, audio
//! and video file that Qwen writes, or made with `bash` and names in its answer. Source code and plain text only when
//! the answer names exactly one such file and `write` made it new: then it is the result, not one of many changed files.

mod disk;
mod kinds;
mod names;
mod reader;
mod serve;
mod store;
#[cfg(test)]
mod tests;

use super::http::{Request, Response};
use crate::json::Val;
use crate::opener::{self, Panel};
use crate::sanitize;
use kinds::Kind;
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::{Duration, Instant, SystemTime};
use store::{Item, Key, State};

/// Text files up to this size keep earlier versions; also the most of a snippet or of one page from the VM.
const MAX_TEXT: usize = 1024 * 1024;
/// Files from an answer that get a card.
const MAX_NAMED: usize = 12;

/// Opens a file, a folder with a page (true) or an address with the user's own app.
type Desktop = dyn Fn(&str, bool) -> Result<(), String> + Send + Sync;

/// Shared by the loop, the tools (over `opener`) and the preview server; clones are the same list.
#[derive(Clone)]
pub struct Artifacts(Arc<Inner>);

struct Inner {
    /// Never held while a disk is read. `disk` is always taken first.
    state: Mutex<State>,
    /// One look at the disk at a time, so an older look never replaces a newer one.
    disk: Mutex<()>,
    /// Snippets for the user's own app; the folder goes away at the end.
    temp: Mutex<Option<Temp>>,
    /// kestrel ends: a request that still runs must not make the folder again.
    closed: AtomicBool,
    started: SystemTime,
    home: Option<PathBuf>,
    desktop: Box<Desktop>,
    /// Time between two looks at the files.
    pause: Duration,
}

/// What changed since the last look.
#[derive(Default)]
pub struct News {
    /// The list is different.
    pub changed: bool,
    /// Show this one in the panel now.
    pub open: Option<String>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 16 random bytes, so that a page cannot guess the address of another one.
fn new_id() -> Option<String> {
    let mut b = [0u8; 16];
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).ok()?;
    Some(b.iter().map(|x| format!("{:02x}", x)).collect())
}

fn cut(s: &str, max: usize) -> &str {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

impl Default for Artifacts {
    /// A list that nothing reports to.
    fn default() -> Self {
        Self::with(SystemTime::now(), Box::new(|what, folder| if cfg!(test) { Err("no desktop in tests".into()) } else { opener::desktop(what, folder) }))
    }
}

impl Artifacts {
    fn with(started: SystemTime, desktop: Box<Desktop>) -> Self {
        let home = std::env::var_os("HOME").map(|h| PathBuf::from(&h).canonicalize().unwrap_or(h.into()));
        Artifacts(Arc::new(Inner { state: Default::default(), disk: Mutex::new(()), temp: Mutex::new(None), closed: AtomicBool::new(false), started, home, desktop, pause: Duration::from_secs(1) }))
    }

    /// Also makes `opener` and the file tools report to it instead of the desktop. Not in tests: those run side by side
    /// and would report to each other's list.
    pub fn start() -> Self {
        let mut a = Self::default();
        if !cfg!(test) {
            if let Some(i) = Arc::get_mut(&mut a.0) {
                i.started = opener::started();
            }
            opener::set_panel(Arc::new(a.clone()));
        }
        a
    }

    /// The port of the preview server, for its Content-Security-Policy.
    pub fn set_port(&self, port: u16) {
        lock(&self.0.state).port = port;
    }

    /// A code block of an answer.
    pub fn snippet(&self, lang: &str, text: &str) -> Result<String, String> {
        if text.len() > MAX_TEXT {
            return Err("this code block is too long for the panel (more than 1 MB)".into());
        }
        let (kind, ending, lang) = kinds::snippet(lang);
        let id = new_id().ok_or("no random numbers from /dev/urandom")?;
        let net = kind.is_page() && kinds::uses_net(text);
        let mut s = lock(&self.0.state);
        let same = |i: &&Item| matches!(i.key, Key::Snippet) && i.kind == kind && i.lang == lang && i.now.as_deref() == Some(text);
        if let Some(i) = s.items.iter().find(same) {
            return Ok(i.id.clone());
        }
        s.snippets += 1;
        let name = format!("snippet-{}.{}", s.snippets, ending);
        let mut item = Item::new(id.clone(), Key::Snippet, name, kind);
        (item.lang, item.size, item.net, item.now) = (lang, text.len() as u64, net, Some(text.into()));
        s.add(item);
        if s.find(&id).is_none() {
            return Err("the panel is full; /clear empties it".into());
        }
        Ok(id)
    }

    /// Pages that a research in the VM read: address, text, quotes that its notes use, title. Only ever text, only in memory.
    pub fn pages(&self, pages: Vec<crate::turn::Page>) {
        for (address, text, quotes, title) in pages {
            let Some(id) = new_id() else { return };
            let address = sanitize::clean(cut(&address, 4000)).replace(['\n', '\t'], " ");
            let text = sanitize::clean(cut(&text, MAX_TEXT));
            let title = sanitize::clean(cut(&title, 1000));
            let quotes: Vec<String> = quotes.iter().take(200).map(|q| sanitize::clean(cut(q, 4000))).collect();
            let name = reader::title(&address, if title.trim().is_empty() { &text } else { &title });
            let mut s = lock(&self.0.state);
            let key = Key::Page(address);
            let old = s.items.iter().position(|i| i.key == key).map(|n| s.items.remove(n));
            let mut item = Item::new(old.as_ref().map_or(id, |o| o.id.clone()), key, name, Kind::Webpage);
            item.rev = old.map_or(1, |o| o.rev + 1);
            (item.size, item.now, item.quotes) = (text.len() as u64, Some(text.into()), quotes.into());
            s.add(item);
        }
    }

    /// In the VM modes. A server that `/open` started just before the change of the mode comes later than `clear`.
    pub fn keep_only_pages(&self) {
        let mut s = lock(&self.0.state);
        let before = s.items.len();
        s.items.retain(|i| i.kind == Kind::Webpage);
        s.changed |= s.items.len() != before;
    }

    /// The final answer of a turn: previewable files of this session that it names.
    pub fn look_into(&self, answer: &str, cwd: &Path) {
        let (mut files, mut sources): (Vec<(PathBuf, Kind, bool)>, Vec<_>) = Default::default();
        for name in names::named(answer) {
            let Ok(mut real) = crate::agent::resolve(&name, cwd, self.0.home.as_deref()).canonicalize() else { continue };
            let folder = real.is_dir();
            if folder {
                let Ok(index) = real.join("index.html").canonicalize() else { continue };
                real = index;
            }
            if !std::fs::metadata(&real).is_ok_and(|m| m.is_file() && opener::made_since(&m, self.0.started)) {
                continue;
            }
            let Some(kind) = disk::kind_of(&real) else { continue };
            let list = if kind.is_source() { &mut sources } else { &mut files };
            if !list.iter().any(|(p, ..)| *p == real) {
                list.push((real, kind, folder));
            }
        }
        if let [(only, ..)] = sources.as_slice() {
            if lock(&self.0.state).created.contains(only) {
                files.append(&mut sources);
            }
        }
        let mut open = None;
        for (real, kind, folder) in files.into_iter().take(MAX_NAMED) {
            let (id, new) = self.add(&real, kind, folder).unwrap_or_default();
            if new && kind.is_page() && open.is_none() {
                open = Some(id);
            }
        }
        if open.is_some() {
            lock(&self.0.state).open = open;
        }
    }

    /// The artifact that this tool step (its line in the chat) made or showed.
    pub fn of_step(&self, line: &str) -> Option<String> {
        let s = lock(&self.0.state);
        let key = s.steps.get(line)?;
        s.items.iter().find(|i| i.key == *key).map(|i| i.id.clone())
    }

    pub fn news(&self) -> News {
        self.refresh();
        let mut s = lock(&self.0.state);
        News { changed: std::mem::take(&mut s.changed), open: s.open.take() }
    }

    /// The ARTIFACT list of the contract. Also has `rev`, which grows with every change: a picture has only one version.
    pub fn list(&self) -> Val {
        self.refresh();
        Val::Arr(lock(&self.0.state).items.iter().map(Item::json).collect())
    }

    /// Text and language, for the code view.
    pub fn source(&self, id: &str, version: usize) -> Result<(String, String), String> {
        let v = lock(&self.0.state).version(id, version).ok_or("this is not there any more")?;
        if v.kind == Kind::Webpage {
            return Ok((v.kept.map(|t| t.to_string()).unwrap_or_default(), "text".into()));
        }
        if !v.kind.is_text() {
            return Err("this is not a text file".into());
        }
        let text = match v.path.as_deref().map(|p| disk::read(p, MAX_TEXT as u64)) {
            Some(Ok((data, _))) => String::from_utf8(data).map_err(|_| "this is not a text file")?,
            Some(Err(disk::Why::TooLarge)) => return Err("this file is too long for the code view (more than 1 MB)".into()),
            _ => v.kept.ok_or("this file is not there any more")?.to_string(),
        };
        Ok((text, v.lang))
    }

    /// With the user's own app.
    pub fn open_outside(&self, id: &str) -> Result<(), String> {
        let (key, name, folder, text) = {
            let s = lock(&self.0.state);
            let i = s.find(id).ok_or("this is not there any more")?;
            (i.key.clone(), format!("{}-{}", &i.id[..8.min(i.id.len())], i.name), i.folder, i.now.clone())
        };
        match key {
            Key::Page(_) => Err("pages from the VM are only shown here, never in another app".into()),
            Key::Url(u) => (self.0.desktop)(&u, false),
            Key::File(p) => {
                let what = if folder { p.parent().unwrap_or(&p) } else { &p };
                (self.0.desktop)(what.to_str().ok_or("this file name cannot be handed to another app")?, folder)
            }
            Key::Snippet => {
                let file = {
                    let mut t = lock(&self.0.temp);
                    if self.0.closed.load(Ordering::SeqCst) {
                        return Err("kestrel is ending".into());
                    }
                    if t.is_none() {
                        *t = Some(Temp::new()?);
                    }
                    t.as_ref().ok_or("no temp folder")?.put(&name, text.as_deref().unwrap_or(""))?
                };
                (self.0.desktop)(&file.to_string_lossy(), false)
            }
        }
    }

    /// The user deleted this file: nothing of it stays, so no preview fails.
    pub fn forget(&self, real: &Path) {
        let _disk = lock(&self.0.disk); // a look that is under way must not put it back
        let mut s = lock(&self.0.state);
        let before = s.items.len();
        s.items.retain(|i| i.file() != Some(real));
        s.created.remove(real);
        s.changed |= s.items.len() != before;
    }

    /// A new chat, or another mode.
    pub fn clear(&self) {
        let _disk = lock(&self.0.disk); // a look that is under way must not put something back
        let mut s = lock(&self.0.state);
        *s = State { port: s.port, changed: true, ..State::default() };
    }

    /// Whole answer of the preview server. `http` adds the headers that every answer has; this one, the policy.
    pub fn serve(&self, r: &Request) -> Response {
        serve::serve(&self.0, r)
    }

    /// Puts a file on the list, or looks at it again. Returns its id, and whether it is new there.
    fn add(&self, real: &Path, kind: Kind, folder: bool) -> Option<(String, bool)> {
        let _disk = lock(&self.0.disk);
        let look = disk::look(real, kind, MAX_TEXT as u64)?;
        let net = net(real, kind, &look);
        let id = new_id()?;
        let mut s = lock(&self.0.state);
        let key = Key::File(real.to_path_buf());
        if let Some(i) = s.items.iter().position(|i| i.key == key) {
            s.items[i].folder |= folder;
            s.update(i, look, net);
            return Some((s.items[i].id.clone(), false));
        }
        let file = real.file_name().unwrap_or_default().to_string_lossy();
        // "index.html" alone says nothing
        let name = match real.parent().and_then(Path::file_name) {
            Some(d) if file == "index.html" => format!("{}/{}", d.to_string_lossy(), file),
            _ => file.into_owned(),
        };
        let mut item = Item::new(id.clone(), key, sanitize::clean(&name).replace('\n', " "), kind);
        item.folder = folder;
        item.lang = kinds::language(real, kind).into();
        (item.stamp, item.size, item.now, item.net) = (Some(look.stamp), look.size, look.text.map(Into::into), net);
        s.add(item);
        Some((id, true))
    }

    /// Files can also change without the tools of this module: look at them now and then.
    fn refresh(&self) {
        let _disk = match self.0.disk.try_lock() {
            Ok(g) => g,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => return,
        };
        let files: Vec<_> = {
            let mut s = lock(&self.0.state);
            if s.checked.is_some_and(|t| t.elapsed() < self.0.pause) {
                return;
            }
            s.checked = Some(Instant::now());
            s.items.iter().filter_map(|i| Some((i.id.clone(), i.file()?.to_path_buf(), i.kind, i.stamp))).collect()
        };
        for (id, real, kind, stamp) in files {
            // one that is gone stays on the list with what is still in memory
            if disk::stamp_of(&real).is_none_or(|now| Some(now) == stamp) {
                continue;
            }
            let Some(look) = disk::look(&real, kind, MAX_TEXT as u64) else { continue };
            let net = net(&real, kind, &look);
            let mut s = lock(&self.0.state);
            if let Some(i) = s.items.iter().position(|i| i.id == id) {
                s.update(i, look, net);
            }
        }
    }
}

fn net(real: &Path, kind: Kind, look: &disk::Look) -> bool {
    (kind.is_page() || kinds::ending(real) == "css") && look.text.as_deref().is_some_and(kinds::uses_net)
}

impl Panel for Artifacts {
    fn show_file(&self, file: &Path, folder: bool, label: &str) -> Option<&'static str> {
        let real = file.canonicalize().ok()?;
        let kind = disk::kind_of(&real)?;
        let (id, _) = self.add(&real, kind, folder)?;
        let mut s = lock(&self.0.state);
        s.step(label, Key::File(real));
        let net = s.find(&id).is_some_and(|i| i.net);
        s.open = Some(id);
        Some(if net && kind.is_page() { " The window has no internet: what the page loads from there is missing. Put such files next to the page, or tell the user to open it outside." } else { "" })
    }

    fn show_server(&self, url: &str, label: &str) {
        let Some(id) = new_id() else { return };
        let mut s = lock(&self.0.state);
        let key = Key::Url(url.into());
        s.step(label, key.clone());
        let id = match s.items.iter_mut().find(|i| i.key == key) {
            Some(i) => {
                i.rev += 1; // started again: load it again
                i.id.clone()
            }
            None => {
                let name = url.strip_prefix("http://").unwrap_or(url).trim_end_matches('/').to_string();
                s.add(Item::new(id.clone(), key, name, Kind::Server));
                id
            }
        };
        s.changed = true;
        s.open = Some(id);
    }

    fn wrote(&self, file: &Path, new: bool, label: &str) {
        let Ok(real) = file.canonicalize() else { return };
        let Some(kind) = disk::kind_of(&real) else { return };
        let known = {
            let mut s = lock(&self.0.state);
            s.step(label, Key::File(real.clone()));
            if new {
                s.created.insert(real.clone());
            }
            if kinds::is_page_part(&real) || matches!(kinds::ending(&real).as_str(), "json" | "csv") {
                s.part_changed(&real);
            }
            s.items.iter().any(|i| i.file() == Some(&real))
        };
        if kind.is_source() && !known {
            return;
        }
        // a page opens once; after that it only changes
        if let Some((id, true)) = self.add(&real, kind, false).filter(|_| kind.is_page()) {
            lock(&self.0.state).open = Some(id);
        }
    }

    fn close(&self) {
        self.0.closed.store(true, Ordering::SeqCst);
        lock(&self.0.temp).take();
    }
}

/// A folder that only the user can open; removed when this is dropped.
struct Temp(PathBuf);

impl Temp {
    fn new() -> Result<Temp, String> {
        let name = format!("kestrel-show-{}", new_id().ok_or("no random numbers from /dev/urandom")?);
        let d = std::env::temp_dir().join(name);
        // fails if somebody else made it before
        std::fs::DirBuilder::new().mode(0o700).create(&d).map_err(|e| format!("no temp folder: {}", e))?;
        Ok(Temp(d))
    }

    fn put(&self, name: &str, text: &str) -> Result<PathBuf, String> {
        let p = self.0.join(name);
        let f = std::fs::File::options().write(true).create(true).truncate(true).mode(0o600).open(&p);
        f.and_then(|mut f| f.write_all(text.as_bytes())).map_err(|e| format!("cannot write a temp file: {}", e))?;
        Ok(p)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
