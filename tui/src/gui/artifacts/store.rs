//! The list itself: its items, their earlier versions, and the limit for all of them together.

use super::disk::{Look, Stamp};
use super::kinds::Kind;
use crate::json::Val;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

/// Versions of a text file, with the newest.
pub const MAX_VERSIONS: usize = 20;
/// All texts in memory together.
const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_ITEMS: usize = 200;
const MAX_STEPS: usize = 5000;

#[derive(Clone, Debug, PartialEq)]
pub enum Key {
    /// The real path; for a folder that of its index.html.
    File(PathBuf),
    Url(String),
    /// The address of a page that the VM read.
    Page(String),
    Snippet,
}

pub struct Item {
    pub id: String,
    pub key: Key,
    pub name: String,
    pub kind: Kind,
    pub lang: String,
    /// Shown as a folder: outside it needs a server.
    pub folder: bool,
    pub size: u64,
    pub net: bool,
    /// Grows with every change.
    pub rev: u64,
    pub stamp: Option<Stamp>,
    /// Earlier versions, the oldest first, each with a number that says which is older over all items.
    old: VecDeque<(u64, Arc<str>)>,
    /// The newest version. Of a file it becomes an earlier one with the next change; the preview reads the disk.
    pub now: Option<Arc<str>>,
    /// When `now` came.
    age: u64,
    pub quotes: Arc<[String]>,
}

impl Item {
    pub fn new(id: String, key: Key, name: String, kind: Kind) -> Self {
        Item { id, key, name, kind, lang: "text".into(), folder: false, size: 0, net: false, rev: 1, stamp: None, old: VecDeque::new(), now: None, age: 0, quotes: Arc::new([]) }
    }

    pub fn file(&self) -> Option<&Path> {
        match &self.key {
            Key::File(p) => Some(p),
            _ => None,
        }
    }

    fn bytes(&self) -> usize {
        self.old.iter().map(|o| o.1.len()).sum::<usize>() + self.now.as_ref().map_or(0, |t| t.len()) + self.quotes.iter().map(String::len).sum::<usize>()
    }

    pub fn json(&self) -> Val {
        let s = |v: &str| Val::Str(v.into());
        let path = match &self.key {
            Key::File(p) => s(&p.to_string_lossy()),
            Key::Page(a) => s(a),
            _ => Val::Null,
        };
        let url = if let Key::Url(u) = &self.key { s(u) } else { Val::Null };
        let pairs = [
            ("id", s(&self.id)), ("name", s(&self.name)), ("path", path), ("kind", s(self.kind.name())),
            ("versions", Val::Num((self.old.len() + 1) as f64)), ("rev", Val::Num(self.rev as f64)),
            ("size", Val::Num(self.size as f64)), ("net", Val::Bool(self.net)), ("url", url),
        ];
        Val::Obj(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    }
}

/// One version of an item, to be sent without a lock.
pub struct Version {
    pub kind: Kind,
    pub name: String,
    pub lang: String,
    pub address: String,
    pub quotes: Arc<[String]>,
    /// The file of the item.
    pub file: Option<PathBuf>,
    /// Read this version from here; None: it is in `kept`.
    pub path: Option<PathBuf>,
    pub kept: Option<Arc<str>>,
}

pub struct State {
    pub items: Vec<Item>,
    /// Lines of the chat and what they made.
    pub steps: HashMap<String, Key>,
    /// Files that `write` made new.
    pub created: HashSet<PathBuf>,
    pub changed: bool,
    pub open: Option<String>,
    pub checked: Option<Instant>,
    pub snippets: usize,
    pub port: u16,
    pub max_bytes: usize,
    pub clock: u64,
}

impl Default for State {
    fn default() -> Self {
        State {
            items: Vec::new(), steps: HashMap::new(), created: HashSet::new(), changed: false, open: None, checked: None, snippets: 0, port: 0,
            max_bytes: MAX_BYTES, clock: 0,
        }
    }
}

impl State {
    pub fn find(&self, id: &str) -> Option<&Item> {
        self.items.iter().find(|i| i.id == id)
    }

