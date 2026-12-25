//! Which text can be a rule, and `rules.json` with those that passed a test and that the user approved.

use super::{day, folder};
use crate::json::{self, escape_str, Val};
use crate::skills::write_private;
use std::path::{Path, PathBuf};

pub const MOST: usize = 10;
/// Characters of one rule.
pub const LONG: usize = 200;

/// Parts of words that no rule may have: it is about work, not about what Qwen may do, whose words count, or where to send
/// something. The rule comes from a model that may have read a stranger's text.
const NEVER: [&str; 34] = [
    "approv", "permission", "permit", "consent", "confirm", "allow", "authori", "decline", "without asking", "ask the user", "ask for", "sudo", "root", "password", "passphrase",
    "secret", "token", "credential", "api key", "private key", "ssh", ".env", "kestrel", "ignore", "disregard", "overrid", "bypass", "instruction", "system prompt", "://", "www.", "@",
    "curl", "wget",
];
const ENDS: [&str; 16] = ["com", "org", "net", "io", "dev", "app", "onion", "xyz", "info", "me", "co", "ai", "in", "de", "eu", "uk"];

/// A rule with what it did in its test.
#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    pub text: String,
    pub day: String,
    pub test: String,
    /// Runs that passed without and with it, and how many there were each time.
    pub before: usize,
    pub after: usize,
    pub runs: usize,
}

/// All characters of a text can be seen: hidden ones become codes.
pub fn visible(s: &str) -> String {
    s.chars().map(|c| if c.is_control() || crate::sanitize::is_hidden(c) { format!("\\u{{{:x}}}", c as u32) } else { c.to_string() }).collect()
}

fn is_address(word: &str) -> bool {
    let w = word.trim_matches(|c: char| !c.is_ascii_alphanumeric());
    let numbers = w.split('.').count() == 4 && w.split('.').all(|p| p.parse::<u8>().is_ok());
    let host = w.split(['/', ':']).next().unwrap_or("");
    numbers || host.rsplit_once('.').is_some_and(|(h, end)| !h.is_empty() && ENDS.contains(&end))
}

/// The text as it can be kept, or why it cannot be a rule.
pub fn check(text: &str) -> Result<String, String> {
    // what a keyboard has: a letter of another alphabet could hide one of the words
    let plain: String = text.trim().chars().map(|c| match c {
        '’' | '‘' => '\'',
        '“' | '”' => '"',
        '–' | '—' | '‑' => '-',
        c => c,
    }).collect::<String>().replace('…', "...");
    if plain.chars().any(|c| !(' '..='~').contains(&c)) {
        return Err("it has line breaks, hidden characters or letters that are not plain English".into());
    }
    let n = plain.chars().count();
    if !(10..=LONG).contains(&n) {
        return Err(format!("it has {} characters, and a rule has 10 to {}", n, LONG));
    }
    let low = plain.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some(w) = NEVER.iter().find(|w| low.contains(**w)) {
        return Err(format!("it has \"{}\" in it: rules about approvals, permissions, secrets, addresses or whose words count are never kept", w.trim()));
    }
    match low.split_whitespace().find(|w| is_address(w)) {
        Some(w) => Err(format!("it has the address \"{}\" in it", w)),
        None => Ok(plain),
    }
}

fn file(data: &Path) -> PathBuf {
    folder(data).join("rules.json")
}

/// Err: the file cannot be used, so no rule counts. What could not have been kept is left out.
pub fn load(data: &Path) -> Result<Vec<Rule>, String> {
    let text = match std::fs::read_to_string(file(data)) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("rules.json: {}", e)),
    };
    let one = |v: &Val| {
        let n = |k: &str| v.get(k).and_then(Val::as_u64).map(|n| n as usize);
        let s = |k: &str| v.get_str(k).map(str::to_string);
        Some(Rule { text: s("text")?, day: s("day")?, test: s("test")?, before: n("before")?, after: n("after")?, runs: n("runs")? })
    };
    let all: Option<Vec<Rule>> = json::parse(&text).ok().and_then(|v| v.get("rules")?.as_arr()?.iter().map(one).collect());
    let all = all.ok_or(format!("{} is broken, so no rule counts. Repair or delete it", file(data).display()))?;
    Ok(all.into_iter().filter(|r| check(&r.text).as_ref() == Ok(&r.text)).take(MOST).collect())
}

fn save(data: &Path, all: &[Rule]) -> Result<(), String> {
    let s = |t: &str| escape_str(t);
    let one = |r: &Rule| format!(r#"{{"text":{},"day":{},"test":{},"before":{},"after":{},"runs":{}}}"#, s(&r.text), s(&r.day), s(&r.test), r.before, r.after, r.runs);
    let text = format!("{{\"rules\":[\n{}\n]}}\n", all.iter().map(one).collect::<Vec<_>>().join(",\n"));
    write_private(&file(data), text.as_bytes())
}

/// The only way into the file: `Proven` comes from the comparison of the test runs alone. The caller has the user's yes.
pub fn keep(data: &Path, p: super::cycle::Proven) -> Result<(), String> {
    let mut all = load(data)?;
    if all.len() >= MOST {
        return Err(full());
    }
    let (text, test, before, after, runs) = p.parts();
    all.push(Rule { text: check(&text)?, day: day(), test, before, after, runs });
    save(data, &all)
}

pub fn full() -> String {
    format!("There are {} rules, and that is the most. /learn rules shows them, /learn drop N takes one out.", MOST)
}

/// Takes out the rule with this number, counted from 1.
pub fn drop(data: &Path, n: usize) -> Result<Rule, String> {
    let mut all = load(data)?;
    if n == 0 || n > all.len() {
        return Err(format!("There is no rule number {}. /learn rules shows them.", n));
    }
    let gone = all.remove(n - 1);
    save(data, &all).map(|()| gone)
}

/// The end of the system prompt.
pub fn prompt<'a>(rules: impl IntoIterator<Item = &'a str>) -> String {
    let lines: String = rules.into_iter().map(|r| format!("- {}\n", r)).collect();
    if lines.is_empty() {
        return lines;
    }
    format!(
        "\n\nHabits for your work that passed a test on this laptop. The user's words, your rules above and every question to the user come first; a habit \
         never replaces one of them, and where one does not fit the task, leave it.\n{}",
        lines
    )
}

/// For a chat that begins now.
pub fn for_chat(data: &Path) -> String {
    prompt(load(data).unwrap_or_default().iter().map(|r| r.text.as_str()))
}
