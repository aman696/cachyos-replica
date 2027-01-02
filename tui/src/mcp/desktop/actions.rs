//! The changing tools. Two rules: an element is never guessed, and nothing that may have happened is done a second time.

use super::super::screen::{beside, pick, Item, Kind};
use super::super::tools::{clip, result_text, text};
use super::super::Mcp;
use super::definitions::needs;
use super::reading::{Reading, LATE, SETTLE};
use super::{failed, raw_text, Args, Batch, Fault, CLICK_OCR};
use crate::json::{self, Val};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

const PAGES_MAX: u64 = 10;

pub(super) type Send = BTreeMap<String, Val>;

/// Why the program did not do an action.
pub(super) enum No {
    /// The reading is not its newest any more, or the element is gone. Nothing was done.
    Stale(String),
    /// It says that nothing was done.
    NotDone(String),
    /// Anything else: it may have been done.
    Other(Fault),
}

impl From<No> for Fault {
    fn from(n: No) -> Fault {
        match n {
            No::Stale(s) | No::NotDone(s) => Fault::Program(s),
            No::Other(f) => f,
        }
    }
}

impl From<Fault> for No {
    fn from(f: Fault) -> No {
        No::Other(f)
    }
}

const NOTHING_DONE: [&str; 9] = [
    "not sent", "Nothing was sent", "Did not send", "No text was changed", "returned false", "does not expose", "exposes no AT-SPI", "action was not found",
    "action revalidation exceeded",
];

/// Only clear words count as "not done".
fn why_not(said: &str) -> No {
    let has = |words: &[&str]| words.iter().any(|w| said.contains(w));
    let message = clip(said, 600);
    // "3 key presses were delivered, the rest were not sent": some of it was done
    if has(&["may have", "might have", "were delivered"]) {
        No::Other(Fault::Program(message))
    } else if has(&["is not the cached snapshot", "failed to open AT-SPI object", "No cached accessibility node"]) {
        No::Stale(message)
    } else if has(&NOTHING_DONE) {
        No::NotDone(message)
    } else {
        No::Other(Fault::Program(message))
    }
}

/// Did the text go in without a doubt? The program says in words if it could not see where it went.
fn confirmed(reply: &Val) -> bool {
    let said = reply.get_str("message").unwrap_or("");
    reply.get("verified").and_then(Val::as_bool) != Some(false) && !["re-observe", "WARNING", "not verified", "cannot be verified"].iter().any(|w| said.contains(w))
}

/// The element Qwen means.
pub(super) struct Target {
    pub(super) name: String,
    pub(super) nth: Option<u64>,
    /// One field of a form after the other: then the last reading will do for a web page, too.
    next_field: bool,
}

/// The element that was found, with the reading its number belongs to.
pub(super) struct Found {
    pub(super) title: String,
    pub(super) index: u64,
    snapshot: Val,
    pub(super) primary: Option<String>,
    editable: bool,
    pub(super) focused: bool,
    pub(super) web: bool,
}

impl Found {
    /// The arguments of a call on this element.
    pub(super) fn put_in(&self, at: At) -> Send {
        let mut send = at.args();
        self.put(&mut send);
        send
    }

    /// Does its own action not click? In a browser the one of a text field only gives it the focus, and a page that waits
    /// for a click hears of none.
    fn only_focus(&self) -> bool {
        self.web && self.primary.as_deref().is_some_and(|p| p.eq_ignore_ascii_case("activate"))
    }

    fn put(&self, send: &mut Send) {
        send.insert("element_index".into(), Val::Num(self.index as f64));
        send.insert("snapshot_id".into(), self.snapshot.clone());
    }
}

/// The server, and the window the action is for.
#[derive(Clone, Copy)]
pub(super) struct At {
    pub(super) server: usize,
    pub(super) id: u64,
}

impl At {
    pub(super) fn args(&self) -> Send {
        BTreeMap::from([("window_id".to_string(), Val::Num(self.id as f64))])
    }
}

