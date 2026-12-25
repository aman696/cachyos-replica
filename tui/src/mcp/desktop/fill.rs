//! `set_value` for fields that take no text: a drop-down list, a slider, a field for a number, a date or a time.
//!
//! In Firefox the program says "value set" for a slider or a number while the page still has the old one, so what is
//! reported here was read back. What it cannot do directly goes with the focus on the element and keys, as a person
//! without a mouse would do it.
//!
//! A slider that a web page made itself says neither that it is one nor its value (`Kind::Handle`). Its handle takes the
//! arrow keys, and the value is the number on the page that changes with them.

use super::super::screen::{pick, Item, Kind};
use super::super::tools::text;
use super::actions::{At, Found, No, Send, Target};
use super::reading::pause;
use super::*;
use std::time::Duration;

/// Readings until the entries of an opened list are there, and the time before each.
const OPEN_TRIES: usize = 4;
const OPEN_WAIT: Duration = Duration::from_millis(80);
/// A browser hears of its new focus a little later (measured with Zen: 0.05 s is too short).
const FOCUS_WAIT: Duration = Duration::from_millis(150);
/// Rounds of keys for a slider, and keys in one round.
const ROUNDS: usize = 6;
const KEYS: f64 = 12.0;
/// The same for a handle; its page only shows the value.
const HANDLE_ROUNDS: usize = 8;
/// Entries of a list named in an error.
const NAMED: usize = 40;

fn mine<T>(why: String) -> Result<T, No> {
    Err(No::Other(Fault::Mine(why)))
}

impl Mcp {
    /// What was done, for Qwen. None: an ordinary field, or nothing that is known.
    pub(super) fn fill(&mut self, at: At, target: &Target, value: &str, cancel: &AtomicBool) -> Result<Option<String>, No> {
        // also when it is not there: a click can have made it appear
        if !self.has_fresh(at.id) || self.aim(target).is_err() {
            self.read_anew(at.server, at.id, cancel)?;
        }
        if !matches!(self.aim(target), Ok((_, i)) if i.kind != Kind::Other) {
            return Ok(None);
        }
        // it is one of them: now as it is this moment
        self.read_anew(at.server, at.id, cancel)?;
        let (found, item) = self.aim(target).map_err(|e| No::Other(Fault::Mine(e)))?;
        let value = value.trim();
        let done = match item.kind {
            Kind::Choice => self.choose(at, target, found, value, cancel)?,
            Kind::Number => self.slide(at, target, found.put_in(at), item, value, cancel)?,
            Kind::Handle => self.drag(at, target, &found, value, cancel)?,
            Kind::Date => match date(value) {
                Some(parts) => self.fill_parts(at, target, &found.title, &parts, cancel)?,
                None => return mine(format!("{} needs a date as YYYY-MM-DD; nothing was done", found.title)),
            },
            Kind::Time { half } => match time(value, half) {
                Some(parts) => self.fill_parts(at, target, &found.title, &parts, cancel)?,
                None => return mine(format!("{} needs a time as HH:MM, 00:00 to 23:59; nothing was done", found.title)),
            },
            Kind::Other => return Ok(None),
        };
        Ok(Some(done))
    }

    fn aim(&self, target: &Target) -> Result<(Found, Item), String> {
        let last = self.desk.last.as_ref().ok_or("the window was not read; nothing was done")?;
        let item = pick(&last.items, &target.name, target.nth, true)?.clone();
        Ok((self.found(last, &item), item))
    }

    fn key_on(&mut self, at: At, element: &Send, key: &str, cancel: &AtomicBool) -> Result<(), No> {
        let mut send = element.clone();
        send.insert("key".into(), text(key));
        self.send(at, "press_key", send, false, cancel).map(drop)
    }

    /// Close a list that is open.
    fn escape(&mut self, at: At, cancel: &AtomicBool) -> bool {
        let sent = self.key_on(at, &at.args(), "Escape", cancel).is_ok();
        self.did(at, true);
        sent
    }

