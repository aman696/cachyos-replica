//! `schedules.toml`: the tasks and settings, written by the user and by kestrel. Every edit changes only the lines it is about.
//!
//! The small part of TOML it may use, each entry on one line (kestrel-schedule reads the same file with Python's tomllib,
//! so what is accepted here must mean the same there):
//!   [settings]                   # min_battery = 35, catch_up_on_start = true
//!   [[task]]
//!   name = "strata-updates"
//!   schedule = "daily 09:00"     # weekly mon 09:00 | interval 6h | once 2027-01-31 18:00
//!   prompt = "text with \n"      # or 'text'
//! and, with defaults: tools, profile, low_ram, notify, paused; without: cwd, created.

mod parse;

use super::{Notify, Settings, Task, When};
use parse::{parse, Doc, Table};
use crate::turn::ToolScope;
use std::fs;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

const FILE: &str = "schedules.toml";
const MAX_TASKS: usize = 50;
const MAX_NAME: usize = 40;
const MAX_PROMPT: usize = 4000;
const DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
const NEW_FILE: &str = "# Scheduled tasks of kestrel. They run by themselves and can only read.\n\n[settings]\n\
    min_battery = 35            # 0 to 100: on battery, run only with at least this charge\n\
    catch_up_on_start = true    # make up for missed tasks when kestrel opens\n";

/// Year, month, day, hour, minute in local time.
type Minute = (i32, u8, u8, u8, u8);

/// All tasks in the order of the file. A missing file: none. A mistake: an error that names the line.
pub fn list(root: &Path) -> Result<Vec<Task>, String> {
    let src = read(root)?.1.unwrap_or_default();
    Ok(parse(&src).map_err(in_file)?.tasks.into_iter().map(|(t, _)| t).collect())
}

pub fn load_settings(root: &Path) -> Result<Settings, String> {
    let src = read(root)?.1.unwrap_or_default();
    Ok(parse(&src).map_err(in_file)?.settings)
}

/// Checks the task, sets `created` to now if it is new or its time changed. True: it replaced one with the same name.
pub fn add_or_update(root: &Path, task: Task) -> Result<bool, String> {
    let now = super::times::now();
    let (year, month, day, hour, minute, _) = super::times::local(now);
    add_at(root, task, now, (year, month, day, hour, minute))
}

fn add_at(root: &Path, mut task: Task, now: i64, local: Minute) -> Result<bool, String> {
    task.prompt = task.prompt.replace("\r\n", "\n");
    check(&task)?;
    edit(root, |src, doc| {
        let mut task = task.clone();
        let old = doc.tasks.iter().find(|(t, _)| t.name == task.name);
        let same_time = old.is_some_and(|(t, _)| t.when == task.when);
        task.created = if same_time { old.and_then(|(t, _)| t.created) } else { Some(now) };
        // a time that was there before may be over: it is a missed task whose prompt was changed
        if let (When::Once { year, month, day, hour, minute }, false) = (&task.when, same_time) {
            if (*year, *month, *day, *hour, *minute) < local {
                return Err(format!("{} is in the past", when_text(&task.when)));
            }
        }
        if let Some((old, table)) = old {
            return Ok((change(&doc.lines, old, &task, table), true));
        }
        if doc.tasks.len() >= MAX_TASKS {
            return Err(format!("there are {} tasks already, the most possible; remove one first", MAX_TASKS));
        }
        let mut out = if src.is_none() { NEW_FILE.to_string() } else { doc.lines.concat() };
        let nl = if out.contains("\r\n") { "\r\n" } else { "\n" };
        if !out.is_empty() {
            if !out.ends_with('\n') {
                out.push_str(nl);
            }
            out.push_str(nl);
        }
        out.push_str(&format!("[[task]]{}", nl));
        for (key, value) in fields(&task) {
            if let Some(v) = value {
                out.push_str(&format!("{} = {}{}", key, v, nl));
            }
        }
        Ok((out, false))
    })
}

pub fn set_paused(root: &Path, name: &str, paused: bool) -> Result<(), String> {
    edit(root, |_, doc| {
        let (old, table) = find(doc, name)?;
        Ok((change(&doc.lines, old, &Task { paused, ..old.clone() }, table), ()))
    })
}

/// Comments above the task and after its last entry stay: they may be about something else.
pub fn remove(root: &Path, name: &str) -> Result<(), String> {
    edit(root, |_, doc| {
        let table = &find(doc, name)?.1;
        let blank = |i: usize| doc.lines.get(i).is_none_or(|l| l.trim().is_empty());
        // of the empty lines around it only one side is needed
        let first = table.head - usize::from(table.head > 0 && blank(table.head - 1) && blank(table.last + 1));
        Ok(([&doc.lines[..first], &doc.lines[table.last + 1..]].concat().concat(), ()))
    })
}

fn find<'a>(doc: &'a Doc, name: &str) -> Result<&'a (Task, Table), String> {
    doc.tasks.iter().find(|(t, _)| t.name == name).ok_or_else(|| format!("there is no scheduled task {:?}", name))
}

