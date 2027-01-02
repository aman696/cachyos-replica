//! What Qwen is told after a failed call besides the error: why the text of an `edit` is not in the file and which lines come
//! closest, where the places are if there are several, names near a path that does not exist, and the arguments of the tool.
//! Only real alternatives, short enough to copy. Of a private file nothing is shown, and private names are never offered.
//! KESTREL_ERRORS: `short` = the errors alone, `hints` (default), `rewrite` = also folds repeated failures, see turn/chat.rs.

use super::{hashline, is_private_call, private, reaches_private, Agent};
use crate::engine::ToolCall;
use crate::files::SKIP;
use crate::json::Val;
use crate::sanitize;
use ignore::WalkBuilder;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Lines of a file in one hint, characters of each, and places of a text that is there several times.
const LINES: usize = 20;
const LINE: usize = 200;
const PLACES: usize = 4;
/// Lines of a file that are compared, and lines of `old` that count.
const COMPARED: usize = 20_000;
const WANTED: usize = 12;
/// How alike the nearest lines must be, from 0 to 1.
const ALIKE: f64 = 0.5;
/// Names that are offered, and files looked at to find them.
const NAMES: usize = 5;
const WALK: usize = 20_000;
const WALK_TIME: Duration = Duration::from_secs(1);
/// Larger files get no hint.
const FILE_MAX: u64 = 8 * 1024 * 1024;

#[cfg(test)]
thread_local! {
    /// What a test sets instead of the variable.
    pub(crate) static FORCED: std::cell::Cell<Option<Errors>> = const { std::cell::Cell::new(None) };
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Errors {
    Short,
    Hints,
    Rewrite,
}

impl Errors {
    fn parse(var: Option<&str>) -> Errors {
        match var.map(|v| v.trim().to_lowercase()).as_deref() {
            Some("short") => Errors::Short,
            Some("rewrite") => Errors::Rewrite,
            _ => Errors::Hints,
        }
    }

    pub(crate) fn wanted() -> Errors {
        #[cfg(test)]
        if let Some(e) = FORCED.get() {
            return e;
        }
        Errors::parse(std::env::var("KESTREL_ERRORS").ok().as_deref())
    }
}

impl Agent {
    /// An error with what helps after it. The first line stays the plain reason.
    pub(super) fn explained(&self, call: &ToolCall, args: &Val, error: String) -> String {
        if self.errors == Errors::Short {
            return error;
        }
        if call.name == "bash" {
            return match no_command(&error) {
                Some(hint) => format!("{} {}", error, hint), // behind the exit code, which stays at the start of the last line
                None => error,
            };
        }
        let defs = if super::is_terminal_tool(&call.name) { super::terminal_defs() } else { super::tool_defs_as(self.hashline, self.map.is_some()) };
        let hints = [usage(&defs, &call.name, args), self.near_path(call, args), self.edit_hint(call, args)];
        hints.into_iter().flatten().fold(error, |all, h| format!("{}\n{}", all, h))
    }

    fn edit_hint(&self, call: &ToolCall, args: &Val) -> Option<String> {
        let p = self.path(args.get_str("path").filter(|_| call.name == "edit")?);
        std::fs::metadata(&p).ok().filter(|m| m.is_file() && m.len() <= FILE_MAX)?;
        if reaches_private(call, &self.cwd) {
            return Some("(This file can hold private data, so none of its lines are shown here.)".into());
        }
        if let Some(edits) = args.get("edits").filter(|_| self.hashline) {
            return hashline::changed(&p, edits);
        }
        let (old, new) = with_line_ends(&p, args.get_str("old").filter(|o| !o.is_empty())?, args.get_str("new")?);
        let text = std::fs::read_to_string(&p).ok()?;
        let hint = match text.matches(&old).count() {
            0 => missing(&text, &old, &new),
            1 => return None,
            _ => several(&text, &old),
        };
        Some(sanitize::clean(&hint))
    }

    /// For a path that does not exist.
    fn near_path(&self, call: &ToolCall, args: &Val) -> Option<String> {
        let given = args.get_str("path").filter(|p| !p.trim().is_empty() && !matches!(call.name.as_str(), "write" | "pty_open"))?;
        let full = self.path(given);
        // (a link that leads nowhere is there)
        if full.symlink_metadata().is_ok() || private_path(&full) {
            return None;
        }
        let name = full.file_name()?.to_string_lossy().to_lowercase();
        let dir = full.ancestors().skip(1).find(|d| d.is_dir())?;
        // where a run without the user may not list names, nobody gets them this way
        let list = ToolCall { id: String::new(), name: "glob".into(), arguments: Val::Obj([("pattern".to_string(), Val::Str("*".into())), ("path".to_string(), Val::Str(dir.display().to_string()))].into()).to_json() };
        if is_private_call(&list, &self.cwd) {
            return None;
        }
        let shown = |p: &Path| {
            let short = if given.starts_with(['/', '~']) { p } else { p.strip_prefix(&self.cwd).unwrap_or(p) };
            sanitize::clean(&short.display().to_string()).replace('\n', " ")
        };
        // looked through by its real path, which decides what is private, and named as Qwen named it
        let real = dir.canonicalize().ok()?;
        let named = |list: Vec<PathBuf>| list.iter().map(|p| dir.join(p.strip_prefix(&real).unwrap_or(p))).collect::<Vec<_>>();
        let near = named(near_names(&real, &name));
        if !near.is_empty() {
            return Some(format!("Nearest that exist: {}", near.iter().map(|p| shown(p)).collect::<Vec<_>>().join(", ")));
        }
        let here = named(entries(&real));
        let some: Vec<String> = here.iter().take(3 * NAMES).map(|p| shown(p) + if p.is_dir() { "/" } else { "" }).collect();
        let more = if here.len() > some.len() { format!(" and {} more", here.len() - some.len()) } else { String::new() };
        let dir = Some(shown(dir)).filter(|d| !d.is_empty()).unwrap_or(".".into());
        Some(if some.is_empty() { format!("The folder {} is empty.", dir) } else { format!("In the folder {}: {}{}", dir, some.join(", "), more) })
    }
}

fn private_path(p: &Path) -> bool {
    let list = ToolCall { id: String::new(), name: "read".into(), arguments: Val::Obj([("path".to_string(), Val::Str(p.display().to_string()))].into()).to_json() };
    is_private_call(&list, Path::new("/"))
}

/// For the names below `base`: is this one private? A folder also if any file in it would be.
fn private_below(base: &Path) -> impl Fn(&Path, bool) -> bool + Send + Sync + 'static {
    let private = private::below(base);
    move |p, folder| private(p, folder) || (folder && private(&p.join("x"), false))
}