    /// Digits one by one: Firefox loses the first one of a text that is typed into a part of a date.
    fn digits_on(&mut self, at: At, element: &Send, digits: &str, cancel: &AtomicBool) -> Result<(), No> {
        let rest = at.args();
        for (n, d) in digits.chars().enumerate() {
            self.key_on(at, if n == 0 { element } else { &rest }, &d.to_string(), cancel)?;
            self.did(at, true);
        }
        Ok(())
    }

    fn type_on(&mut self, at: At, what: &str, cancel: &AtomicBool) -> Result<Val, No> {
        let mut send = at.args();
        send.insert("text".into(), text(what));
        self.send(at, "type_text", send, false, cancel)
    }

    /// Open the list, look for the entry, take it.
    fn choose(&mut self, at: At, target: &Target, mut list: Found, value: &str, cancel: &AtomicBool) -> Result<String, No> {
        if value.is_empty() {
            return mine("value is empty: give the entry of the list; nothing was done".into());
        }
        let entries = |m: &Mcp| -> Vec<Item> { m.desk.last.iter().flat_map(|l| &l.items).filter(|i| i.is_entry()).cloned().collect() };
        let before: Vec<String> = entries(self).iter().map(Item::title).collect();
        let Some(open) = list.primary.clone() else { return mine(format!("{} has no action that opens it, so nothing was done", list.title)) };
        let mut now = Vec::new();
        // a browser opens no list before it got a first key: then Escape, and once more
        for attempt in 0..2 {
            if attempt > 0 {
                self.escape(at, cancel);
                self.read_anew(at.server, at.id, cancel)?;
                list = self.aim(target).map_err(|e| No::Other(Fault::Mine(e)))?.0;
            }
            // in a window without the focus it does not open either
            self.send(at, "activate_window", at.args(), false, cancel)?;
            if !pause(FOCUS_WAIT, cancel) {
                return Err(No::Other(Fault::Silent("stopped by user; nothing was chosen".into())));
            }
            self.focus(at, &list, &open, cancel)?;
            self.did(at, true);
            for _ in 0..OPEN_TRIES {
                if !pause(OPEN_WAIT, cancel) {
                    return Err(No::Other(Fault::Silent("stopped by user; the list may be open".into())));
                }
                self.read_anew(at.server, at.id, cancel)?;
                now = entries(self);
                now.retain(|i| !before.contains(&i.title()));
                if !now.is_empty() {
                    break;
                }
            }
            if !now.is_empty() {
                break;
            }
        }
        let low = value.to_lowercase();
        let same: Vec<&Item> = now.iter().filter(|i| i.is_called(&low)).collect();
        let like: Vec<&Item> = if same.is_empty() { now.iter().filter(|i| i.starts_like(&low)).collect() } else { same };
        if let Some(entry) = like.first().filter(|e| like.len() == 1 && self.desk.refused.is_some_and(|risky| risky(&e.meaning()))) {
            let closed = if self.escape(at, cancel) { "closed again" } else { "perhaps still open" };
            return mine(format!("\"{}\" fits {}, which may pay, delete, send or install something, so it was not chosen (the list is {}). If the user wants that, call set_value again with the full name of the entry: the user is then asked", clip(value, 80), entry.title(), closed));
        }
        if let [entry] = like[..] {
            let last = self.desk.last.as_ref().ok_or(No::Other(Fault::Mine("the window was not read".into())))?;
            let found = self.found(last, entry);
            let act = found.primary.clone().unwrap_or("click".into());
            self.focus(at, &found, &act, cancel)?;
            self.did(at, true);
            return Ok(format!("set_value: chose {} in {}", found.title, list.title));
        }
        // leave no open list behind
        let closed = if self.escape(at, cancel) { "closed again" } else { "perhaps still open" };
        if now.is_empty() {
            return mine(format!("{} was opened, but its entries cannot be read, so nothing was chosen (it is {}). Try press_key with the first letters of the entry after a click on it, and check with {}", list.title, closed, READ_OCR));
        }
        let names: Vec<String> = now.iter().take(NAMED).map(Item::title).collect();
        let more = if now.len() > NAMED { format!(" and {} more", now.len() - NAMED) } else { String::new() };
        let why = if like.is_empty() { "has no entry" } else { "has several entries like" };
        mine(format!("{} {} \"{}\", so nothing was chosen (the list is {}). There is: {}{}", list.title, why, clip(value, 80), closed, names.join(", "), more))
    }

