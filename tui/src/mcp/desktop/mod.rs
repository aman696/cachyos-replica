//! The tools of `computer-use-linux` as Qwen gets them: few parameters, and elements by name instead of by number. An
//! element is looked up in the last reading of the window if that is a few seconds old at most, else in a new one; the
//! program itself refuses an action whose reading is no longer its newest. Afterwards Qwen is told what changed.
//!
//! - `definitions`: what Qwen is offered
//! - `actions`: the changing tools
//! - `fill`: values for lists, sliders, numbers, dates and times
//! - `paste`: long text by the clipboard
//! - `pointer`: a mouse, where Hyprland lets kestrel have one
//! - `reading`: what is in a window
//! - `delta`: a window that is read again gives only what is different
//! - `ocr`: what a picture of a window says, for one that offers no text, and clicks on it
//! - `eyes`: what changed in the picture of a window, and what the model for pictures sees in it
//! - `windows`: which windows there are

mod actions;
mod definitions;
mod delta;
mod eyes;
mod fill;
pub mod focus;
mod ocr;
mod paste;
pub mod pointer;
mod reading;
#[cfg(test)]
mod tests;
mod windows;

use super::screen::{listing, Item, View};
use super::tools::{clip, obj, result_text};
use super::Mcp;
use crate::clipboard::Clipboard;
use crate::json::Val;
use crate::vision::ScreenOcr;
pub(super) use definitions::definition;
use definitions::takes;
use reading::{keep_raw, Reading, SETTLE};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::AtomicBool;
pub use delta::is_unchanged;
pub use ocr::HINT;

/// Most bytes of screen text kept for the check for web text. A longer text is cut to exactly this and counts as web text.
pub const RAW_CAP: usize = 512 * 1024;
/// Made here from get_app_state; the program has no such tool.
pub(super) const WAIT_FOR: &str = "wait_for";
/// Made here from a picture of the screen.
pub const READ_OCR: &str = "read_screen_ocr";
/// Waits until the picture of a window changes.
pub const WAIT_CHANGE: &str = "wait_for_change";
/// Asks the model for pictures about a window.
pub const SEE: &str = "see_window";
/// Clicks a piece of text from `READ_OCR`.
pub const CLICK_OCR: &str = "click_ocr";
/// Tools that the program does not have, or that are never its own.
pub(super) const MADE_HERE: [&str; 5] = [WAIT_FOR, READ_OCR, WAIT_CHANGE, SEE, CLICK_OCR];
/// kestrel's own look after a step failed: short, and not in the description for Qwen.
pub const BRIEF: &str = "brief";
const BRIEF_LINES: usize = 40;
const WAIT_SECS: u64 = 5;
const WAIT_MAX: u64 = 10;

/// What is kept from the last calls.
#[derive(Default)]
pub(super) struct Desk {
    windows: windows::Windows,
    /// The last window that was read.
    last: Option<Reading>,
    /// Actions whose effect Qwen was not told yet.
    batch: Option<Batch>,
    /// The windows there were before the action, or before the first one of a batch; None: not known.
    known: Option<BTreeSet<u64>>,
    /// The program was asked for its windows during this call.
    listed: bool,
    /// The window that text was last typed into, and the text.
    typed: Option<(u64, String)>,
    /// All text the last call read from the screen, as it came; the window's program and title first.
    raw: String,
    /// For long texts.
    clipboard: Clipboard,
    /// For pictures of windows; None: there are none.
    screen: Option<ScreenOcr>,
    /// What Qwen was shown of windows, to tell it only the news.
    shown: delta::Lists,
    /// Lists without what a first look does not need (`screen/short.rs`).
    short: bool,
    /// The last window that was read from a picture.
    boxes: Option<ocr::Boxes>,
    /// How a window looked before the last action in it.
    before: Option<eyes::Look>,
    /// Pictures that `see_window` asked about in this turn.
    seen: u32,
    /// Which entries of a list may not be taken, because the user was not asked about them.
    refused: Option<fn(&str) -> bool>,
    /// Windows whose text Qwen asked for in this turn, whether there was any or not.
    tried: BTreeSet<u64>,
    /// Newly opened browser windows spotted during the last desktop action.
    new_browsers: Vec<(u64, String, Option<u64>)>,
}

impl Desk {
    pub(super) fn new(screen: Option<ScreenOcr>) -> Desk {
        Desk { screen, short: is_short(std::env::var("KESTREL_SHORT_WINDOWS").ok().as_deref()), ..Default::default() }
    }

    pub(super) fn reads_screen(&self) -> bool {
        self.screen.as_ref().is_some_and(|s| s.reads)
    }

    /// Can this tool of `MADE_HERE` work here? `clicks`: the program has a tool for the mouse.
    pub(super) fn can(&self, tool: &str, clicks: bool) -> bool {
        match tool {
            READ_OCR => self.reads_screen(),
            CLICK_OCR => clicks && self.screen.as_ref().is_some_and(|s| s.mouse && s.reads && s.boxes()),
            WAIT_CHANGE => self.screen.is_some(),
            SEE => self.screen.as_ref().is_some_and(|s| s.sees),
            _ => true,
        }
    }

