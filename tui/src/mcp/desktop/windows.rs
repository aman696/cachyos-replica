//! Which windows there are: the program behind a window id, and where a window went whose id is gone.

use super::super::tools::{clip, obj};
use super::super::Mcp;
use super::reading::FRESH;
use super::{raw_text, whole};
use crate::json::{self, Val};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

/// Windows that are no longer there and are still remembered.
const GONE_MAX: usize = 200;
/// New windows that are named after an action.
const NEW_MAX: usize = 3;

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
    /// When the last whole list came; None: `open` may lack some.
    listed: Option<Instant>,
}

impl Windows {
    /// `program "title"`
    pub(super) fn name(&self, id: u64) -> Option<String> {
        self.open.get(&id).map(|w| format!("{} \"{}\"", w.app, w.title))
    }

    /// The program of a window that is open, and its process if known.
    pub(super) fn owner(&self, id: u64) -> Option<(&str, Option<u64>)> {
        self.open.get(&id).map(|w| (w.app.as_str(), w.pid))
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
        self.listed = Some(Instant::now());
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
        self.listed = None;
    }

    /// The ids of all open windows. None if the list is old or lacks this window: then a window that is not in it may
    /// have been there for long.
    pub(super) fn ids(&self, id: u64) -> Option<BTreeSet<u64>> {
        let whole = self.listed.is_some_and(|t| t.elapsed() < FRESH) && self.open.contains_key(&id);
        whole.then(|| self.open.keys().copied().collect())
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
    /// Id, program and title of all open windows.
    pub fn windows(&self) -> Vec<(u64, &str, &str)> {
        self.desk.windows.open.iter().map(|(id, w)| (*id, w.app.as_str(), w.title.as_str())).collect()
    }

    /// Program and title of the window a call is about, if known.
    pub fn window_of(&self, args: &str) -> Option<String> {
        self.desk.windows.name(id_in(args)?)
    }

    /// The program alone.
    pub fn app_of(&self, args: &str) -> Option<&str> {
        self.desk.windows.owner(id_in(args)?).map(|o| o.0)
    }

    /// Window id, program and pid of the window a call is about, if known.
    pub fn owner_of(&self, args: &str) -> Option<(u64, String, Option<u64>)> {
        let id = id_in(args)?;
        let (app, pid) = self.desk.windows.owner(id)?;
        Some((id, app.to_string(), pid))
    }

    /// Browser windows newly opened during the last call, drained so each is handled once.
    pub fn take_new_browsers(&mut self) -> Vec<(u64, String, Option<u64>)> {
        std::mem::take(&mut self.desk.new_browsers)
    }

    /// Name and tooltip of the element a call is about, if it is in the last reading of that window. One target can mean
    /// another element for typing than for a click; then this has both.
    pub fn meaning_of(&self, args: &str) -> Option<String> {
        let args = json::parse(args).ok()?;
        let last = self.desk.last.as_ref().filter(|l| args.get("window_id").and_then(whole) == Some(l.window))?;
        let nth = args.get("nth").and_then(whole);
        // as the action reads it: a number is a name, too
        let target = args.get("target").map(|t| t.as_str().map_or_else(|| t.to_json(), str::to_string))?;
        let mut both: Vec<String> = [false, true].iter().filter_map(|edit| super::super::screen::pick(&last.items, &target, nth, *edit).ok()).map(|i| {
            // an entry of a list does something when it is picked, like a button
            let picked = args.get("value").or(args.get("text")).and_then(Val::as_str).filter(|_| i.kind == super::super::screen::Kind::Choice);
            picked.map_or(i.meaning(), |p| format!("{} {}", i.meaning(), p))
        }).collect();
        both.dedup();
        (!both.is_empty()).then(|| both.join(" "))
    }

    /// Are the developer tools of a browser open in the window of this call, as far as it was read, or is it their own?
    pub fn shows_developer_tools(&self, args: &str) -> bool {
        let Some(id) = json::parse(args).ok().and_then(|a| a.get("window_id").and_then(whole)) else { return false };
        let own = self.window_of(args).and_then(|w| w.split_once('"').map(|(_, title)| super::super::screen::is_developer_tools(title))).unwrap_or(false);
        own || self.desk.last.as_ref().is_some_and(|l| l.window == id && l.items.iter().any(super::super::screen::Item::is_developer_tools))
    }

    /// For the next call: entries of a list with such a name are not taken. None: any may be.
    pub fn refuse_entries(&mut self, risky: Option<fn(&str) -> bool>) {
        self.desk.refused = risky;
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
        self.desk.listed = true;
        self.request(server, "list_windows", obj([]), cancel).is_ok_and(|res| self.desk.windows.learn_all(&raw_text(&res)))
    }

    /// The windows that were not there before the action, or before the first one of a batch. `ask`: get a new list, but
    /// only one for each result; else only what is known by now counts (every step of a batch begins with a new list).
    pub(super) fn opened(&mut self, server: usize, id: u64, ask: bool, cancel: &AtomicBool) -> Option<String> {
        let known = self.desk.known.take()?;
        if ask && !self.desk.listed && !cancel.load(Ordering::SeqCst) {
            self.learn_windows(server, cancel);
        }
        // a list without the window that was just read is not to be trusted
        let open = Some(&self.desk.windows.open).filter(|o| o.contains_key(&id))?;
        let new: Vec<(u64, &Window)> = open.iter().filter(|(n, _)| !known.contains(n)).map(|(n, w)| (*n, w)).collect();
        for (n, w) in &new {
            if super::focus::is_browser(&w.app) {
                self.desk.new_browsers.push((*n, w.app.clone(), w.pid));
            }
        }
        let mut lines: Vec<String> = new.into_iter().map(|(n, w)| format!("New window opened: window_id {} {} \"{}\"", n, w.app, w.title)).collect();
        let more = lines.len().saturating_sub(NEW_MAX);
        lines.truncate(NEW_MAX);
        lines.extend((more > 0).then(|| format!("[... {} more new windows: call list_windows ...]", more)));
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    /// After something failed: is the window still there? Err: nobody knows.
    pub(super) fn moved(&mut self, server: usize, id: u64, cancel: &AtomicBool) -> Result<Option<String>, ()> {
        if self.learn_windows(server, cancel) { Ok(self.desk.windows.moved(id)) } else { Err(()) }
    }
}

fn id_in(args: &str) -> Option<u64> {
    json::parse(args).ok()?.get("window_id").and_then(whole)
}
