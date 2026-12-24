//! Reading a window: what is in it now, what changed after an action, and waiting for a text.

use super::super::screen::{changes, is_echo, items, matching, Item};
use super::super::tools::{clip, obj, result_text, text};
use super::super::{Mcp, SHOT_ON};
use super::{failed, raw_text, Fault, RAW_CAP};
use crate::json::{self, Val};
use crate::sanitize;
use std::path::{Component, Path};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Time for a window to show the effect of an action, and once more if nothing can be seen yet.
pub(super) const SETTLE: Duration = Duration::from_millis(80);
pub(super) const LATE: Duration = Duration::from_millis(180);
/// So long a reading may be used to find an element, and a list of windows to tell which ones are new.
pub(super) const FRESH: Duration = Duration::from_secs(8);
/// Most readings until a window has come to rest after several actions.
const REST_MAX: usize = 5;
pub(super) const NOTHING: &str = "Nothing visible changed in the window.";
pub(super) const NO_TEXT: &str = "This window shows no text to programs.";
const WAIT_STEP: Duration = Duration::from_millis(300);
const WAIT_LINES: usize = 20;
/// Elements of a window that are read; web pages have thousands.
const NODES: f64 = 6000.0;
const FILE_CAP: u64 = 4 * 1024 * 1024;

/// What was in a window, and the program's name for that state. Element numbers are only good together with it.
pub(super) struct Reading {
    pub(super) window: u64,
    pub(super) snapshot: Val,
    pub(super) items: Vec<Item>,
    /// Width and height of the window in the units of its elements.
    pub(super) size: Option<(f64, f64)>,
    at: Instant,
    /// A web page: there the action "activate" of a field only gives it the focus.
    pub(super) web: bool,
    /// Something was clicked or filled in since: elements may stand elsewhere, so the mouse needs a new reading.
    pub(super) touched: bool,
    /// The window may show something else by now: not good for finding elements, only for telling what changed.
    pub(super) stale: bool,
}

impl Reading {
    /// Of all that a list could show.
    pub(super) fn hash(&self) -> u64 {
        super::delta::hash_of(self.items.iter().map(Item::line).collect::<Vec<_>>())
    }
}

/// Sleep, but not on after the user stopped. False: stopped.
pub(super) fn pause(time: Duration, cancel: &AtomicBool) -> bool {
    let end = Instant::now() + time;
    while !cancel.load(Ordering::SeqCst) {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return true;
        }
        std::thread::sleep(left.min(Duration::from_millis(20)));
    }
    false
}

/// Add screen text, up to the cap. A text that was cut has exactly RAW_CAP bytes, so the caller can notice.
pub(super) fn keep_raw(raw: &mut String, more: &str) {
    raw.push_str(more);
    if raw.len() > RAW_CAP {
        let mut end = RAW_CAP;
        while !raw.is_char_boundary(end) {
            end -= 1;
        }
        raw.truncate(end);
        raw.push_str(&" ".repeat(RAW_CAP - end));
    }
}

impl Mcp {
    /// Can elements of this window be looked up in the last reading?
    pub(super) fn has_fresh(&self, id: u64) -> bool {
        self.desk.last.as_ref().is_some_and(|l| l.window == id && !l.stale && l.at.elapsed() < FRESH)
    }

    /// Read the window and keep that as the last reading.
    pub(super) fn read_anew(&mut self, server: usize, id: u64, cancel: &AtomicBool) -> Result<(), Fault> {
        // an action a moment ago may not show yet
        if self.desk.last.as_ref().is_some_and(|l| l.window == id && (l.touched || l.stale)) && !pause(LATE, cancel) {
            return Err(Fault::Silent("stopped by user; this action was not done".into()));
        }
        let now = self.read_window(server, id, cancel)?;
        self.desk.last = Some(now);
        Ok(())
    }

    pub(super) fn read_window(&mut self, server: usize, id: u64, cancel: &AtomicBool) -> Result<Reading, Fault> {
        // the program forgets the old state even if it then cannot read the new one
        if let Some(l) = &mut self.desk.last {
            l.stale = true;
        }
        let args = obj([("window_id", Val::Num(id as f64)), (SHOT_ON, Val::Bool(false)), ("max_nodes", Val::Num(NODES)), ("tree_detail", text("compact"))]);
        let res = self.request(server, "get_app_state", args, cancel)?;
        let raw = raw_text(&res);
        keep_raw(&mut self.desk.raw, &raw);
        let state = json::parse(&raw).ok().filter(|_| !failed(&res)).ok_or_else(|| Fault::Program(result_text(&res)))?;
        // null if there is no such window: that must not replace what is known about it
        if let Some(w) = state.get("window_context").filter(|w| matches!(w, Val::Obj(_))) {
            self.desk.windows.learn(id, w);
        }
        self.reading_from(id, &state)
    }