/// What is in a folder, sorted, without private names.
fn entries(dir: &Path) -> Vec<PathBuf> {
    let private = private_below(dir);
    let mut all: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().take(WALK).map(|e| e.path()).filter(|p| !private(p, p.is_dir())).collect();
    all.sort();
    all
}

/// The same name in another place below `dir` first, then names that are written alike.
fn near_names(dir: &Path, name: &str) -> Vec<PathBuf> {
    let low = |p: &Path| p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let private = private_below(dir);
    let until = Instant::now() + WALK_TIME;
    let walk = WalkBuilder::new(dir)
        .hidden(false)
        .max_depth(Some(8))
        .sort_by_file_name(|a, b| a.cmp(b))
        .filter_entry(move |e| e.depth() == 0 || !(SKIP.iter().any(|s| e.file_name() == *s) || private(e.path(), e.file_type().is_some_and(|t| t.is_dir()))))
        .build();
    let all: Vec<PathBuf> = walk.flatten().skip(1).take(WALK).take_while(|_| Instant::now() < until).map(|e| e.into_path()).collect();
    let mut near: Vec<PathBuf> = all.iter().filter(|p| low(p) == name).cloned().collect();
    let mut names: Vec<String> = all.iter().map(|p| low(p)).collect();
    names.sort_unstable();
    names.dedup();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    for n in similar::get_close_matches(name, &names, NAMES, 0.7) {
        near.extend(all.iter().filter(|p| low(p) == n && !near.contains(p)).cloned().collect::<Vec<_>>());
    }
    near.truncate(NAMES);
    near
}