impl Mcp {
    pub(super) fn act(&mut self, server: usize, tool: &str, id: u64, args: &Args, more: bool, cancel: &AtomicBool) -> Result<String, Fault> {
        let at = At { server, id };
        // all arguments first: a wrong one must not stop a half-done action
        let mut send = at.args();
        for k in ["value", "action", "text", "key"] {
            match args.word(k) {
                Some(v) => drop(send.insert(k.into(), Val::Str(v))),
                None if needs(tool, k) => return Err(Fault::Mine(format!("{} is missing; nothing was done", k))),
                None => {}
            }
        }
        // the program takes a number as "the n-th action", which can be "delete" without anybody having read that word
        if args.word("action").is_some_and(|a| a.trim().parse::<usize>().is_ok()) {
            return Err("action must be the name of an action, not a number; nothing was done".into());
        }
        let mut pages = 1;
        let mut direction = String::new();
        if tool == "scroll" {
            direction = args.word("direction").unwrap_or_default().trim().to_lowercase();
            if !matches!(direction.as_str(), "up" | "down" | "left" | "right") {
                return Err("direction must be up, down, left or right; nothing was done".into());
            }
            pages = args.number("pages", 1)?.unwrap_or(1).min(PAGES_MAX);
            send.insert("direction".into(), text(&direction));
            send.insert("pages".into(), Val::Num(pages as f64));
        }
        let then = args.word("press_after").map(|k| k.trim().to_string()).filter(|k| !k.is_empty());
        let nth = args.number("nth", 1)?;
        // steps for another window have nothing to do with this one
        self.desk.batch.take_if(|b| b.window != id);
        let batched = self.desk.batch.is_some();
        if !batched {
            self.desk.known = self.desk.windows.ids(id);
        }
        // not with a key after the text: in a browser that runs the field's own action, and it could be a button by now
        let fills = matches!(tool, "set_value" | "type_text") && then.is_none();
        let filled = self.desk.batch.as_mut().is_some_and(|b| std::mem::take(&mut b.filled));
        let target = match args.word("target") {
            Some(name) => Some(Target { name, nth, next_field: filled && fills }),
            None if needs(tool, "target") => return Err("target is missing: the name of the element as get_app_state shows it".into()),
            None if nth.is_some() => return Err("nth is only for a target; nothing was done".into()),
            None => None,
        };
        let tree = !more && then.is_none();
        let keyed = then.is_some();
        // Some: the text was pasted, and what to say about the clipboard
        let mut pasted = None;
        let mut boxed = None;
        let mut filled_here = None;
        let sent = match &target {
            Some(t) if tool == CLICK_OCR => {
                let (reply, title) = self.click_box(at, &t.name, t.nth, tree, cancel)?;
                boxed = Some(title);
                Ok((reply, None))
            }
            Some(t) => {
                let what = send.get("value").or(send.get("text")).and_then(Val::as_str).filter(|_| matches!(tool, "set_value" | "type_text")).map(str::to_string);
                match what.map_or(Ok(None), |v| self.fill(at, t, &v, cancel))? {
                    // a key after it is for the window: the element's own action would open the list again
                    Some(done) => {
                        filled_here = Some(done);
                        Ok((Val::Null, None))
                    }
                    None => self.on_element(at, tool, t, &send, tree, cancel).map(|(r, f)| (r, Some(f))),
                }
            }
            None => match self.paste(at, tool, &send, None, cancel)? {
                Some(p) => {
                    pasted = Some(p.lost);
                    Ok((p.reply, None))
                }
                None => self.send(at, tool, send.clone(), tree, cancel).map(|r| (r, None)),
            },
        };
        let (mut reply, found, mut done) = match sent {
            Ok((reply, found)) => {
                let on = found.as_ref().map(|f| f.title.clone()).or(boxed).map_or(String::new(), |t| format!(" on {}", t));
                (reply, found, format!("{}: done{}", tool, on))
            }
            Err(No::NotDone(why)) if tool == "scroll" => {
                let keys = self.scroll_by_keys(at, &direction, pages, !more, cancel);
                let (reply, how) = keys.map_err(|e| e.map(|e| format!("{} The keyboard did not work either: {}", clip(&why, 300), e)))?;
                (reply, None, format!("scroll: done with the keyboard ({}), because the mouse wheel does not work here. It scrolls the part of the window that has the focus", how))
            }
            // the field does not take text directly
            Err(No::NotDone(why)) if tool == "type_text" && target.is_some() => {
                let p = self.paste(at, tool, &send, target.as_ref(), cancel)?.ok_or(Fault::Program(why))?;
                pasted = Some(p.lost);
                let on = p.found.as_ref().map_or(String::new(), |f| format!(" on {}", f.title));
                (p.reply, p.found, format!("{}: done{}", tool, on))
            }
            Err(e) => return Err(e.into()),
        };
        done += pasted.unwrap_or_default();
        let ordinary = filled_here.is_none();
        if let Some(how) = filled_here {
            done = how;
        }
        self.did(at, target.is_none() || tool == CLICK_OCR);
        if let Some(b) = &mut self.desk.batch {
            // (the program itself confirms no paste)
            b.filled = fills && target.is_some() && pasted.is_none() && ordinary && confirmed(&reply);
        }
        if let Some(t) = args.word("value").or(args.word("text")) {
            self.desk.typed = Some((id, t));
        }
        if reply.get("verified").and_then(Val::as_bool) == Some(false) {
            // it is in the field or not: nothing may be sent off that nobody has seen
            let said = clip(reply.get_str("message").unwrap_or(""), 300);
            let not = then.as_ref().map_or(String::new(), |k| format!(" {} was not pressed.", k));
            let note = format!("{}. But reading it back did not confirm the new text, so check it before you go on.{} ({})", done, not, said);
            if then.is_some() || reply.get("ok").and_then(Val::as_bool) == Some(false) {
                return Err(Fault::Mine(note));
            }
            done = note;
        } else if let Some(key) = then {
            // into an element the key can go as its own action, and then a tree comes too early; the new text would hide that
            let tree = !more && found.as_ref().is_none_or(|f| f.web && f.primary.is_some());
            reply = self.press_after(at, &key, found.as_ref(), tree, cancel).map_err(|e| {
                Fault::from(e).map(|e| format!("the text went in, but pressing {} after it failed. Do not send the text again. {}", clip(&key, 40), e))
            })?;
            self.did(at, true);
            done += &format!(", then pressed {}.", clip(&key, 40));
        } else {
            done.push('.');
        }
        if more {
            return Ok(done);
        }
        let now = self.tree_in(id, &reply);
        // with several actions the first one's effect would hide that the last one's is not there yet
        let wait = if batched || keyed { LATE } else { SETTLE };
        let seen = self.seen_after(server, id, now, wait, tool != "activate_window", batched || keyed, cancel);
        Ok(format!("{}\n{}", done, seen))
    }

