//! The tool `symbols`: which functions, types and methods a source file or a folder has, and the lines of one of them.
//! It reads much less than `read` does for the same question. For a large folder it is a map (`map.rs`): the files that
//! matter most for the question. What was found in a file is kept until the file changes.

mod cache;
mod items;
mod map;
#[cfg(test)]
mod tests;

use super::file_tools::{read_file, PdfTexts};
use super::{hashline, private, Agent};
use crate::files::SKIP;
use crate::syntax;
use crate::{pdf, sanitize};
use ignore::WalkBuilder;
use tree_sitter::Language;
use items::{Item, Kind};
use map::words::{self, Counts};
pub(super) use map::{wanted as map_wanted, Focus};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Bytes of an answer, about 5000 tokens.
const OUT_MAX: usize = 16_000;
/// Source files of one call, and files and folders looked at to find them.
const FILES_MAX: usize = 2000;
const WALK_MAX: usize = 300_000;
const DEPTH_MAX: usize = 40;
/// Bytes for the items of all files.
const SIZE_MAX: usize = 64 << 20;
const FILE_MAX: u64 = 2 * 1024 * 1024;
const FILE_TIME: Duration = Duration::from_secs(5);
const TIME: Duration = Duration::from_secs(20);
/// Matches that are listed, and names that are offered for one that is not there.
const MATCHES: usize = 40;
const CLOSEST: usize = 6;
/// Names that are compared for that.
const NAMES: usize = 20_000;

/// The tool with the map. This text is the same in every question of a chat, whatever changes in the project.
pub(super) const WITH_MAP: &str = r#"{"type":"function","function":{"name":"symbols","description":"What is in source code (Rust, Python, C, C++, JavaScript, TypeScript). For a file: its functions, types and methods with their first and last line. With symbol: the lines of that one, as read gives them. For a folder with about: a map of the project, the files that matter most for it first, with their definitions, also files that are only connected to those. Call it once with about before you search a project that you do not know, or to find what else a change touches; use it before you read a long source file.","parameters":{"type":"object","properties":{"path":{"type":"string","description":"file or folder; default: the working directory"},"symbol":{"type":"string","description":"name of a function or type, or Type::method or Class.method"},"about":{"type":"string","description":"only for a folder: the task in a few words, with names from the code if you know some"}}}}}"#;

/// The files `symbols` opens, as a pattern for ripgrep.
pub(super) fn pattern() -> String {
    format!("*.{{{}}}", syntax::ENDINGS.join(","))
}

struct File {
    /// As Qwen named it.
    shown: String,
    full: PathBuf,
    /// Between a type and its method: `::` or `.`
    dot: &'static str,
    parsed: Arc<Parsed>,
}

/// What a file holds, wherever it is asked for from.
struct Parsed {
    lines: usize,
    items: Vec<Item>,
    /// Names in the code, and all words, with how often each is there.
    uses: Counts,
    words: Counts,
    /// Bytes of all this.
    size: usize,
    broken: bool,
}

impl Deref for File {
    type Target = Parsed;
    fn deref(&self) -> &Parsed {
        &self.parsed
    }
}

/// What a call looked at, and remarks on what it left out.
#[derive(Default)]
struct Looked {
    files: Vec<File>,
    notes: Vec<String>,
}