/// The arguments of a tool, if those of this call do not fit.
fn usage(defs: &[Val], name: &str, args: &Val) -> Option<String> {
    let f = defs.iter().filter_map(|d| d.get("function")).find(|f| f.get_str("name") == Some(name))?;
    let params = f.get("parameters")?;
    let props = params.get("properties")?.as_obj()?;
    let needed: Vec<&str> = params.get("required").and_then(Val::as_arr).unwrap_or(&[]).iter().filter_map(Val::as_str).collect();
    let nothing = Default::default();
    let given = args.as_obj().unwrap_or(&nothing);
    // with tagged lines `edit` still takes these two
    if name == "edit" && ["old", "new"].iter().all(|k| given.contains_key(*k)) && !props.contains_key("old") {
        return None;
    }
    let choices = |p: &Val| -> Vec<String> { p.get("enum").and_then(Val::as_arr).unwrap_or(&[]).iter().filter_map(Val::as_str).map(str::to_string).collect() };
    let fits = |p: &Val, v: &Val| {
        let one_of = choices(p);
        (one_of.is_empty() || v.as_str().is_some_and(|s| s.is_empty() || one_of.iter().any(|o| o == s))) && match p.get_str("type") {
            Some("string") => v.as_str().is_some(),
            Some("integer") => v.as_u64().is_some() || v.as_str().is_some_and(|s| s.trim().parse::<u64>().is_ok()),
            Some("number") => v.as_f64().is_some(),
            Some("boolean") => v.as_bool().is_some(),
            Some("array") => v.as_arr().is_some(),
            _ => true,
        }
    };
    let empty = |k: &str| given.get(k).is_none_or(|v| matches!(v, Val::Null) || (v.as_str().is_some_and(|s| s.trim().is_empty()) && !matches!(k, "old" | "new" | "content")));
    let missing: Vec<&str> = needed.iter().copied().filter(|k| empty(k)).collect();
    let unknown: Vec<&String> = given.keys().filter(|k| !props.contains_key(*k)).collect();
    let wrong: Vec<&String> = given.iter().filter(|(k, v)| !matches!(v, Val::Null) && props.get(*k).is_some_and(|p| !fits(p, v))).map(|(k, _)| k).collect();
    if missing.is_empty() && unknown.is_empty() && wrong.is_empty() {
        return None;
    }
    let one = |(k, p): (&String, &Val)| {
        let kind = Some(choices(p)).filter(|c| !c.is_empty()).map_or_else(|| p.get_str("type").unwrap_or("any").to_string(), |c| format!("one of {}", c.join(", ")));
        format!("\"{}\" ({}{})", k, kind, if needed.contains(&k.as_str()) { ", needed" } else { "" })
    };
    let mut out = format!("Arguments of {}: {}.", name, props.iter().map(one).collect::<Vec<_>>().join(", "));
    let short = |k: &str| sanitize::clean(k).chars().take(30).collect::<String>().replace('\n', " ");
    let keys: Vec<&str> = props.keys().map(String::as_str).collect();
    for k in unknown.iter().take(NAMES) {
        let low = k.to_lowercase();
        let near = missing.iter().copied().find(|m| low.contains(m)).or_else(|| similar::get_close_matches(low.as_str(), &keys, 1, 0.5).first().copied());
        out += &format!(" There is no \"{}\"{}.", short(k), near.map_or(String::new(), |n| format!(": use \"{}\"", n)));
    }
    let list = |v: &[&str]| v.iter().map(|k| format!("\"{}\"", k)).collect::<Vec<_>>().join(", ");
    if !missing.is_empty() {
        out += &format!(" Missing: {}.", list(&missing));
    }
    if !wrong.is_empty() {
        out += &format!(" Of the wrong kind: {}.", list(&wrong.iter().map(|k| k.as_str()).collect::<Vec<_>>()));
    }
    Some(out)
}

/// Names of tools that are like this one, or part of it.
pub(crate) fn close_names<'a>(name: &str, all: &[&'a str]) -> Vec<&'a str> {
    let low = name.to_lowercase();
    let mut near: Vec<&str> = all.iter().copied().filter(|n| low.split(['_', '-', '.', ' ']).any(|w| w == *n)).collect();
    near.extend(similar::get_close_matches(low.as_str(), all, NAMES, 0.6).into_iter().filter(|n| !near.contains(n)).collect::<Vec<_>>());
    near.truncate(NAMES);
    near
}

/// For a command that the shell did not find. Only names of programs that are there.
fn no_command(error: &str) -> Option<String> {
    let line = error.lines().find(|l| l.ends_with(": command not found") && l.contains("line "))?;
    let name = line.strip_suffix(": command not found")?.rsplit(": ").next().filter(|n| n.len() > 1 && !n.contains(['/', ' ']))?;
    let mut all: Vec<String> = Vec::new();
    for dir in std::env::split_paths(&std::env::var_os("PATH")?) {
        all.extend(std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|e| e.file_name().into_string().ok()).filter(|n| n.len().abs_diff(name.len()) <= 2));
    }
    all.sort_unstable();
    all.dedup();
    let all: Vec<&str> = all.iter().map(String::as_str).collect();
    let runs = |n: &str| std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).any(|d| std::fs::metadata(d.join(n)).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0));
    let near: Vec<&str> = similar::get_close_matches(name, &all, NAMES, 0.75).into_iter().filter(|n| runs(n)).collect();
    (!near.is_empty()).then(|| format!("(programs with a similar name: {})", near.join(", ")))
}