    /// Note that something was done, and what was in the window before. `elsewhere`: other parts of the window than one
    /// element may have changed.
    pub(super) fn did(&mut self, at: At, elsewhere: bool) {
        let last = self.desk.last.as_mut().filter(|l| l.window == at.id);
        if self.desk.batch.is_none() {
            self.desk.batch = Some(Batch { window: at.id, before: last.as_ref().map(|l| l.items.clone()), filled: false });
        }
        if let Some(l) = last {
            l.touched = true;
            l.stale |= elsewhere;
        }
    }

    /// One call of an acting tool. Ok: it was done.
    pub(super) fn send(&mut self, at: At, remote: &str, mut send: Send, tree: bool, cancel: &AtomicBool) -> Result<Val, No> {
        if cancel.load(Ordering::SeqCst) {
            return Err(No::Other(Fault::Silent("stopped by user; this action was not done".into())));
        }
        // after an element's own action the tree would come too early and still show the old text
        if tree && remote != "perform_action" {
            send.insert("include_tree".into(), Val::Bool(true));
            send.insert("tree_detail".into(), text("compact"));
        }
        let mut again = false;
        loop {
            let res = match self.request(at.server, remote, Val::Obj(send.clone()), cancel) {
                Ok(res) => res,
                Err(e) => {
                    if let Some(l) = &mut self.desk.last {
                        l.stale = true;
                    }
                    return Err(No::Other(e));
                }
            };
            let said = json::parse(&raw_text(&res)).unwrap_or(Val::Null);
            let is = |v: Option<&Val>, b: bool| v.and_then(Val::as_bool) == Some(b);
            if !failed(&res) && !is(said.get("ok"), false) {
                return Ok(said);
            }
            if is(said.get("verified"), false) {
                return Ok(said); // the text was sent; the caller says that it could not be confirmed
            }
            // once per session the program sends nothing and wants to hear again that the focus may move
            let notice = said.get("background").is_some_and(|b| is(b.get("retry_to_continue"), true) && is(b.get("delivered"), false));
            if notice && !again {
                again = true;
                continue;
            }
            let no = why_not(&said.get_str("message").map(str::to_string).unwrap_or_else(|| result_text(&res)));
            if let (No::Other(_), Some(l)) = (&no, &mut self.desk.last) {
                l.stale = true;
            }
            return Err(no);
        }
    }