    /// Set a number, look whether it is there, and else go to it with keys.
    fn slide(&mut self, at: At, target: &Target, element: Send, item: Item, value: &str, cancel: &AtomicBool) -> Result<String, No> {
        let title = item.title();
        let Some(want) = value.trim_end_matches('%').trim().parse::<f64>().ok().filter(|v| v.is_finite()) else {
            return mine(format!("{} takes a number; nothing was done", title));
        };
        if let Some((low, high)) = item.range.map(|r| (r.min, r.max)).filter(|(l, h)| l < h && !(*l..=*h).contains(&want)) {
            return mine(format!("{} goes from {} to {}, so nothing was done", title, low, high));
        }
        let mut send = element;
        send.insert("value".into(), text(&want.to_string()));
        match self.send(at, "set_value", send, false, cancel) {
            Ok(_) | Err(No::NotDone(_)) => {}
            Err(e) => return Err(e),
        }
        self.did(at, true);
        // what a page key moves; it is learned from the first one
        let mut page: Option<f64> = None;
        let mut said = String::new();
        for round in 0..=ROUNDS {
            self.read_anew(at.server, at.id, cancel)?;
            let (found, item) = self.aim(target).map_err(|e| No::Other(Fault::Mine(format!("the value was sent, but then: {}", e))))?;
            let Some(now) = item.number().or(item.is_typed().then_some(f64::INFINITY)) else { return mine(format!("a value was sent to {}, but it cannot be read back. Check it before you go on", title)) };
            let step = item.range.map(|r| r.step).filter(|s| *s > 0.0);
            // not told: a guess, so what was there before the first key is not taken for the nearest
            let inc = step.or(item.range.map(|r| (r.max - r.min) / 100.0).filter(|s| *s > 0.0)).unwrap_or(1.0);
            let left = (want - now) / inc;
            said = if now.is_finite() { format!("it is at {} now", now) } else { format!("it shows \"{}\"", clip(item.written(), 40)) };
            if now.is_finite() && left.abs() < if step.is_some() || round > 0 { 0.5 } else { 1e-9 } {
                let near = if (want - now).abs() > 1e-9 { ", the nearest it takes" } else { "" };
                return Ok(format!("set_value: {} is at {}{}, read back", title, now, near));
            }
            if round == ROUNDS {
                break;
            }
            let element = found.put_in(at);
            if item.is_typed() {
                // a field for a number, or one part of a date: replace the text
                if round > 0 {
                    break;
                }
                if item.editable {
                    self.key_on(at, &element, "ctrl+a", cancel)?;
                    self.type_on(at, &want.to_string(), cancel)?;
                } else {
                    let digits = format!("{:01$}", want, item.written().chars().count().min(4));
                    self.digits_on(at, &element, &digits, cancel)?;
                }
                self.did(at, true);
                continue;
            }
            let (key, times) = match page {
                Some(p) if p.abs() >= 1.0 && left.abs() >= p.abs() => (if (left > 0.0) == (p > 0.0) { "Page_Up" } else { "Page_Down" }, (left / p).abs().floor()),
                None if left.abs() > KEYS => ("Page_Up", 1.0),
                _ => (if left > 0.0 { "Right" } else { "Left" }, left.abs().round().max(1.0)),
            };
            // at the upper end a page key shows nothing
            let (key, learn) = if page.is_none() && key == "Page_Up" { if left > 0.0 { (key, 1.0) } else { ("Page_Down", -1.0) } } else { (key, 0.0) };
            for n in 0..times.min(KEYS) as usize {
                if n == 0 {
                    self.key_on(at, &element, key, cancel)?;
                } else {
                    self.key_on(at, &at.args(), key, cancel)?;
                }
                self.did(at, true);
            }
            self.read_anew(at.server, at.id, cancel)?;
            let after = self.aim(target).ok().and_then(|(_, i)| i.number()).unwrap_or(now);
            if after == now {
                break; // it does not move, or not this way
            }
            if learn != 0.0 {
                page = Some((after - now) / inc * learn);
            }
        }
        mine(format!("{} did not take {}: {}. Check it before you go on", title, want, said))
    }

