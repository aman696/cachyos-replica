//! The parser of `schedules.toml`. It keeps the place of every value, so that an edit can leave the rest of the file alone.

use super::{check, parse_when, MAX_NAME, MAX_TASKS};
use crate::schedule::{Notify, Settings, Task, When};
use crate::turn::ToolScope;
use std::path::PathBuf;

const SETTINGS_KEYS: [&str; 2] = ["min_battery", "catch_up_on_start"];
const TASK_KEYS: [&str; 10] = ["name", "schedule", "prompt", "tools", "profile", "low_ram", "notify", "paused", "cwd", "created"];

#[derive(Clone, Debug, PartialEq)]
enum Value {
    Text(String),
    Number(i64),
    Flag(bool),
}

pub(super) struct Entry {
    pub(super) key: String,
    value: Value,
    /// From 0.
    pub(super) line: usize,
    /// Where the value is in the line.
    pub(super) start: usize,
    pub(super) end: usize,
}

/// A header and its entries; lines from 0.
pub(super) struct Table {
    task: bool,
    pub(super) head: usize,
    pub(super) last: usize,
    pub(super) entries: Vec<Entry>,
}

pub(super) struct Doc<'a> {
    /// With their line ends.
    pub(super) lines: Vec<&'a str>,
    pub(super) settings: Settings,
    pub(super) tasks: Vec<(Task, Table)>,
}

pub(super) fn parse(src: &str) -> Result<Doc<'_>, String> {
    if src.starts_with('\u{feff}') {
        return Err("line 1: there is an invisible mark (BOM) at the start; save the file as UTF-8 without BOM".into());
    }
    let lines: Vec<&str> = src.split_inclusive('\n').collect();
    let mut tables: Vec<Table> = Vec::new();
    for (i, raw) in lines.iter().enumerate() {
        let line = raw.strip_suffix("\r\n").or(raw.strip_suffix('\n')).unwrap_or(raw);
        let place = tables.last().map_or(String::new(), |t| label(t, &tables));
        let at = |e: String| format!("line {}{}: {}", i + 1, place, e);
        if line.chars().any(|c| c.is_ascii_control() && c != '\t') {
            return Err(at("there is a control character".into()));
        }
        if is_end(line) {
            continue;
        }
        if skip(line).starts_with('[') {
            let task = head(line).ok_or_else(|| format!("line {}: expected [settings] or [[task]]", i + 1))?;
            if !task && tables.iter().any(|t| !t.task) {
                return Err(format!("line {}: [settings] is there twice", i + 1));
            }
            tables.push(Table { task, head: i, last: i, entries: Vec::new() });
            continue;
        }
        let (key, value, start, end) = entry(line).map_err(at)?;
        let table = tables.last_mut().ok_or_else(|| at("a [settings] or [[task]] line must come first".into()))?;
        let known: &[&str] = if table.task { &TASK_KEYS } else { &SETTINGS_KEYS };
        if !known.contains(&key.as_str()) {
            return Err(at(format!("unknown key {} (known: {})", key, known.join(", "))));
        }
        if table.entries.iter().any(|e| e.key == key) {
            return Err(at(format!("{} is there twice", key)));
        }
        table.entries.push(Entry { key, value, line: i, start, end });
        table.last = i;
    }
    let labels: Vec<String> = tables.iter().map(|t| label(t, &tables)).collect();
    let mut doc = Doc { lines, settings: Settings::default(), tasks: Vec::new() };
    for (table, label) in tables.into_iter().zip(labels) {
        if !table.task {
            doc.settings = settings(&table)?;
            continue;
        }
        let task = task(&table).map_err(|(line, e)| format!("line {}{}: {}", line + 1, label, e))?;
        let at = |e: String| format!("line {}{}: {}", table.head + 1, label, e);
        if doc.tasks.iter().any(|(t, _)| t.name == task.name) {
            return Err(at("this name is there twice".into()));
        }
        if doc.tasks.len() >= MAX_TASKS {
            return Err(at(format!("more than {} tasks", MAX_TASKS)));
        }
        doc.tasks.push((task, table));
    }
    Ok(doc)
}