impl Agent {
    pub(super) fn symbols(&self, path: &str, symbol: Option<&str>, about: Option<&str>, cancel: &AtomicBool) -> Result<String, String> {
        let path = Some(path.trim_end_matches('/')).filter(|p| !p.is_empty()).unwrap_or(path); // "/" stays
        let base = self.path(path);
        let meta = std::fs::metadata(&base).map_err(|e| format!("{}: {}", base.display(), e))?;
        let looked = if meta.is_dir() {
            folder(&base, path, cancel)?
        } else {
            Looked { files: vec![file(&base, path.to_string(), Instant::now() + FILE_TIME, cancel)?], notes: Vec::new() }
        };
        let mut out = match symbol.map(str::trim).filter(|s| !s.is_empty()) {
            None if looked.files.is_empty() => format!("No source files here that symbols can read ({}).\n", syntax::ENDINGS.join(", ")),
            None => match self.map.filter(|_| meta.is_dir() && (about.is_some() || too_long(&looked.files))) {
                Some(tokens) => map::draw(&looked.files, about, &self.focus, tokens),
                None => outline(&looked.files, !meta.is_dir()),
            },
            Some(s) => self.one(&looked, s, meta.is_dir(), cancel)?,
        };
        looked.notes.iter().for_each(|n| out.push_str(&format!("[{}]\n", n)));
        Ok(out)
    }

    /// The lines of one symbol, as `read` gives them, so `edit` takes them as well.
    fn one(&self, looked: &Looked, name: &str, many: bool, cancel: &AtomicBool) -> Result<String, String> {
        let (found, parts) = find(&looked.files, name);
        let Some((f, i)) = found.first().copied() else { return Err(missing(looked, name)) };
        let place = |f: &File, i: &Item| if many { format!("{}:{}", f.shown, range(i)) } else { range(i) };
        if found.len() > 1 {
            let list: String = found.iter().take(MATCHES).map(|(f, i)| format!("{} {}  {}\n", place(f, i), i.path.join(f.dot), i.sig)).collect();
            let more = if found.len() > MATCHES { format!("{} more; ", found.len() - MATCHES) } else { String::new() };
            return Ok(sanitize::clean(&format!("{} places have this name:\n{}[{}name one as Type{}method, or use read with offset and limit]\n", found.len(), list, more, f.dot)));
        }
        let (from, n) = (Some(i.lines.0 as u64), Some((i.lines.1 + 1 - i.lines.0) as u64));
        let tagged = if self.hashline { hashline::read(&f.full, from, n) } else { None };
        let mut out = match tagged {
            Some(t) => t,
            None => read_file(&f.full, from, n, cancel, &mut PdfTexts::default())?,
        };
        if out.contains("\n[... cut; use offset/limit ...]\n") {
            out.push_str(&format!("[it ends at line {}: go on with read]\n", i.lines.1));
        }
        if !parts.is_empty() {
            let list: Vec<String> = parts.iter().take(CLOSEST).map(|(f, i)| format!("{} {}", place(f, i), i.sig)).collect();
            out.push_str(&sanitize::clean(&format!("[more of it: {}]\n", list.join("; "))));
        }
        Ok(if many { format!("{}\n{}", f.shown, out) } else { out })
    }
}

/// All source files below `base` that git does not ignore. Links are not followed and private files not opened, whoever asks.
fn folder(base: &Path, shown: &str, cancel: &AtomicBool) -> Result<Looked, String> {
    let base = base.canonicalize().map_err(|e| format!("{}: {}", base.display(), e))?;
    let private = private::below(&base);
    let until = Instant::now() + TIME;
    let mut looked = Looked::default();
    let (mut seen, mut size, mut left) = (0, 0, Vec::new());
    // the same files as grep: hidden ones too, and .gitignore counts in a repository
    let walk = WalkBuilder::new(&base)
        .hidden(false)
        .max_depth(Some(DEPTH_MAX))
        .sort_by_file_name(|a, b| a.cmp(b))
        .filter_entry(move |e| e.depth() == 0 || !(SKIP.iter().any(|s| e.file_name() == *s) || private(e.path(), e.file_type().is_some_and(|t| t.is_dir()))))
        .build();
    for e in walk {
        seen += 1;
        if cancel.load(Ordering::SeqCst) {
            return Err("stopped by user".into());
        }
        if looked.files.len() == FILES_MAX || seen > WALK_MAX || size > SIZE_MAX || Instant::now() > until {
            looked.notes.push(format!("not every file was read, only the first {}: give the path of a smaller folder", looked.files.len()));
            break;
        }
        let Some(e) = e.ok().filter(|e| e.file_type().is_some_and(|t| t.is_file()) && syntax::language(&e.path().to_string_lossy()).is_some()) else { continue };
        let rel = e.path().strip_prefix(&base).unwrap_or(e.path());
        let name = Path::new(shown).join(rel).to_string_lossy().replace('\n', " ");
        match file(e.path(), name.clone(), until.min(Instant::now() + FILE_TIME), cancel) {
            Ok(f) => {
                size += f.size;
                looked.files.push(f);
            }
            Err(_) if cancel.load(Ordering::SeqCst) => return Err("stopped by user".into()),
            Err(_) => left.push(name),
        }
    }
    if !left.is_empty() {
        let more = if left.len() > CLOSEST { format!(" and {} more", left.len() - CLOSEST) } else { String::new() };
        looked.notes.push(format!("not read, too large or not possible: {}{}", left[..left.len().min(CLOSEST)].join(", "), more));
    }
    Ok(looked)
}