    /// The numbers in the page of a handle, each line for itself. Err: it is gone, or does not have the focus.
    fn page_numbers(&mut self, at: At, target: &Target, cancel: &AtomicBool) -> Result<(Send, Vec<f64>), No> {
        self.read_anew(at.server, at.id, cancel)?;
        let (found, item) = self.aim(target).map_err(|e| No::Other(Fault::Mine(e)))?;
        if !item.focused {
            return mine(format!("{} did not get the focus, so no more keys were pressed. Look at the window", found.title));
        }
        let all = self.desk.last.iter().flat_map(|l| &l.items).filter(|i| i.is_beside(&item)).flat_map(|i| numbers(&i.line())).collect();
        Ok((found.put_in(at), all))
    }

    /// Move a handle with the arrow keys until the page shows the number.
    fn drag(&mut self, at: At, target: &Target, found: &Found, value: &str, cancel: &AtomicBool) -> Result<String, No> {
        let title = &found.title;
        let Some(want) = value.trim_end_matches('%').trim().parse::<f64>().ok().filter(|v| v.is_finite()) else {
            return mine(format!("{} takes a number; nothing was done", title));
        };
        // Shift goes nowhere and brings the focus
        self.key_on(at, &found.put_in(at), "Shift_L", cancel)?;
        self.did(at, true);
        let (mut element, mut before) = self.page_numbers(at, target, cancel)?;
        // which of the numbers it is, and what one key adds
        let mut known: Option<(usize, f64)> = None;
        for key in ["Right", "Left"] {
            self.key_on(at, &element, key, cancel)?;
            self.did(at, true);
            let (now_at, now) = self.page_numbers(at, target, cancel)?;
            let other = moved(&before, &now);
            (element, before) = (now_at, now);
            match other {
                Moved::One(k, by) => {
                    known = Some((k, if key == "Right" { by } else { -by }));
                    break;
                }
                Moved::Many => return mine(format!("{} was moved with the key {}, but several numbers of the page changed, so its value is not known. It has the focus: go on with press_key Right or Left and look at the page", title, key)),
                Moved::None => {}
            }
        }
        let Some((k, step)) = known else {
            return mine(format!("{} has the focus, but no number of the page changed with the keys Right and Left. If it is a slider, try press_key Right, Left, Home or End and look at the page; if not, use another element", title));
        };
        for _ in 0..HANDLE_ROUNDS {
            let now = before[k];
            let left = (want - now) / step;
            if left.abs() <= 0.5 {
                let near = if (want - now).abs() > 1e-9 { ", the nearest it takes" } else { "" };
                return Ok(format!("set_value: {} was moved with the arrow keys, and the page shows {}{} now, read back", title, now, near));
            }
            let key = if left > 0.0 { "Right" } else { "Left" };
            for _ in 0..left.abs().round().min(3.0 * KEYS) as usize {
                self.key_on(at, &at.args(), key, cancel)?;
                self.did(at, true);
            }
            let (_, after) = self.page_numbers(at, target, cancel)?;
            if after.len() != before.len() || after[k] == now {
                before = after;
                break;
            }
            before = after;
        }
        let shows = before.get(k).map_or(String::new(), |n| format!(": the page shows {} now", n));
        mine(format!("{} did not get to {}{}. Check it before you go on", title, want, shows))
    }

