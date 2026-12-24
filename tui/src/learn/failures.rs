//! What went wrong in the user's chats: one short line each, without the question and without contents of files.

use super::{day, folder};
use crate::json::{self, escape_str, Val};
use crate::skills::write_private;
use std::path::{Path, PathBuf};

/// Lines that are kept, the newest.
const KEPT: usize = 200;
/// Characters of an error.
const SHORT: usize = 120;
const LEFT_OUT: &str = "(left out: it looked like a password or key)";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Steps,
    Repeat,
    Error,
    Undo,
    Goal,
    Check,
}

const KINDS: [(Kind, &str, &str); 6] = [
    (Kind::Steps, "steps", "used up all its steps"),
    (Kind::Repeat, "repeat", "repeated the same call without anything new"),
    (Kind::Error, "error", "the same kind of error 3 times in one answer"),
    (Kind::Undo, "undo", "you took the changes back with /undo"),
    (Kind::Goal, "goal", "a round of a goal failed"),
    (Kind::Check, "check", "changed code, and the last check of it failed"),
];

impl Kind {
    pub fn name(self) -> &'static str {
        KINDS.iter().find(|k| k.0 == self).map_or("", |k| k.1)
    }

    fn about(self) -> &'static str {
        KINDS.iter().find(|k| k.0 == self).map_or("", |k| k.2)
    }

    fn named(name: &str) -> Option<Kind> {
        KINDS.iter().find(|k| k.1 == name).map(|k| k.0)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    pub day: String,
    pub kind: Kind,
    /// May be empty.
    pub tool: String,
    pub error: String,
    /// The name of the saved chat.
    pub chat: String,
}

impl Failure {
    /// `error` may be a whole result: only a short line of it is kept, and nothing that looks like a secret.
    pub fn new(kind: Kind, tool: &str, error: &str, chat: &str) -> Failure {
        Failure { day: day(), kind, tool: one_line(tool, 40), error: short(error), chat: chat.into() }
    }

    /// For the list, the questions and Qwen.
    pub fn text(&self) -> String {
        let tool = if self.tool.is_empty() { String::new() } else { format!("{}: ", self.tool) };
        let error = if self.error.is_empty() { String::new() } else { format!(": {}", self.error) };
        format!("{}{}{}", tool, self.kind.about(), error)
    }

    pub(super) fn json(&self) -> String {
        let s = |t: &str| escape_str(t);
        format!(r#"{{"day":{},"kind":{},"tool":{},"error":{},"chat":{}}}"#, s(&self.day), s(self.kind.name()), s(&self.tool), s(&self.error), s(&self.chat))
    }

    pub(super) fn of(v: &Val) -> Option<Failure> {
        let s = |k: &str| v.get_str(k).map(str::to_string);
        Some(Failure { day: s("day")?, kind: Kind::named(&s("kind")?)?, tool: s("tool")?, error: s("error")?, chat: s("chat")? })
    }

    fn same_group(&self, o: &Failure) -> bool {
        self.kind == o.kind && self.tool == o.tool && (self.kind != Kind::Error || shape(&self.error) == shape(&o.error))
    }
}

fn one_line(s: &str, max: usize) -> String {
    let s = crate::skills::one_line(s);
    match s.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", s[..i].trim_end()),
        None => s,
    }
}

/// The line of a result that says what is wrong. Programs mostly say it last, before the line with their exit code.
fn short(result: &str) -> String {
    let (text, secrets) = crate::memory::secrets::redact(result.strip_prefix("Error: ").unwrap_or(result));
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let line = match lines[..] {
        [.., before, last] if last.starts_with("[exit code") => before,
        [first, ..] => first,
        [] => "",
    };
    if secrets > 0 && line.starts_with("[removed") { LEFT_OUT.into() } else { one_line(line, SHORT) }
}

/// An error without its names, paths and numbers: two with the same shape are of the same kind.
pub fn shape(error: &str) -> String {
    let own = |w: &&str| !w.contains(|c: char| c.is_ascii_digit() || "/'\"`".contains(c));
    error.to_lowercase().split_whitespace().filter(own).collect::<Vec<_>>().join(" ")
}

fn file(data: &Path) -> PathBuf {
    folder(data).join("failures.jsonl")
}

/// The oldest first. A line that cannot be read is left out.
pub fn load(data: &Path) -> Vec<Failure> {
    let text = std::fs::read_to_string(file(data)).unwrap_or_default();
    text.lines().filter_map(|l| Failure::of(&json::parse(l).ok()?)).collect()
}

pub fn add(data: &Path, new: Vec<Failure>) -> Result<(), String> {
    if new.is_empty() {
        return Ok(());
    }
    let mut all = load(data);
    all.extend(new);
    let text: String = all[all.len().saturating_sub(KEPT)..].iter().map(|f| f.json() + "\n").collect();
    write_private(&file(data), text.as_bytes())
}

pub fn forget(data: &Path) -> Result<(), String> {
    match std::fs::remove_file(file(data)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("The list could not be cleared: {}", e)),
        _ => Ok(()),
    }
}

/// Failures of one kind.
#[derive(Debug, PartialEq)]
pub struct Group {
    pub newest: Failure,
    pub count: usize,
}

/// The most frequent first, of equals the newest.
pub fn groups(all: &[Failure]) -> Vec<Group> {
    let mut v: Vec<Group> = Vec::new();
    for f in all.iter().rev() {
        match v.iter_mut().find(|g| g.newest.same_group(f)) {
            Some(g) => g.count += 1,
            None => v.push(Group { newest: f.clone(), count: 1 }),
        }
    }
    v.sort_by_key(|g| std::cmp::Reverse(g.count));
    v
}

impl Group {
    pub fn holds(&self, f: &Failure) -> bool {
        self.newest.same_group(f)
    }
}
