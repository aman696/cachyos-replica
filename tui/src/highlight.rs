//! Colours of source code: which piece of a text is a key word, a string, a comment and so on. The terminal
//! (`markdown.rs`, `ui/view.rs`) and the page (`gui/code.rs`) only decide what each kind looks like.
//!
//! The code comes from Qwen, files or the web and is often cut off in the middle. The parser takes any text; what costs it
//! too much stays plain.

mod diff;

pub use diff::{diff, Row};

use crate::syntax::limited;
use std::ops::{ControlFlow, Range};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};
use tree_sitter::{Language, ParseOptions, Parser, Query, QueryCursor, QueryCursorOptions, StreamingIterator};

/// Bytes of a text that gets colours: about 700 lines. The memory of a parser grows with this, too.
const MAX_CODE: usize = 30_000;
/// Time for one text. The parsers are ten times slower in a debug build, and tests run beside each other.
const TIME: Duration = Duration::from_millis(if cfg!(debug_assertions) { 1500 } else { 150 });
/// Bytes of code whose colours are kept, and how many texts.
const KEPT: usize = 2 << 20;
const KEPT_TEXTS: usize = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Keyword,
    Text,
    Number,
    Comment,
    Function,
    Type,
    Constant,
    Property,
    Attribute,
}

pub type Piece = (Range<usize>, Kind);