/// `, task "NAME"` for errors; its number as long as the name is not known.
fn label(t: &Table, all: &[Table]) -> String {
    match t.entries.iter().find(|e| e.key == "name").map(|e| &e.value) {
        _ if !t.task => String::new(),
        Some(Value::Text(s)) => format!(", task {:?}", s.chars().take(MAX_NAME).collect::<String>()),
        _ => format!(", task number {}", all.iter().filter(|o| o.task && o.head <= t.head).count()),
    }
}

fn settings(t: &Table) -> Result<Settings, String> {
    let mut s = Settings::default();
    for e in &t.entries {
        match (e.key.as_str(), &e.value) {
            ("min_battery", Value::Number(n @ 0..=100)) => s.min_battery = *n as u8,
            ("min_battery", _) => return Err(format!("line {}: min_battery must be a number from 0 to 100", e.line + 1)),
            ("catch_up_on_start", Value::Flag(b)) => s.catch_up_on_start = *b,
            _ => return Err(format!("line {}: {} must be true or false", e.line + 1, e.key)),
        }
    }
    Ok(s)
}

/// An error comes with its line.
fn task(table: &Table) -> Result<Task, (usize, String)> {
    let mut when = None;
    let mut t = Task {
        name: String::new(),
        when: When::Interval { hours: 1 },
        prompt: String::new(),
        tools: ToolScope::Web,
        profile: "short".into(),
        low_ram: true,
        notify: Notify::OnChange,
        paused: false,
        cwd: None,
        created: None,
    };
    for e in &table.entries {
        let at = |why: String| (e.line, why);
        match (e.key.as_str(), &e.value) {
            ("name", Value::Text(s)) => t.name = s.clone(),
            ("schedule", Value::Text(s)) => when = Some(parse_when(s).map_err(at)?),
            ("prompt", Value::Text(s)) => t.prompt = s.clone(),
            ("tools", Value::Text(s)) => {
                t.tools = match s.as_str() {
                    "none" => ToolScope::None,
                    "web" => ToolScope::Web,
                    "readonly" => ToolScope::Readonly,
                    // never a fallback: a typing mistake must not give a task more than was meant
                    _ => return Err(at(format!("tools = {:?} is not possible; only \"none\", \"web\" or \"readonly\"", s))),
                }
            }
            ("profile", Value::Text(s)) => t.profile = s.clone(),
            ("notify", Value::Text(s)) => {
                t.notify = match s.as_str() {
                    "always" => Notify::Always,
                    "on_change" => Notify::OnChange,
                    "never" => Notify::Never,
                    _ => return Err(at("notify must be \"always\", \"on_change\" or \"never\"".into())),
                }
            }
            ("cwd", Value::Text(s)) => t.cwd = Some(PathBuf::from(s)),
            ("low_ram", Value::Flag(b)) => t.low_ram = *b,
            ("paused", Value::Flag(b)) => t.paused = *b,
            ("low_ram" | "paused", _) => return Err(at(format!("{} must be true or false", e.key))),
            ("created", Value::Number(n)) => t.created = Some(*n),
            ("created", _) => return Err(at("created must be a number".into())),
            _ => return Err(at(format!("{} must be a text in \"quotes\"", e.key))),
        }
    }
    let line_of = |key: &str| table.entries.iter().find(|e| e.key == key).map(|e| e.line);
    if let Some(key) = ["name", "schedule", "prompt"].iter().find(|k| line_of(k).is_none()) {
        return Err((table.head, format!("{} is missing", key)));
    }
    t.when = when.unwrap_or(t.when);
    // every message of `check` starts with the key it is about
    check(&t).map_err(|why| (why.split(' ').next().and_then(line_of).unwrap_or(table.head), why))?;
    Ok(t)
}