/// `old` and `new` with the line ends of the file. Qwen sees no CRLF, so it cannot write one.
pub(super) fn with_line_ends(p: &Path, old: &str, new: &str) -> (String, String) {
    let text = std::fs::read_to_string(p).unwrap_or_default();
    let ends = text.matches("\r\n").count();
    if ends == 0 || ends != text.matches('\n').count() || old.contains("\r\n") {
        return (old.into(), new.into());
    }
    let crlf = |s: &str| s.replace("\r\n", "\n").replace('\n', "\r\n");
    (crlf(old), crlf(new))
}

/// Lines `from..to` (from 0), numbered as `read` does.
fn numbered(lines: &[&str], from: usize, to: usize) -> String {
    let to = to.min(lines.len());
    let end = to.min(from + LINES);
    let mut out: String = (from..end).map(|i| format!("{}\t{}{}\n", i + 1, lines[i].chars().take(LINE).collect::<String>(), if lines[i].chars().nth(LINE).is_some() { " [... line cut ...]" } else { "" })).collect();
    if end < to {
        out.push_str(&format!("[... up to line {}]\n", to));
    }
    out.trim_end_matches('\n').to_string()
}

/// `old` without the line numbers or tags of `read`, if every line has one.
fn without_numbers(old: &str) -> Option<String> {
    let bare = |l: &str| {
        let rest = l.trim_start_matches(' ').trim_start_matches(|c: char| c.is_ascii_digit());
        let digits = rest.len() < l.trim_start_matches(' ').len();
        let tagged = rest.strip_prefix(':').and_then(|r| r.get(..2).filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit())).and_then(|_| r[2..].strip_prefix('|')));
        rest.strip_prefix('\t').or(tagged).filter(|_| digits).map(str::to_string)
    };
    old.lines().map(|l| if l.trim().is_empty() { Some(String::new()) } else { bare(l) }).collect::<Option<Vec<_>>>().map(|l| l.join("\n")).filter(|b| !b.trim().is_empty())
}

/// "2 tabs", "8 spaces", "no space".
fn indent(line: &str) -> String {
    let lead: String = line.chars().take_while(|c| c.is_whitespace()).collect();
    let some = |c: char, name: &str| Some(lead.matches(c).count()).filter(|n| *n > 0).map(|n| format!("{} {}{}", n, name, if n == 1 { "" } else { "s" }));
    let parts: Vec<String> = [some('\t', "tab"), some(' ', "space")].into_iter().flatten().collect();
    if parts.is_empty() { "no space".into() } else { parts.join(" and ") }
}

/// Why `old` is not in the file, as far as it can be known, and the lines that come closest.
fn missing(text: &str, old: &str, new: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let bare = without_numbers(old);
    let numbers = "\"old\" has the line numbers of read in it: leave out the number and the tab before each line, also in \"new\".";
    if bare.as_ref().is_some_and(|b| text.contains(b.as_str())) {
        return numbers.into();
    }
    let note = bare.as_ref().map_or(String::new(), |_| format!("{} ", numbers));
    let old = bare.as_deref().unwrap_or(old);
    let want: Vec<&str> = old.trim_matches('\n').lines().collect();
    if want.iter().all(|l| l.trim().is_empty()) {
        return format!("{}\"old\" has only blank lines. Take lines with text.", note);
    }
    let n = want.len();
    let copy = |at: usize| format!("Take them exactly from here, without the number and the tab after it:\n{}", numbered(&lines, at, at + n));
    // the same after this change to every line
    let same = |f: &dyn Fn(&str) -> String| {
        let w: Vec<String> = want.iter().map(|l| f(l)).collect();
        let have: Vec<String> = lines.iter().map(|l| f(l)).collect();
        have.windows(n).position(|x| x == w)
    };
    if let Some(at) = same(&|l| l.split_whitespace().collect()) {
        return format!("{}{} {}", note, spaces(&lines[at..at + n], &want, at), copy(at));
    }
    if let Some(at) = same(&|l| l.split_whitespace().collect::<String>().to_lowercase()) {
        return format!("{}Only small and capital letters differ. {}", note, copy(at));
    }
    if new.trim().len() >= 8 && text.contains(new) {
        let at = text[..text.find(new).unwrap_or(0)].matches('\n').count();
        return format!("{}But the new text is there already, from line {} on. Perhaps this edit is done: read the file before you go on.", note, at + 1);
    }
    let (at, score) = nearest(&lines, &want);
    if score >= ALIKE {
        let differs = (0..n).find(|i| lines.get(at + i) != want.get(*i)).unwrap_or(0);
        let mine: String = want[differs].chars().take(LINE).collect();
        return format!("{}The nearest lines differ first in line {}, where you wrote: {}\n{}", note, at + differs + 1, mine.trim(), copy(at));
    }
    // a part of it, somewhere
    let longest = want.iter().filter(|l| l.trim().len() >= 8).filter_map(|l| Some((l.trim().len(), lines.iter().position(|x| x.trim() == l.trim())?))).max().map(|(_, i)| i);
    match longest {
        Some(i) if n > 1 => format!("{}Only one of these lines is in the file, and what stands around it is different:\n{}", note, numbered(&lines, i.saturating_sub(2), i + 3)),
        _ => format!("{}Nothing in this file ({} lines) is like it. Is it the right file? Look with grep, or read the file.", note, lines.len()),
    }
}