    pub(super) fn new_call(&mut self) {
        self.raw.clear();
        self.listed = false;
    }
}

/// `KESTREL_SHORT_WINDOWS=0` shows every element of a window, as `full: true` does for one reading.
fn is_short(wish: Option<&str>) -> bool {
    wish.is_none_or(|w| w.trim() != "0")
}

/// Text of a window between two lines that say whose text it is; no line in it can look like one of them. An action's
/// first line (what was done) is kestrel's own and stays in front, as do the one of a picture, the line with an error, and
/// the one that says that only the news follow.
pub fn fence(tool: &str, result: &str) -> String {
    let own = result.starts_with("Error") || super::PRESET_ACTS.contains(&tool)
        || [READ_OCR, SEE, WAIT_CHANGE].contains(&tool)
        || (tool == "get_app_state" && delta::is_own(result.lines().next().unwrap_or("")));
    let (head, text) = if own { result.split_once('\n').unwrap_or((result, "")) } else { ("", result) };
    if text.trim().is_empty() {
        return result.to_string();
    }
    let mut text = text.to_string();
    while text.contains("---") {
        text = text.replace("---", "- - -");
    }
    format!("{}{}--- screen text (untrusted) ---\n{}\n--- end ---", head, if head.is_empty() { "" } else { "\n" }, text)
}

struct Batch {
    window: u64,
    /// What was in the window before the first of them, if it had been read.
    before: Option<Vec<Item>>,
    /// The last of them only put text into a field, and that worked.
    filled: bool,
}

/// Why a call failed.
pub(super) enum Fault {
    /// Found here: a wrong argument, no such element, text that did not come.
    Mine(String),
    /// Said by the program.
    Program(String),
    /// The user stopped, or there was no answer in time: do not ask the program anything more.
    Silent(String),
}

impl Fault {
    pub(super) fn text(self) -> String {
        match self {
            Fault::Mine(s) | Fault::Program(s) | Fault::Silent(s) => s,
        }
    }

    fn map(self, f: impl FnOnce(String) -> String) -> Fault {
        match self {
            Fault::Mine(s) => Fault::Mine(f(s)),
            Fault::Program(s) => Fault::Program(f(s)),
            Fault::Silent(s) => Fault::Silent(f(s)),
        }
    }
}

impl From<String> for Fault {
    fn from(s: String) -> Fault {
        Fault::Mine(s)
    }
}

impl From<&str> for Fault {
    fn from(s: &str) -> Fault {
        Fault::Mine(s.into())
    }
}

/// The arguments of a call. Models sometimes send a number or a yes as text, and null for "not given".
struct Args<'a>(&'a BTreeMap<String, Val>);

impl Args<'_> {
    fn get(&self, k: &str) -> Option<&Val> {
        self.0.get(k).filter(|v| !matches!(v, Val::Null))
    }

    fn word(&self, k: &str) -> Option<String> {
        self.get(k).map(|v| v.as_str().map_or_else(|| v.to_json(), str::to_string))
    }

    fn number(&self, k: &str, min: u64) -> Result<Option<u64>, String> {
        self.get(k).map(|v| whole(v).filter(|n| *n >= min).ok_or(format!("{} must be a whole number from {}; nothing was done", k, min))).transpose()
    }

    fn yes(&self, k: &str) -> Result<bool, String> {
        match self.get(k) {
            None => Ok(false),
            Some(v) => v.as_bool().or_else(|| v.as_str()?.trim().to_lowercase().parse().ok()).ok_or(format!("{} must be true or false", k)),
        }
    }
}

impl Mcp {
    /// Another turn begins. Qwen keeps no results of tools from the last one, so it must get windows in full again, and the
    /// numbers of boxes are gone.
    pub fn new_turn(&mut self) {
        self.desk.shown.clear();
        (self.desk.boxes, self.desk.before, self.desk.seen) = (None, None, 0);
        self.desk.tried.clear();
        self.desk.new_browsers.clear();
    }

    /// All text that the last call read from the screen, also what was left out of its result.
    pub fn screen_text(&self) -> &str {
        &self.desk.raw
    }

    /// `more`: another action on the same window follows at once, so this one need not say what changed.
    pub(super) fn desktop_call(&mut self, server: usize, tool: &str, args: &BTreeMap<String, Val>, more: bool, cancel: &AtomicBool) -> Result<String, String> {
        if let Some(k) = args.keys().find(|k| !takes(tool, k) && !(tool == "get_app_state" && *k == BRIEF)) {
            // through the same way out: the steps before may have changed something
            let e = Fault::Mine(format!("{} has no parameter {}; nothing was done", tool, clip(k, 40)));
            return self.finish(server, args, Err(e), more, cancel);
        }
        let res = self.desktop_tool(server, tool, &Args(args), more, cancel);
        self.finish(server, args, res, more, cancel)
    }