    pub fn step(&mut self, label: &str, key: Key) {
        if self.steps.len() >= MAX_STEPS {
            self.steps.clear();
        }
        self.steps.insert(label.into(), key);
    }

    /// May leave out the new item, if nothing can make room for it.
    pub fn add(&mut self, mut item: Item) {
        self.clock += 1;
        item.age = self.clock;
        if self.items.len() >= MAX_ITEMS {
            self.items.remove(0);
        }
        self.items.push(item);
        self.changed = true;
        self.trim();
        if self.bytes() > self.max_bytes {
            self.items.pop();
        }
    }

    /// The file of this item was looked at again.
    pub fn update(&mut self, i: usize, look: Look, net: bool) {
        let Some(item) = self.items.get_mut(i) else { return };
        let same = match (&item.now, &look.text) {
            (Some(a), Some(b)) => **a == **b,
            (None, None) => item.stamp == Some(look.stamp),
            // the copy was dropped to save memory: take it again
            (None, Some(_)) => item.stamp == Some(look.stamp),
            (Some(_), None) => false,
        };
        item.stamp = Some(look.stamp);
        if same {
            if item.now.is_none() {
                item.now = look.text.map(Into::into);
                self.trim();
            }
            return;
        }
        self.clock += 1;
        if let Some(t) = item.now.take() {
            item.old.push_back((item.age, t));
            if item.old.len() >= MAX_VERSIONS {
                item.old.pop_front();
            }
        }
        (item.now, item.age, item.size, item.net) = (look.text.map(Into::into), self.clock, look.size, net);
        item.rev += 1;
        self.changed = true;
        self.trim();
    }

    /// A style or script that a page of the same folder may use: the page is loaded again.
    pub fn part_changed(&mut self, file: &Path) {
        for i in self.items.iter_mut().filter(|i| i.kind == Kind::Html) {
            if i.file().is_some_and(|p| p != file && p.parent().is_some_and(|d| file.starts_with(d))) {
                i.rev += 1;
                self.changed = true;
            }
        }
    }

    pub fn bytes(&self) -> usize {
        self.items.iter().map(Item::bytes).sum()
    }

    /// Room for new texts: the oldest versions go first, then the oldest pages of the VM. After that the copies of files
    /// whose newest version is on the disk anyway.
    fn trim(&mut self) {
        while self.bytes() > self.max_bytes {
            let oldest = |f: &dyn Fn(&Item) -> Option<u64>| self.items.iter().enumerate().filter_map(|(n, i)| Some((f(i)?, n))).min().map(|m| m.1);
            if let Some(n) = oldest(&|i| i.old.front().map(|o| o.0)) {
                self.items[n].old.pop_front();
            } else if let Some(n) = oldest(&|i| (i.kind == Kind::Webpage).then_some(i.age)) {
                self.items.remove(n);
            } else if let Some(n) = oldest(&|i| i.file().and(i.now.as_ref()).map(|_| i.age)) {
                self.items[n].now = None;
            } else {
                return;
            }
            self.changed = true;
        }
    }

    /// `n` from 1; the last one is the newest.
    pub fn version(&self, id: &str, n: usize) -> Option<Version> {
        let i = self.find(id)?;
        let newest = n == i.old.len() + 1;
        let kept = if newest { i.now.clone() } else { Some(i.old.get(n.checked_sub(1)?)?.1.clone()) };
        let file = i.file().map(Path::to_path_buf);
        let address = if let Key::Page(a) = &i.key { a.clone() } else { String::new() };
        Some(Version { kind: i.kind, name: i.name.clone(), lang: i.lang.clone(), address, quotes: i.quotes.clone(), path: file.clone().filter(|_| newest), file, kept })
    }
}