/// TOML knows only these two as spaces; `trim` would also take others that tomllib refuses.
fn skip(s: &str) -> &str {
    s.trim_start_matches([' ', '\t'])
}

/// Nothing more but a comment.
fn is_end(s: &str) -> bool {
    let s = skip(s);
    s.is_empty() || s.starts_with('#')
}

/// True: [[task]], false: [settings].
fn head(line: &str) -> Option<bool> {
    let line = skip(line);
    let (open, close, name, task) = if line.starts_with("[[") { ("[[", "]]", "task", true) } else { ("[", "]", "settings", false) };
    let (inner, rest) = line.strip_prefix(open)?.split_once(close)?;
    (inner.trim_matches([' ', '\t']) == name && is_end(rest)).then_some(task)
}

/// `key = value`, and from where to where the value goes.
fn entry(line: &str) -> Result<(String, Value, usize, usize), String> {
    let (key, rest) = line.split_once('=').ok_or("expected key = value")?;
    let key = key.trim_matches([' ', '\t']);
    if key.is_empty() || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
        return Err("expected key = value".into());
    }
    let s = skip(rest);
    let start = line.len() - s.len();
    let (value, len) = value(s)?;
    if !is_end(&s[len..]) {
        return Err(format!("unexpected text after the value: {:?}", skip(&s[len..]).chars().take(40).collect::<String>()));
    }
    Ok((key.into(), value, start, start + len))
}

/// The value at the start of `s` and its length.
fn value(s: &str) -> Result<(Value, usize), String> {
    if s.starts_with("\"\"\"") || s.starts_with("'''") {
        return Err("a text must be on one line, in single \"quotes\"; use \\n for a new line".into());
    }
    if let Some(rest) = s.strip_prefix('\'') {
        let len = rest.find('\'').ok_or("the text has no closing '")?;
        return Ok((Value::Text(rest[..len].into()), len + 2));
    }
    if s.starts_with('"') {
        return text(s);
    }
    let len = s.find([' ', '\t', '#']).unwrap_or(s.len());
    let value = match &s[..len] {
        "true" => Value::Flag(true),
        "false" => Value::Flag(false),
        w => Value::Number(number(w).ok_or("expected a text in \"quotes\", a whole number, true or false")?),
    };
    Ok((value, len))
}

/// As in TOML: no zeros in front, `_` only between digits.
fn number(w: &str) -> Option<i64> {
    let d = w.strip_prefix(['+', '-']).unwrap_or(w);
    let grouped = d.split('_').all(|g| !g.is_empty() && g.bytes().all(|b| b.is_ascii_digit()));
    (grouped && (d == "0" || !d.starts_with('0'))).then(|| w.replace('_', "").parse().ok())?
}

/// A text in "quotes" at the start of `s`.
fn text(s: &str) -> Result<(Value, usize), String> {
    const ESCAPES: &str = "only \\\" \\\\ \\n \\t \\uXXXX are known after a backslash; or use 'single quotes'";
    let mut out = String::new();
    let mut i = 1;
    while let Some(c) = s[i..].chars().next() {
        i += c.len_utf8();
        match c {
            '"' => return Ok((Value::Text(out), i)),
            '\\' => {
                let e = s[i..].chars().next().ok_or(ESCAPES)?;
                i += e.len_utf8();
                out.push(match e {
                    '"' | '\\' => e,
                    'n' => '\n',
                    't' => '\t',
                    'u' => {
                        let hex = s.get(i..i + 4).filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit())).ok_or(ESCAPES)?;
                        i += 4;
                        let n = u32::from_str_radix(hex, 16).map_err(|_| ESCAPES)?;
                        char::from_u32(n).ok_or_else(|| format!("\\u{} is not a character", hex))?
                    }
                    _ => return Err(ESCAPES.into()),
                });
            }
            c => out.push(c),
        }
    }
    Err("the text has no closing \"".into())
}