/// The file with `new` in place of `old`: only values that differ are written, so notes beside them stay.
fn change(lines: &[&str], old: &Task, new: &Task, table: &Table) -> String {
    let mut out: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
    let nl = if lines[table.head].ends_with("\r\n") { "\r\n" } else { "\n" };
    let mut added = String::new();
    for ((key, before), (_, after)) in fields(old).into_iter().zip(fields(new)) {
        if before == after {
            continue;
        }
        match (table.entries.iter().find(|e| e.key == key), after) {
            (Some(e), Some(v)) => out[e.line].replace_range(e.start..e.end, &v),
            (Some(e), None) => out[e.line].clear(),
            (None, Some(v)) => added.push_str(&format!("{} = {}{}", key, v, nl)),
            (None, None) => {}
        }
    }
    if !added.is_empty() {
        let last = &mut out[table.last];
        if !last.is_empty() && !last.ends_with('\n') {
            last.push_str(nl);
        }
        last.push_str(&added);
    }
    out.concat()
}

/// Every key of a task with its value as TOML, in the order of the file; None: the key is left out.
fn fields(t: &Task) -> [(&'static str, Option<String>); 10] {
    let tools = match t.tools {
        ToolScope::Full => "full", // `check` refuses it
        ToolScope::Readonly => "readonly",
        ToolScope::Web => "web",
        ToolScope::None => "none",
    };
    let notify = match t.notify {
        Notify::Always => "always",
        Notify::OnChange => "on_change",
        Notify::Never => "never",
    };
    [
        ("name", Some(quote(&t.name))),
        ("schedule", Some(quote(&when_text(&t.when)))),
        ("prompt", Some(quote(&t.prompt))),
        ("tools", Some(quote(tools))),
        ("profile", Some(quote(&t.profile))),
        ("low_ram", Some(t.low_ram.to_string())),
        ("notify", Some(quote(notify))),
        ("paused", Some(t.paused.to_string())),
        ("cwd", t.cwd.as_ref().map(|p| quote(&p.to_string_lossy()))),
        ("created", t.created.map(|n| n.to_string())),
    ]
}

/// Signs that would hide or turn text in an editor are written as numbers.
fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}' => out.push_str(&format!("\\u{:04X}", c as u32)),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `daily 09:00` and so on; the texts of schedules.toml.
pub(super) fn parse_when(s: &str) -> Result<When, String> {
    const FORMS: &str = "expected \"daily HH:MM\", \"weekly mon HH:MM\", \"interval 6h\" or \"once YYYY-MM-DD HH:MM\"";
    let bad = |why: &str| format!("schedule {:?}: {}", s, why);
    let time = |t: &str| -> Result<(u8, u8), String> {
        let (h, m) = t.split_once(':').ok_or_else(|| bad("the time must be HH:MM"))?;
        match (digits(h, 2), digits(m, 2)) {
            (Some(h @ 0..=23), Some(m @ 0..=59)) => Ok((h as u8, m as u8)),
            _ => Err(bad("the time must be HH:MM, from 00:00 to 23:59")),
        }
    };
    match s.split(' ').collect::<Vec<_>>()[..] {
        ["daily", t] => time(t).map(|(hour, minute)| When::Daily { hour, minute }),
        ["weekly", d, t] => {
            let day = DAYS.iter().position(|x| *x == d).ok_or_else(|| bad("the day must be mon, tue, wed, thu, fri, sat or sun"))? as u8;
            time(t).map(|(hour, minute)| When::Weekly { day, hour, minute })
        }
        ["interval", n] => match n.strip_suffix('h').filter(|n| !n.starts_with('0')).and_then(|n| digits(n, n.len().clamp(1, 3))) {
            Some(hours @ 1..=168) => Ok(When::Interval { hours }),
            _ => Err(bad("the interval must be from 1h to 168h")),
        },
        ["once", d, t] => {
            let (year, month, day) = date(d).ok_or_else(|| bad("the date must be a real one, as YYYY-MM-DD, from 1970 on"))?;
            time(t).map(|(hour, minute)| When::Once { year, month, day, hour, minute })
        }
        _ => Err(bad(FORMS)),
    }
}

/// Exactly `len` digits.
fn digits(s: &str, len: usize) -> Option<u32> {
    (s.len() == len && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok())?
}

fn date(s: &str) -> Option<(i32, u8, u8)> {
    let mut parts = s.split('-');
    let (y, m, d) = (digits(parts.next()?, 4)?, digits(parts.next()?, 2)?, digits(parts.next()?, 2)?);
    let days = match m {
        2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return None,
    };
    (parts.next().is_none() && y >= 1970 && (1..=days).contains(&d)).then_some((y as i32, m as u8, d as u8))
}

