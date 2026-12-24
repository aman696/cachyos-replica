//! Long text by the clipboard. Typed key by key, a line break sends a chat message off half-way and a long text takes
//! seconds; pasted, it goes in at once. Only where it is sure what ctrl+v does: into the one field that has the focus, never
//! in a terminal or a password field. Whenever that is not sure, the text is typed as if this module were not there, but
//! only if ctrl+v was certainly not sent: no text goes in twice.

use super::super::screen::{matching, Item};
use super::super::tools::{clip, obj, text};
use super::super::Mcp;
use super::actions::{At, Found, No, Send, Target};
use super::reading::{keep_raw, pause, SETTLE};
use super::Fault;
use crate::json::Val;
use crate::turn::is_terminal;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Characters that are typed at most.
const TYPED_MAX: usize = 80;
/// A piece of the text with fewer characters can stand anywhere in a window by chance.
const PIECE_MIN: usize = 10;
/// So long the text may take to show in the window.
const SHOW_MAX: Duration = Duration::from_secs(2);

/// If it does not show, the text stays on the clipboard so long after the key: a slow program would paste what the user had.
const UNSEEN: Duration = Duration::from_secs(5);

pub(super) struct Pasted {
    /// As if from the program: `verified` is false if the text was not seen in the window.
    pub(super) reply: Val,
    /// The target in the newest reading.
    pub(super) found: Option<Found>,
    /// What to say if the user's clipboard could not be put back.
    pub(super) lost: &'static str,
}

impl Mcp {
    /// Paste the text of a `type_text` into `target`, or where the focus is. None: nothing was done, so type it.
    pub(super) fn paste(&mut self, at: At, tool: &str, send: &Send, target: Option<&Target>, cancel: &AtomicBool) -> Result<Option<Pasted>, No> {
        let Some(words) = send.get("text").and_then(Val::as_str).filter(|t| tool == "type_text" && is_long(t)) else { return Ok(None) };
        // a program that asks for the clipboard very late gets what was there before: that must not be a password
        if !self.desk.clipboard.can_lend() || self.desk.clipboard.holds_secret() || !self.takes_paste(at, target, cancel)? {
            return Ok(None);
        }
        let piece = piece_of(words);
        let before = self.desk.last.as_ref().map(|l| lines_with(&l.items, &piece)).unwrap_or_default();
        let Some(mut lent) = self.desk.clipboard.lend(words) else { return Ok(None) };
        if cancel.load(Ordering::SeqCst) {
            return Ok(None); // typing says that the user stopped
        }
        let mut key = at.args();
        key.insert("key".into(), text("ctrl+v"));
        lent.used();
        match self.send(at, "press_key", key, false, cancel) {
            Ok(_) => {}
            Err(No::NotDone(_) | No::Stale(_)) => {
                lent.over();
                return Ok(None);
            }
            Err(No::Other(e)) => {
                return Err(No::Other(e.map(|e| format!("the text was to be pasted with ctrl+v, and it may be in the window. Look before you send it again. {}", e))));
            }
        }
        // before the next reading: what was there until now is what the change is told against
        self.did(at, true);
        let shown = self.shows(at, &piece, &before, cancel);
        if shown {
            lent.over();
        } else {
            lent.unseen(if cancel.load(Ordering::SeqCst) { SHOW_MAX } else { UNSEEN });
        }
        let lost = if lent.give_back() { "" } else { " (what the user had on the clipboard could not be put back: tell them)" };
        // a target that is gone from the window gets no key either
        let found = target.and_then(|t| self.find(tool, t).ok());
        let reply = if shown && (target.is_none() || found.is_some()) {
            obj([("ok", Val::Bool(true))])
        } else {
            obj([("ok", Val::Bool(true)), ("verified", Val::Bool(false)), ("message", text("it was pasted with ctrl+v, and the window does not show it in this field"))])
        };
        Ok(Some(Pasted { reply, found, lost }))
    }