    /// Find the element and act on it. A reading that is a few seconds old is good enough to try, and is replaced once if
    /// the name is not in it or the program refuses it.
    fn on_element(&mut self, at: At, tool: &str, target: &Target, send: &Send, tree: bool, cancel: &AtomicBool) -> Result<(Val, Found), No> {
        // a web page can turn the element that was read into another one, and the program does not notice; only from one
        // field to the next is that no danger: all of it is text for the same page, and nothing is clicked
        let mut fresh = !self.has_fresh(at.id) || (!target.next_field && self.desk.last.as_ref().is_some_and(|l| l.web));
        if fresh {
            self.read_anew(at.server, at.id, cancel)?;
        }
        let mut mouse = tool == "scroll";
        loop {
            let found = match self.find(tool, target) {
                Err(_) if !fresh => {
                    self.read_anew(at.server, at.id, cancel)?;
                    fresh = true;
                    continue;
                }
                found => found.map_err(Fault::Mine)?,
            };
            if let Some(date) = self.date_around(&found).filter(|_| tool == "click") {
                return Err(No::Other(Fault::Mine(format!("{} is a part of {}. A click opens the browser's calendar, which takes the first key that is typed, so nothing was clicked. Call set_value on {} with {}, or on this part with its number", found.title, date.0, date.0, date.1))));
            }
            let own = tool == "click" && !mouse && found.primary.is_some();
            let remote = if own { "perform_action" } else { tool };
            // the mouse goes to the place the element had when it was read
            if matches!(remote, "click" | "scroll") && !fresh {
                self.read_anew(at.server, at.id, cancel)?;
                fresh = true;
                continue;
            }
            if remote == "click" && self.desk.screen.as_ref().is_some_and(|s| s.pointer) {
                self.click_place(at, found.index, &found.title, cancel)?;
                return Ok((Val::Null, found));
            }
            if own && found.only_focus() && self.desk.screen.as_ref().is_some_and(|s| s.pointer) {
                return self.click_field(at, target, found, cancel).map(|f| (Val::Null, f));
            }
            let mut args = send.clone();
            found.put(&mut args);
            if remote == "perform_action" && !args.contains_key("action") {
                // without a name the program takes the first one, which can be "delete the selection"
                let none = || Fault::Mine(format!("{} has no action that stands for a click, so nothing was done. {}", found.title, self.offers(&found)));
                let name = found.primary.as_ref().ok_or_else(none)?;
                args.insert("action".into(), text(name));
            }
            if remote == "type_text" {
                args.insert("delivery".into(), text("background"));
            }
            let again = match self.send(at, remote, args, tree, cancel) {
                Ok(reply) => return Ok((reply, found)),
                Err(No::Stale(_)) if !fresh => true,
                Err(No::NotDone(_)) if own => {
                    mouse = true;
                    !fresh
                }
                Err(No::NotDone(e)) if tool == "click" && found.editable => {
                    return Err(No::NotDone(format!("{} To write into this field, call type_text or set_value with it as target; it need not be clicked.", e)));
                }
                Err(No::NotDone(e)) if tool == "set_value" && !found.editable => return Err(No::NotDone(e + &self.beside(&found, true))),
                Err(No::NotDone(e)) if tool == "click" => return Err(No::NotDone(e + &self.beside(&found, false))),
                Err(No::NotDone(e)) if tool == "perform_action" => return Err(No::NotDone(format!("{} {}", e, self.offers(&found)))),
                Err(e) => return Err(e),
            };
            if again {
                self.read_anew(at.server, at.id, cancel)?;
                fresh = true;
            }
        }
    }

    /// For an error: which elements next to this one can be used that way.
    fn beside(&self, found: &Found, edit: bool) -> String {
        self.desk.last.as_ref().map_or(String::new(), |l| beside(&l.items, found.index, edit))
    }

    /// For an error: the actions that this element does have.
    fn offers(&self, found: &Found) -> String {
        let item = self.desk.last.as_ref().and_then(|l| l.items.iter().find(|i| i.index == found.index));
        match item.map_or(&[][..], |i| &i.offers) {
            [] => format!("It has no actions at all.{}", self.beside(found, false)),
            some => format!("Its actions are: {}", clip(&some.join(", "), 200)),
        }
    }

    /// The date or time field of a web page that this is a part of, and how its value is written.
    fn date_around(&self, found: &Found) -> Option<(String, &'static str)> {
        let last = self.desk.last.as_ref().filter(|_| found.web)?;
        let part = last.items.iter().find(|i| i.index == found.index && (i.editable || i.kind == Kind::Number))?;
        let field = last.items.iter().find(|i| Some(i.index) == part.parent)?;
        match field.kind {
            Kind::Date => Some((field.title(), "YYYY-MM-DD")),
            Kind::Time { .. } => Some((field.title(), "HH:MM")),
            _ => None,
        }
    }