fn file(full: &Path, shown: String, until: Instant, cancel: &AtomicBool) -> Result<File, String> {
    let err = |e: std::io::Error| format!("{}: {}", full.display(), e);
    let meta = std::fs::metadata(full).map_err(err)?;
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", full.display()));
    }
    let path = full.to_string_lossy();
    let dot = |l: &Language| if ["rust", "c", "c++"].iter().any(|n| syntax::language(n).as_ref() == Some(l)) { "::" } else { "." };
    let stamp = cache::stamp(&meta);
    if let (Some(l), Some(parsed)) = (syntax::language(&path), cache::get(full, stamp)) {
        return Ok(File { shown, full: full.into(), dot: dot(&l), parsed });
    }
    let small = meta.len() <= FILE_MAX;
    // a script without an ending says on its first line what it is
    let script = |src: &[u8]| {
        let first = String::from_utf8_lossy(&src[..src.len().min(100)]).lines().next().unwrap_or("").to_string();
        ["python", "node"].into_iter().find(|n| first.starts_with("#!") && first.contains(n)).and_then(syntax::language)
    };
    if !small && syntax::language(&path).is_some() {
        return Err(format!("{} is too large for symbols ({} MB); use grep, and read with offset and limit", shown, meta.len() >> 20));
    }
    let src = if small { std::fs::read(full).map_err(err)? } else { Vec::new() };
    let Some(lang) = syntax::language(&path).or_else(|| script(&src)).filter(|_| !src.starts_with(pdf::MAGIC)) else {
        return Err(format!("symbols knows only Rust, Python, C, C++, JavaScript and TypeScript; use grep and read for {}", shown));
    };
    let lines = src.split_inclusive(|b| *b == b'\n').count();
    let words = words::count(&src);
    let Some(items) = items::items(src, &lang, until, cancel) else {
        return Err(if cancel.load(Ordering::SeqCst) { "stopped by user".into() } else { format!("{} takes too much time or memory for symbols; use grep, and read with offset and limit", shown) });
    };
    let parsed = Arc::new(Parsed { lines, size: items.size + (items.uses.len() + words.len()) * size_of::<(u64, u32)>(), items: items.list, uses: items.uses, words, broken: items.broken });
    cache::put(full, stamp, &parsed);
    Ok(File { shown, full: full.into(), dot: dot(&lang), parsed })
}

fn range(i: &Item) -> String {
    if i.lines.0 == i.lines.1 { i.lines.0.to_string() } else { format!("{}-{}", i.lines.0, i.lines.1) }
}

/// Bytes kept free on each line for `(+12 inside)`.
const NOTE: usize = 16;

fn line(i: &Item, deep: usize, folded: usize) -> String {
    let more = if folded > 0 { format!(" (+{} inside)", folded) } else { String::new() };
    format!("{}{} {}{}\n", "  ".repeat(deep), range(i), i.sig, more)
}