    /// The tree that came with the answer to an action. None if there is none or not all of it: then the window has to be
    /// read. (With an action the program reads at most 1000 elements.)
    pub(super) fn tree_in(&mut self, id: u64, reply: &Val) -> Option<Reading> {
        let is = |k: &str| reply.get(k).and_then(Val::as_bool);
        let cut = is("accessibility_tree_truncated") == Some(true) || is("tree_scoped") == Some(false);
        let part = is("accessibility_tree_partial") == Some(true) && reply.get("accessibility_tree_spill").is_none();
        // empty for example after the action closed the window: reading it says so
        let empty = reply.get("accessibility_tree").and_then(Val::as_arr).is_none_or(|t| t.is_empty()) && reply.get("accessibility_tree_spill").is_none();
        if cut || part || empty {
            return None;
        }
        if let Some(t) = reply.get("accessibility_tree") {
            keep_raw(&mut self.desk.raw, &t.to_json());
        }
        self.reading_from(id, reply).ok()
    }

    fn reading_from(&mut self, id: u64, state: &Val) -> Result<Reading, Fault> {
        // a large tree is in a file of the program's own folder
        let file = state.get("accessibility_tree_spill").and_then(|s| s.get_str("path")).map(read_spill).transpose()?;
        keep_raw(&mut self.desk.raw, file.as_deref().unwrap_or(""));
        let file = file.map(|f| json::parse(&f)).transpose()?;
        // a window that is gone comes as an empty tree with the reason beside it
        let wrong = ["accessibility_error", "window_error"].iter().any(|k| state.get_str(k).is_some());
        let tree = file.as_ref().or(state.get("accessibility_tree")).and_then(Val::as_arr).filter(|t| !(t.is_empty() && wrong)).ok_or_else(|| {
            let why = ["accessibility_error", "window_error"].iter().find_map(|k| state.get_str(k)).unwrap_or("it offers no text to programs");
            Fault::Program(format!("the window could not be read: {}", clip(why, 300)))
        })?;
        // only browsers offer these
        let web = tree.iter().filter_map(|n| n.get("actions").and_then(Val::as_arr)).flatten();
        let web = web.filter_map(|a| a.as_str().or_else(|| a.get_str("name"))).any(|a| matches!(a, "clickAncestor" | "jump"));
        let snapshot = state.get("snapshot_id").cloned().unwrap_or(Val::Null);
        Ok(Reading { window: id, snapshot, items: items(tree), size: super::super::screen::window_size(tree), at: Instant::now(), web, touched: false, stale: false })
    }