    /// The parts of a date or time field, as they are now.
    fn parts(&self, target: &Target) -> Result<Vec<(Found, Item)>, No> {
        let (field, _) = self.aim(target).map_err(|e| No::Other(Fault::Mine(e)))?;
        let last = self.desk.last.as_ref();
        Ok(last.iter().flat_map(|l| l.items.iter().map(move |i| (l, i))).filter(|(_, i)| i.parent == Some(field.index) && (i.editable || i.kind == Kind::Number)).map(|(l, i)| (self.found(l, i), i.clone())).collect())
    }

    /// Fill one part after the other: which one comes first depends on the language of the browser.
    fn fill_parts(&mut self, at: At, target: &Target, title: &str, parts: &[(&str, String)], cancel: &AtomicBool) -> Result<String, No> {
        let there = self.parts(target)?;
        let find = |all: &[(Found, Item)], name: &str| all.iter().position(|(_, i)| i.is_called(name));
        if parts.iter().any(|p| find(&there, p.0).is_none()) {
            let names: Vec<&str> = there.iter().map(|(f, _)| f.title.as_str()).collect();
            return mine(match names[..] {
                [] => format!("the parts of {} cannot be read, so nothing was done", title),
                _ => format!("{} has other parts than expected, so nothing was done. Set each of them with set_value: {}", title, names.join(", ")),
            });
        }
        for (name, value) in parts {
            // the numbers of the elements change when something is typed
            self.read_anew(at.server, at.id, cancel)?;
            let now = self.parts(target)?;
            let Some(k) = find(&now, name) else { break };
            // one letter is enough for AM or PM
            let keys = if *name == "am/pm" { value[..1].to_lowercase() } else { value.clone() };
            self.digits_on(at, &now[k].0.put_in(at), &keys, cancel)?;
        }
        self.read_anew(at.server, at.id, cancel)?;
        let now = self.parts(target)?;
        let same = |shown: &str, want: &str| shown.eq_ignore_ascii_case(want) || shown.parse::<u32>().ok().is_some_and(|n| want.parse() == Ok(n));
        let right = parts.iter().all(|(name, want)| find(&now, name).is_some_and(|k| same(now[k].1.written(), want)));
        let shown: Vec<String> = now.iter().map(|(_, i)| i.line()).collect();
        if !right {
            return mine(format!("{} does not show what was typed. Correct its parts with set_value: {}", title, shown.join(", ")));
        }
        Ok(format!("set_value: {} is filled in, read back: {}", title, shown.join(", ")))
    }
}

/// What a key did to the numbers of a page.
#[derive(Debug, PartialEq)]
enum Moved {
    None,
    /// Which one, and by how much. A value that is shown twice counts once.
    One(usize, f64),
    Many,
}

fn moved(before: &[f64], now: &[f64]) -> Moved {
    if before.len() != now.len() {
        return Moved::Many;
    }
    let mut other = before.iter().zip(now).enumerate().filter(|(_, (a, b))| a != b);
    match other.next() {
        None => Moved::None,
        Some((k, pair)) if other.all(|(_, p)| p == pair) => Moved::One(k, pair.1 - pair.0),
        Some(_) => Moved::Many,
    }
}

/// The numbers in a line. A minus only counts at the beginning of a word: 3-5 are two numbers.
fn numbers(line: &str) -> Vec<f64> {
    let c: Vec<char> = line.replace('\u{2212}', "-").chars().collect();
    let digit = |k: usize| c.get(k).is_some_and(char::is_ascii_digit);
    let (mut out, mut k) = (Vec::new(), 0);
    while k < c.len() {
        if !digit(k) {
            k += 1;
            continue;
        }
        let minus = k > 0 && c[k - 1] == '-' && (k < 2 || !c[k - 2].is_alphanumeric());
        let mut n = String::from(if minus { "-" } else { "" });
        while k < c.len() {
            // 1,000 is a thousand, 1,5 is one and a half
            let thousand = c[k] == ',' && (1..4).all(|x| digit(k + x)) && !digit(k + 4);
            match c[k] {
                d if d.is_ascii_digit() => n.push(d),
                ',' if thousand => {}
                '.' | ',' if digit(k + 1) && !n.contains('.') => n.push('.'),
                _ => break,
            }
            k += 1;
        }
        out.extend(n.parse::<f64>().ok());
    }
    out
}