/// Adds an item and as much of what is in it as there is room for. Returns how many did not fit.
fn put(out: &mut String, i: &Item, deep: usize, room: &mut usize) -> usize {
    let (mut inside, mut folded, mut cut, mut deeper) = (String::new(), 0, 0, 0);
    for x in &i.inner {
        let need = line(x, deep + 1, 0).len() + NOTE;
        if !x.shown {
            folded += x.count();
        } else if cut + deeper > 0 || need > *room {
            cut += x.count();
        } else {
            *room -= need;
            deeper += put(&mut inside, x, deep + 1, room);
        }
    }
    out.push_str(&line(i, deep, folded + cut));
    out.push_str(&inside);
    cut + deeper
}

fn head(f: &File) -> String {
    format!("{} ({} lines{})\n", f.shown, f.lines, if f.broken { ", with syntax errors: some may be missing" } else { "" })
}

/// Bytes of the outline without methods.
fn least(files: &[File]) -> usize {
    let shown = |f: &File| f.items.iter().filter(|i| i.shown).map(|i| line(i, 1, 0).len() + NOTE).sum::<usize>();
    files.iter().map(|f| head(f).len() + NOTE + shown(f)).sum()
}

fn too_long(files: &[File]) -> bool {
    least(files) > OUT_MAX
}

/// The list of a file or a folder. First come the outer items; methods fill what room is left.
fn outline(files: &[File], one: bool) -> String {
    let size = least(files);
    if size > OUT_MAX && !one {
        return sanitize::clean(&names(files));
    }
    let (mut out, mut room, mut cut, mut next) = (String::new(), OUT_MAX.saturating_sub(size), 0, None);
    for f in files {
        out.push_str(&head(f));
        for i in f.items.iter().filter(|i| i.shown) {
            if out.len() > OUT_MAX {
                next = next.or(Some(i.lines.0));
                cut += i.count();
            } else {
                cut += put(&mut out, i, 1, &mut room);
            }
        }
        let hidden = f.items.iter().filter(|i| !i.shown).count();
        if hidden > 0 {
            out.push_str(&format!("  +{} #define\n", hidden));
        } else if f.items.is_empty() && one {
            out.push_str("No functions or types found.\n");
        }
    }
    if cut > 0 {
        let from = next.map_or(String::new(), |l| format!(", all from line {} on among them", l));
        out.push_str(&format!("[{} left out here{}: {}]\n", cut, from, if one { "give the name of one as symbol, or look for it with grep" } else { "give the path of one file" }));
    }
    sanitize::clean(&out)
}

/// Too much for signatures: one line for each file, with the names in it.
fn names(files: &[File]) -> String {
    let each = (OUT_MAX / files.len().max(1)).clamp(100, 1000);
    let mut out = String::new();
    let mut left = 0;
    for f in files {
        let mut row = format!("{} ({} lines):", f.shown, f.lines);
        let mut names: Vec<&str> = Vec::new();
        for i in f.items.iter().filter(|i| i.shown && i.kind != Kind::Part) {
            names.extend(i.path.last().map(String::as_str).filter(|n| !names.contains(n)));
        }
        let mut n = 0;
        while n < names.len() && row.len() + names[n].len() < each {
            row.push_str(&format!(" {}", names[n]));
            n += 1;
        }
        if n < names.len() {
            row.push_str(&format!(" +{}", names.len() - n));
        }
        if left > 0 || out.len() + row.len() > OUT_MAX {
            left += 1;
        } else {
            out.push_str(&row);
            out.push('\n');
        }
    }
    let more = if left > 0 { format!("{} more files left out, and of the others ", left) } else { String::new() };
    out + &format!("[{}only the names: too much for one answer. Give the path of one file or of a smaller folder]\n", more)
}

type Found<'a> = Vec<(&'a File, &'a Item)>;