/// How two texts differ that are the same without their spaces.
fn spaces(have: &[&str], want: &[&str], at: usize) -> String {
    let Some(i) = (0..have.len()).find(|i| have[*i] != want[*i]) else {
        return "The lines are the same, only their ends differ (this file mixes CRLF and LF, or a line break is missing or too many). Edit one line at a time.".into();
    };
    let (h, w) = (indent(have[i]), indent(want[i]));
    if h != w {
        return format!("Only the spaces differ: line {} begins with {}, yours with {}.", at + i + 1, h, w);
    }
    if have[i].trim_end() == want[i].trim_end() {
        return format!("Only the spaces at the end of line {} differ.", at + i + 1);
    }
    let tab = if have[i].trim().contains('\t') != want[i].trim().contains('\t') { ", a tab against spaces" } else { "" };
    format!("Only the spaces inside line {} differ{}.", at + i + 1, tab)
}

/// Pairs of letters of a line, sorted; spaces do not count.
fn pairs(line: &str) -> Vec<(char, char)> {
    let c: Vec<char> = line.chars().filter(|c| !c.is_whitespace()).take(LINE).collect();
    let mut p: Vec<(char, char)> = c.windows(2).map(|w| (w[0], w[1])).collect();
    p.sort_unstable();
    p
}

/// How alike two lines are, from 0 to 1 (Dice).
fn alike(a: &[(char, char)], b: &[(char, char)]) -> f64 {
    let (mut i, mut j, mut both) = (0, 0, 0);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => (i, j, both) = (i + 1, j + 1, both + 1),
        }
    }
    if a.is_empty() && b.is_empty() { 1.0 } else { 2.0 * both as f64 / (a.len() + b.len()) as f64 }
}

/// Where the lines that are most like `want` begin, and how alike they are. Long lines count more than a bracket.
fn nearest(lines: &[&str], want: &[&str]) -> (usize, f64) {
    let want: Vec<_> = want.iter().take(WANTED).map(|l| pairs(l)).collect();
    let have: Vec<_> = lines.iter().take(COMPARED).map(|l| pairs(l)).collect();
    let all: f64 = want.iter().map(|w| w.len() as f64 + 1.0).sum();
    let score = |at: usize| want.iter().enumerate().filter_map(|(i, w)| Some(alike(w, have.get(at + i)?) * (w.len() as f64 + 1.0))).sum::<f64>() / all;
    (0..have.len()).map(|at| (at, score(at))).fold((0, 0.0), |best, x| if x.1 > best.1 { x } else { best })
}