type Parts = Vec<(&'static str, String)>;

fn date(s: &str) -> Option<Parts> {
    let p: Vec<u32> = s.split('-').map(|x| x.parse().ok().filter(|_| x.bytes().all(|b| b.is_ascii_digit()))).collect::<Option<_>>()?;
    let [y, m, d] = p[..] else { return None };
    let long = match m {
        2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    ((1..=9999).contains(&y) && (1..=12).contains(&m) && (1..=long).contains(&d)).then(|| vec![("month", format!("{:02}", m)), ("day", format!("{:02}", d)), ("year", format!("{:04}", y))])
}

/// Hours and minutes, and AM or PM if the field has that.
fn time(s: &str, half: bool) -> Option<Parts> {
    let (h, m) = s.split_once(':')?;
    let two = |x: &str| x.parse::<u32>().ok().filter(|_| x.len() <= 2 && x.bytes().all(|b| b.is_ascii_digit()));
    let (h, m) = (two(h).filter(|h| *h < 24)?, two(m).filter(|m| *m < 60)?);
    let shown = if half { (h + 11) % 12 + 1 } else { h };
    let mut v = vec![("hours", format!("{:02}", shown)), ("minutes", format!("{:02}", m))];
    if half {
        v.push(("am/pm", if h < 12 { "AM" } else { "PM" }.into()));
    }
    Some(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_of_a_page_are_compared() {
        assert_eq!(numbers("text \"-10\""), [-10.0]);
        assert_eq!(numbers("$1,250.50 - 3-5, 1,5 kg \u{2212}7% x2"), [1250.5, 3.0, 5.0, 1.5, -7.0, 2.0]);
        assert!(numbers("no - number, .").is_empty());
        assert_eq!(moved(&[1.0, 2.0], &[1.0, 2.0]), Moved::None);
        assert_eq!(moved(&[1.0, 2.0, 2.0], &[1.0, 4.0, 4.0]), Moved::One(1, 2.0));
        assert_eq!(moved(&[1.0, 2.0], &[2.0, 1.0]), Moved::Many);
        assert_eq!(moved(&[1.0], &[1.0, 2.0]), Moved::Many);
    }

    #[test]
    fn dates_and_times_are_checked() {
        let date = |s: &str| date(s).map(|v| v.into_iter().map(|p| p.1).collect::<Vec<_>>());
        let time = |s: &str, half: bool| time(s, half).map(|v| v.into_iter().map(|p| p.1).collect::<Vec<_>>());
        assert_eq!(date("2012-10-16").unwrap(), ["10", "16", "2012"]);
        assert_eq!(date("2024-2-29").unwrap(), ["02", "29", "2024"]);
        for bad in ["10/16/2012", "2023-02-29", "2012-13-01", "2012-10", "", "2012-10-1x", "-1-1-1", "2012-+1-01"] {
            assert!(date(bad).is_none(), "{}", bad);
        }
        assert_eq!(time("22:15", true).unwrap(), ["10", "15", "PM"]);
        assert_eq!(time("0:05", true).unwrap(), ["12", "05", "AM"]);
        assert_eq!(time("12:00", true).unwrap(), ["12", "00", "PM"]);
        assert_eq!(time("22:15", false).unwrap(), ["22", "15"]);
        for bad in ["24:00", "10:60", "10", "10:15 pm", "10:15:00", "+1:00"] {
            assert!(time(bad, false).is_none(), "{}", bad);
        }
    }
}