    /// Tell what is different in the window since before the action, or since before the first one of a batch. `tree`:
    /// what came with the answer to the action. `rest`: after several actions the program may still be busy with the first
    /// ones, so read until nothing changes any more. Never an error: the action is done.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn seen_after(&mut self, server: usize, id: u64, tree: Option<Reading>, wait: Duration, retry: bool, rest: bool, cancel: &AtomicBool) -> String {
        let last = self.desk.last.take().filter(|l| l.window == id).map(|l| l.items);
        let before = match self.desk.batch.take().filter(|b| b.window == id) {
            Some(b) => b.before,
            None => last,
        };
        let same = |now: &Reading| before.as_ref().is_some_and(|b| changes(b, &now.items).is_none());
        let start = self.desk.raw.len();
        let mut now = match tree {
            Some(t) => Ok(t),
            None if pause(wait, cancel) => self.read_window(server, id, cancel),
            None => Err(Fault::Silent("stopped by user".into())),
        };
        let times = if rest { REST_MAX } else { usize::from(retry && now.as_ref().is_ok_and(same)) };
        for _ in 0..times {
            let Ok(old) = &mut now else { break };
            if !pause(LATE, cancel) {
                break;
            }
            // the same text twice would only fill up what is kept of the screen
            let first = self.desk.raw.split_off(start.min(self.desk.raw.len()));
            match self.read_window(server, id, cancel) {
                Ok(later) => {
                    let still = changes(&old.items, &later.items).is_none();
                    now = Ok(later);
                    if still {
                        break;
                    }
                }
                Err(e @ Fault::Program(_)) if rest => now = Err(e), // it closed in the meantime
                Err(_) => {
                    old.stale = true;
                    keep_raw(&mut self.desk.raw, &first);
                    break;
                }
            }
        }
        match now {
            Ok(now) => {
                let changed = before.as_ref().map(|b| changes(b, &now.items));
                let blind = now.items.is_empty() && !matches!(changed, Some(Some(_)));
                self.desk.last = Some(now);
                // the effect may be a window of its own, for example a dialog
                let opened = self.opened(server, id, matches!(changed, Some(None)), cancel);
                let seen = match changed {
                    _ if blind => format!("{}{}", NO_TEXT, if self.desk.reads_screen() { super::ocr::HINT } else { "" }),
                    Some(c) => c.unwrap_or_else(|| NOTHING.into()),
                    None => "Read the window with get_app_state to see the effect.".into(),
                };
                match opened {
                    Some(new) => {
                        keep_raw(&mut self.desk.raw, &format!("\n{}", new));
                        format!("{}\n{}", seen, new)
                    }
                    None => seen,
                }
            }
            // for example a click that closed the window
            Err(e) => {
                let moved = if matches!(e, Fault::Program(_)) { self.moved(server, id, cancel).ok().flatten() } else { None };
                format!("The window could not be read afterwards ({}).{}", clip(&e.text(), 200), moved.map_or(String::new(), |m| format!(" {}", m)))
            }
        }
    }

    /// Read the window again and again until a line has this text. The program has no such tool.
    pub(super) fn wait_for(&mut self, server: usize, id: u64, want: &str, secs: u64, cancel: &AtomicBool) -> Result<String, Fault> {
        let end = Instant::now() + Duration::from_secs(secs);
        loop {
            self.desk.raw.clear(); // only the last reading gets into the result
            let trouble = match self.read_window(server, id, cancel) {
                Ok(now) => {
                    // a search word stands in its field at once, long before the page with the results is there
                    let typed = self.desk.typed.as_ref().filter(|t| t.0 == id).map_or("", |t| t.1.as_str());
                    let mut hits = matching(now.items.iter().filter(|i| !is_echo(i, typed)), want);
                    if hits.is_empty() && Instant::now() + WAIT_STEP >= end {
                        hits = matching(&now.items, want);
                        hits.extend((!hits.is_empty()).then(|| "(only in the field you typed into)".to_string()));
                    }
                    self.desk.last = Some(now);
                    if !hits.is_empty() {
                        let more = hits.len().saturating_sub(WAIT_LINES);
                        hits.truncate(WAIT_LINES);
                        hits.extend((more > 0).then(|| format!("[... {} more ...]", more)));
                        return Ok(hits.join("\n"));
                    }
                    None
                }
                Err(e @ Fault::Program(_)) => match self.moved(server, id, cancel) {
                    Ok(None) => Some(e.text()), // it is still there, maybe just loading
                    _ => return Err(e),
                },
                Err(e) => return Err(e),
            };
            if Instant::now() + WAIT_STEP >= end {
                let why = trouble.map_or(String::new(), |t| format!(" The last reading failed: {}.", clip(&t, 200)));
                return Err(Fault::Mine(format!(
                    "no line with \"{}\" appeared within {} s.{} Look with get_app_state what the window shows instead of waiting again.",
                    clip(want, 100), secs, why
                )));
            }
            if !pause(WAIT_STEP, cancel) {
                return Err(Fault::Silent("stopped by user".into()));
            }
        }
    }
}

/// Only a plain file below the program's folder in XDG_RUNTIME_DIR.
pub(super) fn read_spill(path: &str) -> Result<String, String> {
    let p = Path::new(path);
    let own = std::env::var_os("XDG_RUNTIME_DIR").is_some_and(|d| !d.is_empty() && p.starts_with(Path::new(&d).join("computer-use-linux")));
    let plain = p.components().all(|c| c != Component::ParentDir) && p.symlink_metadata().is_ok_and(|m| m.is_file() && m.len() <= FILE_CAP);
    if !(own && plain) {
        return Err(format!("the window's text is in a file that kestrel does not read: {}", clip(&sanitize::clean(path), 200)));
    }
    std::fs::read_to_string(p).map_err(|e| format!("the window's text could not be read: {}", e))
}