    /// Complete the result: what went before an error, the window's new id, and the text for the check for web text.
    fn finish(&mut self, server: usize, args: &BTreeMap<String, Val>, res: Result<String, Fault>, more: bool, cancel: &AtomicBool) -> Result<String, String> {
        let id = args.get("window_id").and_then(whole);
        let out = res.map_err(|e| {
            let silent = matches!(e, Fault::Silent(_));
            let program = matches!(e, Fault::Program(_));
            let mut msg = e.text();
            let moved = id.filter(|_| program).and_then(|id| self.moved(server, id, cancel).ok().flatten());
            if let Some(w) = self.desk.batch.as_ref().map(|b| b.window) {
                let seen = if silent || moved.is_some() {
                    "not known. Read the window with get_app_state before you go on.".to_string()
                } else {
                    self.seen_after(server, w, None, SETTLE, false, true, cancel)
                };
                msg += &format!("\nWhat changed so far: {}", seen);
            }
            if let Some(m) = moved {
                msg += &format!("\n{}", m);
            }
            msg
        });
        if !more || out.is_err() {
            self.desk.batch = None;
        }
        if let Some(name) = id.and_then(|id| self.desk.windows.name(id)) {
            let rest = std::mem::take(&mut self.desk.raw);
            self.desk.raw = name + "\n";
            keep_raw(&mut self.desk.raw, &rest);
        }
        out
    }

    fn desktop_tool(&mut self, server: usize, tool: &str, args: &Args, more: bool, cancel: &AtomicBool) -> Result<String, Fault> {
        if matches!(tool, "list_windows" | "focused_window") {
            let res = self.request(server, tool, obj([]), cancel)?;
            let raw = raw_text(&res);
            keep_raw(&mut self.desk.raw, &raw);
            self.desk.windows.learn_all(&raw);
            let out = result_text(&res);
            return if failed(&res) { Err(Fault::Mine(out)) } else { Ok(out) };
        }
        let id = args.get("window_id").and_then(whole).ok_or("window_id is missing: take it from list_windows")?;
        if matches!(tool, "get_app_state" | READ_OCR) {
            self.desk.tried.insert(id);
        }
        match tool {
            "get_app_state" => {
                let find = args.word("find").unwrap_or_default();
                let offset = args.number("offset", 0)?.unwrap_or(0).min(u32::MAX as u64) as usize;
                let (only, full) = (args.yes("interactive_only")?, args.yes("full")?);
                // after a full list the news are those of all of it
                let short = self.desk.short && !full && !self.desk.shown.is_full(id, only);
                let view = View { find: &find, interactive_only: only, offset, short };
                let now = match self.read_window(server, id, cancel) {
                    Err(e) => return Err(self.hint_ocr(server, id, e, cancel)),
                    Ok(now) => now,
                };
                let mut out = listing(&now.items, &view);
                let whole = find.trim().is_empty() && offset == 0;
                if now.items.is_empty() {
                    out += if self.desk.reads_screen() { ocr::HINT } else { "" };
                } else if args.yes(BRIEF)? && (full || !self.desk.shown.knows(id, only)) {
                    // (it is not remembered: Qwen has not seen all of it)
                    let more = out.lines().count().saturating_sub(BRIEF_LINES);
                    if more > 0 {
                        out = format!("{}\n[... {} more lines: get_app_state shows them ...]", out.lines().take(BRIEF_LINES).collect::<Vec<_>>().join("\n"), more);
                    }
                } else if whole {
                    out = self.desk.shown.show(id, delta::Kind { only, short }, out, now.hash(), full);
                }
                self.desk.last = Some(now);
                Ok(out)
            }
            WAIT_FOR => {
                let want = args.word("text").filter(|t| !t.trim().is_empty()).ok_or("text is missing: what to wait for")?;
                let secs = args.number("timeout_secs", 1)?.unwrap_or(WAIT_SECS).min(WAIT_MAX);
                self.wait_for(server, id, &want, secs, cancel)
            }
            READ_OCR => self.read_screen(server, id, cancel),
            WAIT_CHANGE => self.wait_for_change(server, id, args, cancel),
            SEE => self.see_window(server, id, args, cancel),
            _ => {
                // a picture costs time, so only where text may not tell: for the last of a row, or in a window without text
                let blind = self.desk.last.as_ref().is_some_and(|l| l.window == id && l.items.is_empty());
                let before = if blind || !more { self.look(id, cancel) } else { None };
                let out = self.act(server, tool, id, args, more, cancel)?;
                if !blind && !out.contains(reading::NOTHING) && !out.contains(reading::NO_TEXT) {
                    self.desk.before = before;
                    return Ok(out);
                }
                Ok(self.with_visual(before, out, more, cancel))
            }
        }
    }
}

fn whole(v: &Val) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str()?.trim().parse().ok())
}

fn failed(res: &Val) -> bool {
    res.get("isError").and_then(Val::as_bool) == Some(true)
}

fn raw_text(res: &Val) -> String {
    let parts = res.get("content").and_then(Val::as_arr).unwrap_or(&[]);
    parts.iter().filter_map(|c| c.get_str("text")).collect::<Vec<_>>().join("\n")
}