    /// Does ctrl+v put text into the field that is meant? A field of a web page gets the focus first if it does not have it.
    fn takes_paste(&mut self, at: At, target: Option<&Target>, cancel: &AtomicBool) -> Result<bool, No> {
        if self.desk.windows.owner(at.id).is_some_and(|o| is_terminal(o.0)) {
            return Ok(false);
        }
        // a web page can move the focus by itself
        if (!self.has_fresh(at.id) || self.desk.last.as_ref().is_some_and(|l| l.web)) && !worked(self.read_anew(at.server, at.id, cancel).map_err(No::Other))? {
            return Ok(false);
        }
        // a window can have been unknown until it was read
        if self.desk.windows.owner(at.id).is_none_or(|o| o.0.trim().is_empty() || is_terminal(o.0)) {
            return Ok(false);
        }
        if let Some(t) = target {
            let Ok(f) = self.find("type_text", t) else { return Ok(false) };
            if !f.focused {
                let Some(action) = f.primary.as_ref().filter(|_| f.web) else { return Ok(false) };
                if !worked(self.focus(at, &f, action, cancel))? {
                    return Ok(false);
                }
                if let Some(l) = &mut self.desk.last {
                    l.stale = true;
                }
                if !worked(self.read_anew(at.server, at.id, cancel).map_err(No::Other))? {
                    return Ok(false);
                }
            }
        }
        let meant = target.map(|t| self.find("type_text", t).map(|f| f.index));
        let focused: Vec<&Item> = self.desk.last.iter().flat_map(|l| &l.items).filter(|i| i.focused).collect();
        let mut fields = focused.iter().filter(|i| i.editable);
        let (Some(field), None) = (fields.next(), fields.next()) else { return Ok(false) };
        Ok(focused.iter().all(|i| is_harmless(i)) && meant.is_none_or(|m| m == Ok(field.index)))
    }

    /// Wait until the window shows the text: then the program has taken it from the clipboard.
    fn shows(&mut self, at: At, piece: &str, before: &[String], cancel: &AtomicBool) -> bool {
        let end = Instant::now() + SHOW_MAX;
        let start = self.desk.raw.len();
        while pause(SETTLE, cancel) {
            // the same text many times would only fill up what is kept of the screen
            let earlier = self.desk.raw.split_off(start);
            match self.read_window(at.server, at.id, cancel) {
                Ok(now) => {
                    let lines = lines_with(&now.items, piece);
                    self.desk.last = Some(now);
                    if !lines.is_empty() && lines != before {
                        return true;
                    }
                }
                Err(e) => {
                    keep_raw(&mut self.desk.raw, &earlier);
                    if matches!(e, Fault::Silent(_)) {
                        return false;
                    }
                }
            }
            if Instant::now() >= end {
                return false;
            }
        }
        false
    }
}

/// Err only if the user stopped or the program does not answer: then nothing more is tried.
fn worked<T>(res: Result<T, No>) -> Result<bool, No> {
    match res {
        Ok(_) => Ok(true),
        Err(No::Other(e @ Fault::Silent(_))) => Err(No::Other(e)),
        Err(_) => Ok(false),
    }
}

fn is_long(text: &str) -> bool {
    !text.trim().is_empty() && (text.contains(['\n', '\r']) || text.chars().count() > TYPED_MAX)
}

/// The start of the longest line near the beginning, as a line of the window shows it.
fn piece_of(text: &str) -> String {
    let start: String = text.chars().take(1000).collect();
    let line = start.lines().max_by_key(|l| l.trim().chars().count()).unwrap_or("");
    clip(line, 1000).chars().take(30).collect()
}

/// The lines that show this piece of the text; a short one counts only in a field.
fn lines_with(items: &[Item], piece: &str) -> Vec<String> {
    let short = piece.trim().chars().count() < PIECE_MIN;
    matching(items.iter().filter(|i| !short || i.editable), piece)
}

/// Neither a password field nor the terminal inside an editor.
fn is_harmless(item: &Item) -> bool {
    let what = item.meaning().to_lowercase();
    !["passw", "passphrase", "terminal", "console"].iter().any(|w| what.contains(w)) && matching([item], "content hidden").is_empty()
}