/// Where the places are, with as many lines around each as make it the only one.
fn several(text: &str, old: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let long = old.trim_end_matches('\n').matches('\n').count() + 1;
    let mut starts: Vec<usize> = text.match_indices(old).take(1000).map(|(i, _)| text[..i].matches('\n').count()).collect();
    starts.dedup();
    let list = starts.iter().take(3 * PLACES).map(|s| (s + 1).to_string()).collect::<Vec<_>>().join(", ");
    let more = if starts.len() > 3 * PLACES { " and more" } else { "" };
    let head = format!("It is at line{} {}{}.", if starts.len() == 1 { "" } else { "s" }, list, more);
    if starts.len() == 1 {
        return format!("{} Take more of that line:\n{}", head, numbered(&lines, starts[0], starts[0] + long));
    }
    let around = |s: usize, up: usize, down: usize| (s.saturating_sub(up), (s + long + down).min(lines.len()));
    // by lines with text, and not because one place is at the end of the file
    let unique = |up: usize, down: usize| {
        let whole = starts.iter().all(|s| *s >= up && s + long + down <= lines.len());
        let mut seen: Vec<Vec<&str>> = starts.iter().map(|s| around(*s, up, down)).map(|(a, b)| lines[a..b].iter().map(|l| l.trim()).filter(|l| !l.is_empty()).collect()).collect();
        seen.sort_unstable();
        whole && seen.windows(2).all(|w| w[0] != w[1])
    };
    let found = (0..=8).find_map(|k| if unique(k, 0) { Some((k, 0)) } else { unique(0, k).then_some((0, k)) });
    let (up, down) = found.unwrap_or((2, 2));
    let what = match (found, up + down) {
        (None, _) => "Take more of the lines around the one you mean, until only one place fits.".to_string(),
        (_, 0) => "Take the whole line.".to_string(),
        (_, k) => format!("Put the {} line{} {} it into \"old\" and \"new\" too, then only one fits.", k, if k == 1 { "" } else { "s" }, if up > 0 { "above" } else { "below" }),
    };
    let places: Vec<String> = starts.iter().take(if up + down > 4 { 2 } else { PLACES }).map(|s| around(*s, up, down)).map(|(a, b)| numbered(&lines, a, b)).collect();
    format!("{} {}\n{}", head, what, places.join("\n--\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::tests::{call, tmpdir};
    use crate::json;
    use std::fs;
    use std::sync::atomic::AtomicBool;

    fn agent(d: &Path, errors: Errors) -> Agent {
        let mut a = Agent::new(d.to_path_buf());
        a.errors = errors;
        a
    }

    fn run(d: &Path, tool: &str, args: &str) -> String {
        agent(d, Errors::Hints).run(&call(tool, args), &AtomicBool::new(false)).1
    }

    /// The result of an edit of a file with this text.
    fn edit(text: &str, old: &str, new: &str) -> (String, String) {
        let d = tmpdir(&format!("hint-{:?}", std::thread::current().id()));
        fs::write(d.join("a.py"), text).unwrap();
        let args = format!(r#"{{"path":"a.py","old":{},"new":{}}}"#, json::escape_str(old), json::escape_str(new));
        let out = run(&d, "edit", &args);
        let after = fs::read_to_string(d.join("a.py")).unwrap();
        fs::remove_dir_all(d).unwrap();
        (out, after)
    }

    fn miss(text: &str, old: &str) -> String {
        let (out, after) = edit(text, old, "something quite new");
        assert!(out.starts_with("Error: old text not found in file\n") && after == text, "{}", out);
        out
    }

    #[test]
    fn a_miss_says_why_and_shows_the_lines() {
        let tabs = "def a():\n\tif x:\n\t\treturn 1\n";
        let out = miss(tabs, "    if x:\n        return 1");
        assert!(out.contains("line 2 begins with 1 tab, yours with 4 spaces") && out.ends_with("2\t\tif x:\n3\t\t\treturn 1"), "{}", out);
        let out = miss("a = 1  \nb = 2\n", "a = 1\nb = 2");
        assert!(out.contains("Only the spaces at the end of line 1 differ"), "{}", out);
        let out = miss("x =  f(a,\tb)\n", "x = f(a, b)");
        assert!(out.contains("spaces inside line 1 differ, a tab against spaces") && out.ends_with("1\tx =  f(a,\tb)"), "{}", out);
        let out = miss("LIMIT = Max(3)\n", "limit = max(3)");
        assert!(out.contains("Only small and capital letters differ") && out.ends_with("1\tLIMIT = Max(3)"), "{}", out);
    }

    #[test]
    fn line_numbers_that_were_copied_are_noticed() {
        let text = "one\ntwo words\nthree\n";
        for old in ["2\ttwo words\n3\tthree", "  2\ttwo words", "2:a3|two words\n3:00|three"] {
            let out = miss(text, old);
            assert!(out.contains("line numbers of read") && !out.contains("exactly from here"), "{}: {}", old, out);
        }
        assert!(without_numbers("12 apples").is_none() && without_numbers("a\n2\tb").is_none() && without_numbers("\tx").is_none());
        // both faults at once
        let out = miss("\tif x:\n", "1\t    if x:");
        assert!(out.contains("line numbers of read") && out.contains("begins with 1 tab"), "{}", out);
    }

    #[test]
    fn the_nearest_lines_are_shown() {
        let text = "import os\n\ndef total(items):\n    s = 0\n    for i in items:\n        s += i.price\n    return s\n\ndef other():\n    pass\n";
        let out = miss(text, "def total(items):\n    s = 0\n    for i in items:\n        s += i.cost\n    return s");
        assert!(out.contains("differ first in line 6, where you wrote: s += i.cost"), "{}", out);
        assert!(out.contains("6\t        s += i.price\n7\t    return s") && !out.contains("def other"), "{}", out);
        assert!(miss(text, "SELECT name FROM users WHERE id = 7").contains("Nothing in this file (10 lines) is like it"));
        let out = miss(text, "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzz\n    for i in items:\nqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq");
        assert!(out.contains("Only one of these lines") && out.contains("5\t    for i in items:"), "{}", out);
        assert!(miss("", "abc").contains("0 lines") && miss("a\nb\n", "\n\n\n").contains("only blank lines"));
        // long files and lines stay short
        let big = format!("{}\n", "word ".repeat(400)).repeat(3000);
        let out = miss(&big, &"word ".repeat(300).replace("word word word", "word wird"));
        assert!(out.len() < 6000, "{}", out.len());
    }

    #[test]
    fn an_edit_that_is_done_is_named() {
        let (out, _) = edit("a = 1\ntotal = compute(b)\n", "total = 0", "total = compute(b)");
        assert!(out.contains("the new text is there already, from line 2"), "{}", out);
    }

    #[test]
    fn several_places_are_told_apart() {
        let text = "class A:\n    def area(self):\n        return self.w\n\nclass B:\n    def area(self):\n        return self.w\n";
        let (out, after) = edit(text, "        return self.w", "x");
        assert!(out.contains("found 2 times") && out.contains("at lines 3, 7.") && out.contains("Put the 2 lines above it") && after == text, "{}", out);
        assert!(out.contains("1\tclass A:\n2\t    def area(self):\n3\t        return self.w\n--\n5\tclass B:"), "{}", out);
        assert!(edit("a\nx\nb\nx\nc\n", "x", "y").0.contains("1 line above"));
        assert!(edit("x x\n", "x", "y").0.contains("Take more of that line"));
        assert!(edit(&"same\n".repeat(60), "same\nsame", "y").0.contains("until only one place fits"));
        // what the hint shows is enough
        let (out, after) = edit(text, "class B:\n    def area(self):\n        return self.w", "x");
        assert!(out.starts_with("Edited") && after.ends_with("\nx\n"), "{}", out);
    }

    #[test]
    fn crlf_files_can_be_edited_and_keep_their_line_ends() {
        let (out, after) = edit("[net]\r\nport=80\r\n\r\n", "[net]\nport=80", "[net]\nport=90\nx=1");
        assert!(out.starts_with("Edited") && after == "[net]\r\nport=90\r\nx=1\r\n\r\n", "{:?}", after);
        assert_eq!(edit("a\r\nb\r\n", "b", "c\nd").1, "a\r\nc\r\nd\r\n", "no mix of line ends");
        // where both kinds are in the file, nothing is guessed
        let out = miss("a one\r\nb two\r\nc\n", "a one\nb two");
        assert!(out.contains("mixes CRLF and LF"), "{}", out);
        assert!(edit("a\r\nb\r\nx\r\na\r\nb\r\n", "a\nb", "c").0.contains("at lines 1, 4"));
    }

    #[test]
    fn nothing_of_a_private_file_is_shown() {
        let d = tmpdir("hint-private");
        fs::write(d.join(".env"), "TOKEN=abcdefgh\nTOKEN=abcdefgh\n\tKEY=secretword\n").unwrap();
        std::os::unix::fs::symlink(d.join(".env"), d.join("notes.txt")).unwrap();
        for path in [".env", "notes.txt"] {
            for old in ["token=abcdefgh", "TOKEN=abcdefgh", "    KEY=secretword", "KEY=secretwort", "9\tTOKEN=abcdefgh"] {
                let out = run(&d, "edit", &format!(r#"{{"path":"{}","old":{},"new":"x"}}"#, path, json::escape_str(old)));
                assert!(out.starts_with("Error") && out.contains("none of its lines are shown") && !out.contains("abcdefgh") && !out.contains("secretword"), "{} {}: {}", path, old, out);
            }
        }
        // private names are not offered, and near a private place nothing is
        fs::write(d.join("server.pem"), "x").unwrap();
        fs::create_dir_all(d.join(".ssh")).unwrap();
        fs::write(d.join(".ssh/hosts.txt"), "x").unwrap();
        let out = run(&d, "read", r#"{"path":"server.pen"}"#);
        assert!(out.contains("notes.txt") && !out.contains("server.pem") && !out.contains(".env") && !out.contains(".ssh"), "{}", out);
        for path in ["server2.pem", ".ssh/host.txt", "hosts.txt"] {
            let out = run(&d, "read", &format!(r#"{{"path":"{}"}}"#, path));
            assert!(!out.contains("server.pem") && !out.contains(".ssh/hosts.txt"), "{}: {}", path, out);
        }
    }

    #[test]
    fn a_wrong_path_gets_near_names() {
        let d = tmpdir("hint-path");
        for f in ["src/util/parser.py", "src/main.py", "README.md", "node_modules/parser.py"] {
            fs::create_dir_all(d.join(f).parent().unwrap()).unwrap();
            fs::write(d.join(f), "x\n").unwrap();
        }
        fs::create_dir(d.join("void")).unwrap();
        let near = |tool: &str, args: &str| {
            let out = run(&d, tool, args);
            assert!(out.starts_with("Error"), "{}", out);
            out.lines().last().unwrap().to_string()
        };
        assert_eq!(near("read", r#"{"path":"src/parser.py"}"#), "Nearest that exist: src/util/parser.py");
        assert_eq!(near("read", r#"{"path":"lib/deep/parser.py"}"#), "Nearest that exist: src/util/parser.py");
        assert_eq!(near("edit", r#"{"path":"readme.md","old":"x","new":"y"}"#), "Nearest that exist: README.md");
        assert_eq!(near("symbols", r#"{"path":"src/mian.py"}"#), "Nearest that exist: src/main.py");
        assert_eq!(near("grep", r#"{"pattern":"x","path":"source"}"#), "In the folder .: README.md, node_modules/, src/, void/");
        assert_eq!(near("read", r#"{"path":"void/a"}"#), "The folder void is empty.");
        assert_eq!(near("read", &format!(r#"{{"path":"{}/src/maim.py"}}"#, d.display())), format!("Nearest that exist: {}/src/main.py", d.display()));
        // a new file is no mistake
        assert!(run(&d, "write", r#"{"path":"src/mian.py","content":"x"}"#).starts_with("Wrote"));
    }

    #[test]
    fn wrong_arguments_get_the_right_ones() {
        let d = tmpdir("hint-args");
        let out = run(&d, "edit", r#"{"path":"a","old_string":"x","new_string":"y"}"#);
        assert!(out.starts_with("Error: edit needs \"old\" and \"new\"\nArguments of edit: \"new\" (string, needed), \"old\" (string, needed), \"path\" (string, needed)."), "{}", out);
        assert!(out.contains("There is no \"old_string\": use \"old\".") && out.contains("Missing: \"old\", \"new\"."), "{}", out);
        assert!(run(&d, "read", r#"{"file":"a"}"#).contains("Arguments of read: \"limit\" (integer)"));
        assert!(run(&d, "bash", r#"{"cmd":"ls"}"#).starts_with("Error: bash needs"));
        assert!(run(&d, "grep", r#"{"regex":"a"}"#).contains("\"pattern\" (string, needed)"));
        assert!(!run(&d, "symbols", r#"[1]"#).is_empty(), "no crash");
        fs::write(d.join("a"), "x\n").unwrap();
        let out = run(&d, "read", r#"{"path":"a","ocr":"fast"}"#);
        assert!(out.contains("\"ocr\" (one of text, careful, picture)") && out.contains("Of the wrong kind: \"ocr\"."), "{}", out);
        assert!(run(&d, "crop_image", r#"{"path":"a"}"#).contains("Missing: \"box\"."));
        assert!(run(&d, "pty_send", r#"{"id":"one"}"#).contains("Of the wrong kind: \"id\"."));
        // a call with the right arguments that fails for another reason
        assert!(!run(&d, "read", r#"{"path":"b"}"#).contains("Arguments of"));
    }

    #[test]
    fn a_command_that_is_not_there_gets_similar_ones() {
        let d = tmpdir("hint-bash");
        let out = run(&d, "bash", r#"{"command":"sleeep 1"}"#);
        assert!(out.contains("[exit code 127] (programs with a similar name: ") && out.contains("sleep"), "{}", out);
        let out = run(&d, "bash", r#"{"command":"qqzzqqzzqq"}"#);
        assert!(out.ends_with("[exit code 127]"), "{}", out);
        assert_eq!(run(&d, "bash", r#"{"command":"echo sleeep: command not found; exit 1"}"#).lines().last(), Some("[exit code 1]"));
    }

    #[test]
    fn the_short_way_is_as_before() {
        assert!(Errors::parse(None) == Errors::Hints && Errors::parse(Some(" Short ")) == Errors::Short && Errors::parse(Some("rewrite")) == Errors::Rewrite && Errors::parse(Some("x")) == Errors::Hints);
        let d = tmpdir("hint-short");
        fs::write(d.join("a"), "\tx\r\ny\r\n").unwrap();
        let mut a = agent(&d, Errors::Short);
        for (tool, args, want) in [
            ("edit", r#"{"path":"a","old":"x\ny","new":"z"}"#, "Error: old text not found in file".to_string()),
            ("edit", r#"{"path":"a"}"#, "Error: edit needs \"old\" and \"new\"".into()),
            ("read", "{}", "Error: read needs a \"path\"".into()),
            ("read", r#"{"path":"b"}"#, format!("Error: {}: No such file or directory (os error 2)", d.join("b").display())),
        ] {
            assert_eq!(a.run(&call(tool, args), &AtomicBool::new(false)).1, want);
        }
    }
}