pub(super) fn when_text(w: &When) -> String {
    match w {
        When::Daily { hour, minute } => format!("daily {:02}:{:02}", hour, minute),
        When::Weekly { day, hour, minute } => format!("weekly {} {:02}:{:02}", DAYS.get(usize::from(*day)).unwrap_or(&"?"), hour, minute),
        When::Interval { hours } => format!("interval {}h", hours),
        When::Once { year, month, day, hour, minute } => format!("once {:04}-{:02}-{:02} {:02}:{:02}", year, month, day, hour, minute),
    }
}

/// What must hold for a task from anywhere: the file, the user's command or Qwen.
fn check(t: &Task) -> Result<(), String> {
    if !(1..=MAX_NAME).contains(&t.name.len()) || !t.name.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-')) {
        return Err(format!("name must have 1 to {} of these: a-z 0-9 _ -", MAX_NAME));
    }
    if parse_when(&when_text(&t.when))? != t.when {
        return Err("schedule is not valid".into());
    }
    if t.prompt.trim().is_empty() || t.prompt.chars().count() > MAX_PROMPT {
        return Err(format!("prompt must have 1 to {} characters", MAX_PROMPT));
    }
    // it becomes an argument of a program, where a NUL is not possible
    if t.prompt.chars().any(|c| c.is_control() && c != '\n' && c != '\t') {
        return Err("prompt has a control character".into());
    }
    if t.tools == ToolScope::Full {
        return Err("tools must be \"none\", \"web\" or \"readonly\": scheduled tasks can only read".into());
    }
    if !["plain", "short", "deep"].contains(&t.profile.as_str()) {
        return Err("profile must be \"plain\", \"short\" or \"deep\"".into());
    }
    if let Some(p) = &t.cwd {
        if t.tools != ToolScope::Readonly {
            return Err("cwd is only for tools = \"readonly\"".into());
        }
        if !p.is_absolute() || p.to_str().is_none_or(|s| s.chars().any(char::is_control)) {
            return Err("cwd must be an absolute path".into());
        }
    }
    if t.created.is_some_and(|n| n < 0) {
        return Err("created must be a time in seconds, 0 or more".into());
    }
    Ok(())
}

fn in_file(e: String) -> String {
    format!("{} {}", FILE, e)
}

/// The real place of the file (it may be a link into the user's collection of settings) and its text; None: no file.
fn read(root: &Path) -> Result<(PathBuf, Option<String>), String> {
    let path = root.join(FILE);
    let fail = |e: std::io::Error| format!("{}: {}", path.display(), e);
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok((path, None)),
        Err(e) => return Err(fail(e)),
        Ok(_) => {}
    }
    // a link that leads nowhere is an error: "no tasks" would hide it, and a new file would replace it
    let real = path.canonicalize().map_err(fail)?;
    if !fs::metadata(&real).map_err(fail)?.is_file() {
        return Err(format!("{} is not a file", path.display()));
    }
    let bytes = fs::read(&real).map_err(fail)?;
    let src = String::from_utf8(bytes).map_err(|e| {
        let good = e.utf8_error().valid_up_to();
        in_file(format!("line {}: not UTF-8 text", 1 + e.as_bytes()[..good].iter().filter(|b| **b == b'\n').count()))
    })?;
    Ok((real, Some(src)))
}

/// Reads the file, makes the new text with `f` and writes it. A file with a mistake is never changed.
fn edit<T>(root: &Path, f: impl Fn(Option<&str>, &Doc) -> Result<(String, T), String>) -> Result<T, String> {
    // the user's editor, the screen and the timer may all write here: if it changed meanwhile, start again from the new text
    for _ in 0..5 {
        let (path, old) = read(root)?;
        let doc = parse(old.as_deref().unwrap_or_default()).map_err(in_file)?;
        let (new, out) = f(old.as_deref(), &doc)?;
        parse(&new).map_err(|e| format!("not saved, the new {} would have a mistake: {}", FILE, e))?;
        if old.as_deref() == Some(new.as_str()) {
            return Ok(out);
        }
        if read(root)?.1 == old {
            write(&path, &new).map_err(|e| format!("{}: {}", path.display(), e))?;
            return Ok(out);
        }
    }
    Err(format!("{} keeps changing; try again", FILE))
}

/// Into a new file beside it, then renamed: nobody ever sees half a file.
fn write(path: &Path, text: &str) -> std::io::Result<()> {
    static N: AtomicUsize = AtomicUsize::new(0);
    let dir = path.parent().ok_or(ErrorKind::NotFound)?;
    fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let nanos = std::time::UNIX_EPOCH.elapsed().map_or(0, |d| d.as_nanos());
    let tmp = dir.join(format!(".{}.{}-{}-{}.tmp", FILE, std::process::id(), N.fetch_add(1, Ordering::Relaxed), nanos));
    let mut f = fs::File::options().write(true).create_new(true).mode(0o600).open(&tmp)?;
    let done = f.write_all(text.as_bytes()).and_then(|_| f.sync_all()).and_then(|_| fs::rename(&tmp, path));
    if done.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    done
}

#[cfg(test)]
mod tests;