fn all(files: &[File]) -> Found<'_> {
    fn add<'a>(f: &'a File, items: &'a [Item], out: &mut Found<'a>) {
        for i in items {
            out.push((f, i));
            add(f, &i.inner, out);
        }
    }
    let mut out = Vec::new();
    files.iter().for_each(|f| add(f, &f.items, &mut out));
    out
}

/// The parts of a name as Qwen gives it: `Agent::run`, `Agent.run`, `pub fn run(&self)`, `Vec<T>`.
fn wanted(name: &str) -> Vec<String> {
    let head = name.split(['(', '{']).next().unwrap_or("");
    let word = items::segments(head).join("::");
    word.split_whitespace().last().unwrap_or("").split(['.', ':', '#']).filter(|s| !s.is_empty()).map(str::to_string).collect()
}

/// What has this name, and further parts (`impl`) of a type that was found.
fn find<'a>(files: &'a [File], name: &str) -> (Found<'a>, Found<'a>) {
    let want = wanted(name);
    let fits = |i: &Item| {
        let last = i.path.last().is_some_and(|l| l == name) || (want.len() == 1 && i.also.as_ref() == want.first());
        last || (!want.is_empty() && i.path.ends_with(&want))
    };
    let mut hits: Found = all(files).into_iter().filter(|(_, i)| fits(i)).collect();
    if name.starts_with("impl") && name[4..].starts_with([' ', '<']) {
        hits.retain(|(_, i)| i.kind == Kind::Part);
        let exact: Found = hits.iter().filter(|(_, i)| i.sig == name).copied().collect();
        return (if exact.is_empty() { hits } else { exact }, Vec::new());
    }
    // where a function is defined counts, not where it is only announced
    let defs: Vec<&[String]> = hits.iter().filter(|(_, i)| i.kind == Kind::Def).map(|(_, i)| &i.path[..]).collect();
    hits.retain(|(_, i)| i.kind != Kind::Declared || !defs.contains(&&i.path[..]));
    // the class and not its constructors, which have the same name in C++
    let own = |i: &Item| i.path.len() > 1 && i.path[i.path.len() - 2..].iter().all(|p| Some(p) == want.last());
    if want.len() == 1 && hits.iter().any(|(_, i)| !own(i)) {
        hits.retain(|(_, i)| !own(i));
    }
    let (parts, whole): (Found, Found) = hits.into_iter().partition(|(_, i)| i.kind == Kind::Part);
    if whole.is_empty() { (parts, Vec::new()) } else { (whole, parts) }
}

fn missing(looked: &Looked, name: &str) -> String {
    let want = wanted(name).pop().unwrap_or_default().to_lowercase();
    let items: Vec<(String, String)> =
        all(&looked.files).iter().filter(|(_, i)| i.kind != Kind::Part).take(NAMES).filter_map(|(f, i)| Some((i.path.last()?.to_lowercase(), i.path.join(f.dot)))).collect();
    let near = |n: &str| want.len() > 2 && n.len() > 2 && (n.contains(&want) || want.contains(n));
    let mut close: Vec<&str> = items.iter().filter(|(n, _)| *n == want || near(n)).map(|(_, full)| full.as_str()).collect();
    let mut lows: Vec<&str> = items.iter().map(|(n, _)| n.as_str()).collect();
    lows.sort_unstable();
    lows.dedup();
    for n in similar::get_close_matches(want.as_str(), &lows, CLOSEST, 0.6) {
        close.extend(items.iter().filter(|(l, _)| l == n).map(|(_, full)| full.as_str()));
    }
    let mut seen = Vec::new();
    close.into_iter().for_each(|c| if !seen.contains(&c) { seen.push(c) });
    seen.truncate(CLOSEST);
    let hint = if seen.is_empty() { "without \"symbol\" you get the list of what is there".to_string() } else { format!("closest: {}", seen.join(", ")) };
    let notes: String = looked.notes.iter().map(|n| format!("\n[{}]", n)).collect();
    sanitize::clean(&format!("no symbol \"{}\" found; {}{}", name.chars().take(80).collect::<String>(), hint, notes))
}