/// What a name in the queries of the grammars means. `Some(None)`: no colour, whatever is around it. None: no matter.
fn kind(name: &str) -> Option<Option<Kind>> {
    Some(match name.split('.').next().unwrap_or("") {
        "keyword" => Some(Kind::Keyword),
        "string" => Some(Kind::Text),
        "number" => Some(Kind::Number),
        "comment" => Some(Kind::Comment),
        "function" => Some(Kind::Function),
        "type" | "constructor" | "tag" => Some(Kind::Type),
        "constant" | "escape" => Some(Kind::Constant),
        "variable" if name == "variable.builtin" => Some(Kind::Constant),
        "property" => Some(Kind::Property),
        "attribute" | "label" => Some(Kind::Attribute),
        // code inside a string is no string
        "embedded" => None,
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Rust,
    Python,
    C,
    Cpp,
    JavaScript,
    TypeScript,
    Tsx,
}

/// By the name after a code fence or the ending of a file. None: such code stays plain.
pub fn language(name: &str) -> Option<Lang> {
    Some(match name.to_ascii_lowercase().as_str() {
        "rust" | "rs" => Lang::Rust,
        "python" | "python3" | "py" | "pyi" => Lang::Python,
        "c" | "h" => Lang::C,
        "cpp" | "c++" | "cc" | "cxx" | "hpp" | "hh" | "h++" | "ino" | "arduino" => Lang::Cpp,
        "javascript" | "js" | "jsx" | "mjs" | "cjs" => Lang::JavaScript,
        "typescript" | "ts" | "mts" | "cts" => Lang::TypeScript,
        "tsx" => Lang::Tsx,
        _ => return None,
    })
}

/// Numbers and constants, which the query of the grammar takes for constants and types.
const RUST_MORE: &str = "[(integer_literal) (float_literal)] @number ((identifier) @constant (#match? @constant \"^[A-Z][A-Z0-9_]+$\"))";

struct Grammar {
    language: Language,
    query: Query,
    /// For each name in the query.
    kinds: Vec<Option<Kind>>,
}

/// Made at the first use: that takes some milliseconds.
fn grammar(lang: Lang) -> Option<&'static Grammar> {
    static MADE: [OnceLock<Option<Grammar>>; 7] = [const { OnceLock::new() }; 7];
    MADE[lang as usize].get_or_init(|| make(lang)).as_ref()
}

fn make(lang: Lang) -> Option<Grammar> {
    use {tree_sitter_c as c, tree_sitter_cpp as cpp, tree_sitter_javascript as js, tree_sitter_python as python, tree_sitter_rust as rust, tree_sitter_typescript as ts};
    // of several patterns for the same word the last one counts
    let (language, queries): (Language, &[&str]) = match lang {
        Lang::Rust => (rust::LANGUAGE.into(), &[rust::HIGHLIGHTS_QUERY, RUST_MORE]),
        Lang::Python => (python::LANGUAGE.into(), &[python::HIGHLIGHTS_QUERY]),
        Lang::C => (c::LANGUAGE.into(), &[c::HIGHLIGHT_QUERY]),
        Lang::Cpp => (cpp::LANGUAGE.into(), &[c::HIGHLIGHT_QUERY, cpp::HIGHLIGHT_QUERY]),
        Lang::JavaScript => (js::LANGUAGE.into(), &[js::HIGHLIGHT_QUERY, js::JSX_HIGHLIGHT_QUERY]),
        Lang::TypeScript => (ts::LANGUAGE_TYPESCRIPT.into(), &[js::HIGHLIGHT_QUERY, ts::HIGHLIGHTS_QUERY]),
        Lang::Tsx => (ts::LANGUAGE_TSX.into(), &[js::HIGHLIGHT_QUERY, js::JSX_HIGHLIGHT_QUERY, ts::HIGHLIGHTS_QUERY]),
    };
    let mut query = Query::new(&language, &queries.join("\n")).ok()?;
    let names: Vec<String> = query.capture_names().iter().map(|n| n.to_string()).collect();
    // brackets, operators and most names: it is quicker not to look for them
    for name in names.iter().filter(|n| kind(n).is_none()) {
        query.disable_capture(name);
    }
    Some(Grammar { language, query, kinds: names.iter().map(|n| kind(n).flatten()).collect() })
}

/// The coloured pieces of a text, in order and apart from each other. None: it takes too long or too much memory.
fn parse(g: &'static Grammar, text: &str, time: Duration) -> Option<Vec<Piece>> {
    let owned = text.to_string();
    limited(text.len(), Instant::now() + time, &AtomicBool::new(false), move |stop| search(g, &owned, stop))?
}

/// `tree-sitter-highlight` does the same, but looks at the flag only between two finds: 60 KB of open brackets, in which
/// there is nothing to find, took it 20 seconds.
fn search(g: &Grammar, text: &str, stop: &AtomicBool) -> Option<Vec<Piece>> {
    let late = || if stop.load(Ordering::Relaxed) { ControlFlow::Break(()) } else { ControlFlow::Continue(()) };
    let mut parser = Parser::new();
    parser.set_language(&g.language).ok()?;
    let bytes = text.as_bytes();
    let tree = parser.parse_with_options(&mut |i, _| bytes.get(i..).unwrap_or(&[]), None, Some(ParseOptions::new().progress_callback(&mut |_| late())))?;

    let mut cursor = QueryCursor::new();
    let mut clock = |_: &_| late();
    let mut found = cursor.captures_with_options(&g.query, tree.root_node(), bytes, QueryCursorOptions::new().progress_callback(&mut clock));
    let mut out = Pieces::default();
    // of several patterns for one node the last one counts
    let mut last = None;
    while let Some((m, i)) = found.next() {
        let c = m.captures()[*i];
        let kind = g.kinds[c.index as usize];
        match &mut last {
            Some((id, _, k)) if *id == c.node.id() => *k = kind,
            _ => {
                if let Some((_, range, kind)) = last.replace((c.node.id(), c.node.byte_range(), kind)) {
                    out.open(range, kind);
                }
            }
        }
    }
    if late().is_break() {
        return None;
    }
    if let Some((_, range, kind)) = last {
        out.open(range, kind);
    }
    out.close(usize::MAX);
    Some(out.done)
}

/// Makes pieces out of nodes, which can stand inside each other: the innermost one counts.
#[derive(Default)]
struct Pieces {
    done: Vec<Piece>,
    open: Vec<(usize, Option<Kind>)>,
    at: usize,
}

impl Pieces {
    fn open(&mut self, range: Range<usize>, kind: Option<Kind>) {
        self.close(range.start);
        self.fill(range.start);
        // an inner one never goes further than what it is in
        let end = self.open.last().map_or(range.end, |o| o.0.min(range.end));
        self.open.push((end, kind));
    }

    /// Ends everything that ends up to `to`.
    fn close(&mut self, to: usize) {
        while let Some(&(end, _)) = self.open.last().filter(|o| o.0 <= to) {
            self.fill(end);
            self.open.pop();
        }
    }

    fn fill(&mut self, to: usize) {
        if let Some(&(_, Some(kind))) = self.open.last().filter(|_| self.at < to) {
            match self.done.last_mut() {
                Some(last) if last.1 == kind && last.0.end == self.at => last.0.end = to,
                _ => self.done.push((self.at..to, kind)),
            }
        }
        self.at = self.at.max(to);
    }
}

struct Kept {
    lang: Lang,
    code: Box<str>,
    /// None: it took too much.
    pieces: Option<Arc<[Piece]>>,
    used: u64,
    /// Asked for again after it was made. An answer that is being written asks for each state of its last block once.
    again: bool,
}

/// Both screens draw the same blocks again and again.
static KEEP: Mutex<Vec<Kept>> = Mutex::new(Vec::new());

/// The pieces of `code` that have a colour. None: it stays plain, as the language is not known or the text is too long.
pub fn code(name: &str, code: &str) -> Option<Arc<[Piece]>> {
    let lang = language(name)?;
    if code.len() > MAX_CODE {
        return None;
    }
    static CLOCK: AtomicU64 = AtomicU64::new(0);
    let now = CLOCK.fetch_add(1, Ordering::Relaxed);
    let grown = |k: &Kept| !k.again && k.lang == lang && code.starts_with(&*k.code);
    {
        let mut kept = KEEP.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(k) = kept.iter_mut().find(|k| k.lang == lang && *k.code == *code) {
            (k.used, k.again) = (now, true);
            return k.pieces.clone();
        }
        // the start of it was too much already
        if let Some(k) = kept.last_mut().filter(|k| k.pieces.is_none() && grown(k)) {
            (k.code, k.used) = (code.into(), now);
            return None;
        }
    }
    let pieces: Option<Arc<[Piece]>> = grammar(lang).and_then(|g| parse(g, code, TIME)).map(Into::into);
    let mut kept = KEEP.lock().unwrap_or_else(PoisonError::into_inner);
    if kept.last().is_some_and(grown) {
        kept.pop();
    }
    kept.push(Kept { lang, code: code.into(), pieces: pieces.clone(), used: now, again: false });
    let mut size: usize = kept.iter().map(|k| k.code.len()).sum();
    while size > KEPT || kept.len() > KEPT_TEXTS {
        let Some(oldest) = (0..kept.len()).min_by_key(|&i| kept[i].used) else { break };
        size -= kept.remove(oldest).code.len();
    }
    pieces
}

/// The pieces inside `range`, counted from its start.
pub fn inside(pieces: &[Piece], range: Range<usize>) -> impl Iterator<Item = Piece> + '_ {
    let first = pieces.partition_point(|p| p.0.end <= range.start);
    let (from, to) = (range.start, range.end);
    pieces[first..].iter().take_while(move |p| p.0.start < to).map(move |p| (p.0.start.max(from) - from..p.0.end.min(to) - from, p.1))
}

/// All of `text`: each piece with its kind, and what is between them with none.
pub fn all(text: &str, pieces: impl IntoIterator<Item = Piece>) -> Vec<(&str, Option<Kind>)> {
    let (mut out, mut at) = (Vec::new(), 0);
    for (r, kind) in pieces {
        // the pieces are made for this very text; anything else would only lose colours
        let (Some(before), Some(piece)) = (text.get(at..r.start), text.get(r.clone())) else { continue };
        if !before.is_empty() {
            out.push((before, None));
        }
        out.push((piece, Some(kind)));
        at = r.end;
    }
    if at < text.len() {
        out.push((&text[at..], None));
    }
    out
}

#[cfg(test)]
mod tests;
