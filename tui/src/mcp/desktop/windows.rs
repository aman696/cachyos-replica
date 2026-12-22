//! Which windows there are: the program behind a window id, and where a window went whose id is gone.

use super::super::tools::{clip, obj};
use super::super::Mcp;
use super::{raw_text, whole};
use crate::json::{self, Val};
use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;

/// Windows that are no longer there and are still remembered.
const GONE_MAX: usize = 200;

#[derive(Clone)]
pub(super) struct Window {
    app: String,
    pid: Option<u64>,
    title: String,
}

#[derive(Default)]
pub(super) struct Windows {
    open: BTreeMap<u64, Window>,
    /// Kept so that Qwen can be told the new id of the same program's window. Never used to say what an id is now.
    gone: BTreeMap<u64, Window>,
}

impl Windows {
    /// `program "title"`
    pub(super) fn name(&self, id: u64) -> Option<String> {
        self.open.get(&id).map(|w| format!("{} \"{}\"", w.app, w.title))
    }

    pub(super) fn learn(&mut self, id: u64, w: &Val) {
        let part = |k: &str| clip(w.get_str(k).unwrap_or(""), 80);
        // a window that was only read may come without its process
        let pid = w.get("pid").and_then(Val::as_u64).or_else(|| self.open.get(&id).filter(|o| o.app == part("app_id")).and_then(|o| o.pid));
        self.gone.remove(&id);
        self.open.insert(id, Window { app: part("app_id"), pid, title: part("title") });
    }

    /// Take over a new list; false if this is none.
    pub(super) fn learn_all(&mut self, raw: &str) -> bool {
        let Ok(v) = json::parse(raw) else { return false };
        let Some(all) = v.get("windows").and_then(Val::as_arr) else { return false };
        self.gone.append(&mut self.open);
        for w in all {
            if let Some(id) = w.get("window_id").and_then(whole) {
                self.learn(id, w);
            }
        }
        while self.gone.len() > GONE_MAX {
            self.gone.pop_first();
        }
        true
    }

    fn forget(&mut self) {
        self.gone.append(&mut self.open);
    }

    /// If this window is gone: what to tell Qwen. Acting on the other window by ourselves would be a guess.
    pub(super) fn moved(&self, id: u64) -> Option<String> {
        if self.open.contains_key(&id) {
            return None;
        }
        let old = self.gone.get(&id);
        let same = |w: &Window| old.is_some_and(|o| !o.app.is_empty() && o.app == w.app && o.pid == w.pid);
        let now: Vec<String> = self.open.iter().filter(|(_, w)| same(w)).take(10).map(|(n, w)| format!("window_id {} \"{}\"", n, w.title)).collect();
        Some(match (now.len(), old) {
            (0, _) => format!("There is no window {} any more: call list_windows.", id),
            (1, Some(o)) => format!("There is no window {} any more. {} now has {}: use that id if it is the window you mean.", id, o.app, now[0]),
            _ => format!("There is no window {} any more. The same program has: {}. Use the id of the one you mean.", id, now.join(", ")),
        })
    }
}

impl Mcp {
    /// Program and title of the window a call is about, if known.
    pub fn window_of(&self, args: &str) -> Option<String> {
        self.desk.windows.name(id_in(args)?)
    }

    /// The program alone.
    pub fn app_of(&self, args: &str) -> Option<&str> {
        self.desk.windows.open.get(&id_in(args)?).map(|w| w.app.as_str())
    }

    /// Name and tooltip of the element a call is about, if it is in the last reading of that window.
    pub fn meaning_of(&self, args: &str) -> Option<String> {
        let args = json::parse(args).ok()?;
        let last = self.desk.last.as_ref().filter(|l| args.get("window_id").and_then(whole) == Some(l.window))?;
        let nth = args.get("nth").and_then(whole);
        let target = args.get("target")?.as_str()?;
        [false, true].iter().find_map(|edit| super::super::screen::pick(&last.items, target, nth, *edit).ok()).map(|i| i.meaning())
    }

    /// Ask again which windows there are: the id of a closed window can come back for another program.
    pub fn refresh_windows(&mut self, cancel: &AtomicBool) {
        if let Some(server) = self.servers.iter().position(|s| s.preset) {
            if !self.learn_windows(server, cancel) {
                // no answer: what was known may be wrong by now, so nothing is known
                self.desk.windows.forget();
            }
        }
    }

    /// False if there was no answer.
    fn learn_windows(&mut self, server: usize, cancel: &AtomicBool) -> bool {
        self.request(server, "list_windows", obj([]), cancel).is_ok_and(|res| self.desk.windows.learn_all(&raw_text(&res)))
    }

    /// After something failed: is the window still there? Err: nobody knows.
    pub(super) fn moved(&mut self, server: usize, id: u64, cancel: &AtomicBool) -> Result<Option<String>, ()> {
        if self.learn_windows(server, cancel) { Ok(self.desk.windows.moved(id)) } else { Err(()) }
    }
}

fn id_in(args: &str) -> Option<u64> {
    json::parse(args).ok()?.get("window_id").and_then(whole)
}
