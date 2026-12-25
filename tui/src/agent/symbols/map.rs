//! The map of a project, after the idea of aider: the files that matter most for a question, with the lines that define
//! their functions and types, in a fixed number of tokens. It is an answer of the tool `symbols` and never part of the
//! system prompt: a text there that changes with an edit would make the engine read the whole chat again.

mod rank;
#[cfg(test)]
mod tests;
pub(super) mod words;

use super::{line, File, Item};
use crate::sanitize;
use rank::Ranked;
use std::path::{Path, PathBuf};

const TOKENS: usize = 4000;
const TOKENS_RANGE: std::ops::RangeInclusive<usize> = 1000..=8000;
/// Bytes of a map for 5 tokens.
const BYTES_5: usize = 16;
/// The part of the room, one in so many, that is for the names of further files, and that the next file may take.
const NAMES: usize = 8;
const EACH: usize = 7;
/// Bytes that a file may take in any case.
const FEW: usize = 240;
/// An edited file counts so much more than one that was only read.
const EDITED: f64 = 2.0;

/// KESTREL_MAP: `off`, or the tokens of a map. None: `symbols` works without it.
pub(in crate::agent) fn wanted(set: Option<&str>) -> Option<usize> {
    match set.map(str::trim) {
        Some("off" | "0") => None,
        Some(n) => Some(n.parse::<usize>().map_or(TOKENS, |n| n.clamp(*TOKENS_RANGE.start(), *TOKENS_RANGE.end()))),
        None => Some(TOKENS),
    }
}

/// What this chat is about.
#[derive(Default)]
pub(in crate::agent) struct Focus {
    /// The question of the user.
    pub(in crate::agent) question: String,
    /// Files that Qwen read or edited in this turn, real paths, each once.
    files: Vec<(PathBuf, f64)>,
}

impl Focus {
    pub(in crate::agent) fn note(&mut self, p: &Path, edited: bool) {
        let Ok(p) = p.canonicalize() else { return };
        let share = if edited { EDITED } else { 1.0 };
        match self.files.iter_mut().find(|(f, _)| *f == p) {
            Some((_, s)) => *s = share.max(*s),
            None => self.files.push((p, share)),
        }
    }

    /// The places in the list of files that are open, or that the question names.
    fn open(&self, files: &[File], question: &str) -> Vec<(usize, f64)> {
        let named: Vec<&str> = question.split(|c: char| c.is_whitespace() || "\"'`(),;:<>".contains(c)).map(|w| w.trim_start_matches("./").trim_end_matches('.')).filter(|w| w.contains('.')).collect();
        let share = |f: &File| {
            let opened = self.files.iter().find(|(p, _)| *p == f.full).map(|(_, s)| *s);
            opened.or_else(|| named.iter().any(|n| f.full.ends_with(n)).then_some(EDITED))
        };
        files.iter().enumerate().filter_map(|(i, f)| Some((i, share(f)?))).collect()
    }
}

#[cfg(test)]
pub(super) fn order(files: &[File], question: &str, focus: &Focus) -> Vec<usize> {
    rank::rank(files, question, &focus.open(files, question)).order
}

/// `about`: what Qwen looks for; without it, the question of the user counts.
pub(super) fn draw(files: &[File], about: Option<&str>, focus: &Focus, tokens: usize) -> String {
    let question = about.unwrap_or(&focus.question);
    let ranked = rank::rank(files, question, &focus.open(files, question));
    let room = tokens * BYTES_5 / 5;
    let (mut out, mut left) = (String::new(), room - room / NAMES);
    let mut rest = ranked.order.iter();
    for f in rest.by_ref() {
        let part = part(&files[*f], &ranked, (left / EACH).max(FEW));
        left = left.saturating_sub(part.len());
        out.push_str(&part);
        if left < FEW {
            break;
        }
    }
    let (mut more, mut shown) = (String::new(), 0);
    let rest: Vec<&usize> = rest.collect();
    for f in &rest {
        let name = format!(" {}", files[**f].shown);
        if out.len() + more.len() + name.len() > room {
            break;
        }
        more.push_str(&name);
        shown += 1;
    }
    if !rest.is_empty() {
        let hidden = if rest.len() > shown { format!(" and {} more files", rest.len() - shown) } else { String::new() };
        out.push_str(&format!("less likely:{}{}\n", more, hidden));
    }
    sanitize::clean(&format!("{}[the {} source files here, the most important for \"about\" first, each with some of its definitions. symbols with the path of a file shows all of it, grep finds text]\n", out, files.len()))
}

/// A file with its best items, in the order of the file.
fn part(f: &File, ranked: &Ranked, room: usize) -> String {
    let mut all = Vec::new();
    rows(&f.items, 1, None, &mut all);
    let mut best: Vec<(f64, usize)> = all.iter().enumerate().map(|(n, r)| (ranked.worth(r.item), n)).collect();
    best.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    let head = format!("{} ({} lines)\n", f.shown, f.lines);
    let (mut size, mut take) = (head.len(), vec![false; all.len()]);
    for (_, n) in best {
        // an item with what it is in
        let new: Vec<usize> = std::iter::successors(Some(n), |n| all[*n].outer).filter(|n| !take[*n]).collect();
        let need: usize = new.iter().map(|n| all[*n].text.len()).sum();
        if size + need <= room {
            size += need;
            new.into_iter().for_each(|n| take[n] = true);
        }
    }
    head + &all.iter().zip(&take).filter(|(_, t)| **t).map(|(r, _)| r.text.as_str()).collect::<String>()
}

struct Row<'a> {
    item: &'a Item,
    text: String,
    /// The row of the item around it.
    outer: Option<usize>,
}

fn rows<'a>(items: &'a [Item], deep: usize, outer: Option<usize>, out: &mut Vec<Row<'a>>) {
    for i in items.iter().filter(|i| i.shown) {
        out.push(Row { item: i, text: line(i, deep, 0), outer });
        let own = out.len() - 1;
        rows(&i.inner, deep + 1, Some(own), out);
    }
}