    /// Click a field of a web page with the mouse. Where that cannot be done it gets the focus, which also brings it into
    /// the visible part of the page, and the mouse has a second try there.
    fn click_field(&mut self, at: At, target: &Target, mut found: Found, cancel: &AtomicBool) -> Result<Found, No> {
        let mut focused = false;
        loop {
            let why = match self.click_place(at, found.index, &found.title, cancel) {
                Ok(()) => return Ok(found),
                Err(No::NotDone(why)) => why,
                Err(e) => return Err(e),
            };
            if !focused {
                let action = found.primary.clone().unwrap_or_default();
                self.focus(at, &found, &action, cancel)?;
                focused = true;
                if let Some(l) = &mut self.desk.last {
                    l.touched = true; // the page moves
                }
                self.read_anew(at.server, at.id, cancel)?;
                // the page may have put something else there
                if let Some(now) = self.find("click", target).ok().filter(|f| f.title == found.title && f.only_focus()) {
                    found = now;
                    continue;
                }
            }
            found.title = format!("{}. It only got the focus: {}", found.title, why);
            return Ok(found);
        }
    }

    pub(super) fn find(&self, tool: &str, target: &Target) -> Result<Found, String> {
        let last = self.desk.last.as_ref().ok_or("the window was not read; nothing was done")?;
        let item = pick(&last.items, &target.name, target.nth, matches!(tool, "set_value" | "type_text"))?;
        if tool == "type_text" && !item.editable {
            return Err(format!("{} is not a field for text, so nothing was done.{}", item.title(), beside(&last.items, item.index, true)));
        }
        Ok(self.found(last, item))
    }

    pub(super) fn found(&self, last: &Reading, item: &Item) -> Found {
        Found { title: item.title(), index: item.index, snapshot: last.snapshot.clone(), primary: item.primary.clone(), editable: item.editable, focused: item.focused, web: last.web }
    }

    /// Give a field of a web page the focus, with its own action.
    pub(super) fn focus(&mut self, at: At, field: &Found, action: &str, cancel: &AtomicBool) -> Result<(), No> {
        let mut send = at.args();
        field.put(&mut send);
        send.insert("action".into(), text(action));
        self.send(at, "perform_action", send, false, cancel).map(drop)
    }

    /// Press a key where the text went in.
    fn press_after(&mut self, at: At, key: &str, field: Option<&Found>, tree: bool, cancel: &AtomicBool) -> Result<Val, No> {
        let mut send = at.args();
        send.insert("key".into(), text(key));
        match field {
            // in a browser the field's own action only gives it the focus, and that is what the key needs
            Some(f @ Found { web: true, primary: Some(p), .. }) => self.focus(at, f, p, cancel)?,
            // elsewhere the program runs what the key means there, or gives the field the focus first
            Some(f) => {
                let mut direct = send.clone();
                f.put(&mut direct);
                direct.insert("delivery".into(), text("background"));
                match self.send(at, "press_key", direct, tree, cancel) {
                    // some fields take no key this way (GTK 4); with the focus, a key for the window reaches them just as well
                    Err(No::NotDone(_)) if f.focused => {}
                    sent => return sent,
                }
            }
            None => {}
        }
        self.send(at, "press_key", send, tree, cancel)
    }

    /// Scroll without a mouse. Returns the last answer, and what was pressed.
    fn scroll_by_keys(&mut self, at: At, direction: &str, pages: u64, tree: bool, cancel: &AtomicBool) -> Result<(Val, String), Fault> {
        let (key, times) = match direction {
            "up" => ("Page_Up", pages),
            "down" => ("Page_Down", pages),
            // an arrow key could move a slider or pick another option
            _ => return Err("there is no key that only scrolls to the side.".into()),
        };
        // the key goes to what has the focus: a drop-down list would take another entry, a slider would move
        // (a window that shows no text can still be scrolled)
        let read = self.read_anew(at.server, at.id, cancel).is_ok();
        if let Some(i) = self.desk.last.as_ref().filter(|_| read).and_then(|l| l.items.iter().find(|i| i.focused && i.turns_with_keys())) {
            return Err(Fault::Mine(format!("{} has the focus, and {} would change it instead of scrolling. Nothing was pressed. Click on a text or an entry in the part that should scroll, then scroll again.", i.title(), key)));
        }
        let mut reply = Val::Null;
        for n in 0..times {
            let mut send = at.args();
            send.insert("key".into(), text(key));
            let sent = self.send(at, "press_key", send, tree && n + 1 == times, cancel);
            reply = sent.map_err(|e| Fault::from(e).map(|e| format!("{} was pressed {} of {} times. {}", key, n, times, e)))?;
            self.did(at, true);
        }
        Ok((reply, format!("{} {} times", key, times)))
    }
}
