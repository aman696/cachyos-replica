//! Which files matter most for a question: a graph of the files, with an edge where one uses a name that another defines,
//! and Personalized PageRank on it from the files that are open or that have the words of the question.
//! Everything goes through sorted lists, so the same files and question always give the same order.

use super::super::{File, Item, Kind};
use super::words::{self, Counts};
use std::collections::HashMap;
use std::path::Path;

/// Names shorter than this, or defined in more files than this, connect little or nothing.
const SHORT: usize = 4;
const COMMON: usize = 20;
/// The part of a rank that goes on along the edges.
const ALONG: f64 = 0.35;
const ROUNDS: usize = 30;
/// How the start is shared: open files, then all files a little; the rest goes to the words of the question.
const OPEN: f64 = 0.6;
const EVERY: f64 = 0.1;
/// How much a word counts in the path and in a defined name, compared with one anywhere in the text.
const IN_PATH: f64 = 10.0;
const IN_NAME: f64 = 4.0;

/// A name that is defined in the file, by its number, and what an edge for it weighs.
struct Name {
    number: u64,
    weight: f64,
}

pub(super) struct Ranked {
    /// Places in the list of files, the most important first.
    pub(super) order: Vec<usize>,
    /// How much each defined name is used, by the ranks of the files that use it.
    used: HashMap<u64, f64>,
    /// How rare each word of the question is.
    asked: Vec<(u64, f64)>,
}

impl Ranked {
    /// How important this item is within its file.
    pub(super) fn worth(&self, i: &Item) -> f64 {
        let Some(name) = i.path.last() else { return 0.0 };
        let has: Vec<u64> = words::stems(name).collect();
        let asked: f64 = self.asked.iter().filter(|(w, _)| has.contains(w)).map(|(_, rare)| rare).sum();
        asked + self.used.get(&words::number(name)).copied().unwrap_or(0.0) * 10.0
    }
}

/// `open`: places of the files that are read or edited, with their share.
pub(super) fn rank(files: &[File], question: &str, open: &[(usize, f64)]) -> Ranked {
    let words = words::asked(question);
    let (found, asked) = by_words(files, &words);
    let defined: Vec<Vec<Name>> = files.iter().map(names).collect();
    let edges = edges(files, &defined);
    let ranks = walk(&edges, &start(&found, open));
    let mut order: Vec<usize> = (0..files.len()).collect();
    order.sort_by(|a, b| ranks[*b].total_cmp(&ranks[*a]).then_with(|| files[*a].shown.cmp(&files[*b].shown)));
    let mut used: HashMap<u64, f64> = defined.iter().flatten().map(|d| (d.number, 0.0)).collect();
    for (f, r) in files.iter().zip(&ranks) {
        for (n, k) in &f.uses {
            if let Some(u) = used.get_mut(n) {
                *u += r * f64::from(*k).sqrt();
            }
        }
    }
    Ranked { order, used, asked }
}

/// BM25 of each file for the words, and how rare each word is.
fn by_words(files: &[File], words: &[u64]) -> (Vec<f64>, Vec<(u64, f64)>) {
    let marks: Vec<Counts> = files.iter().map(marked).collect();
    let long = |f: &File| f.words.iter().map(|(_, n)| f64::from(*n)).sum::<f64>().max(1.0);
    let lengths: Vec<f64> = files.iter().map(long).collect();
    let (n, middle) = (files.len() as f64, lengths.iter().sum::<f64>() / files.len().max(1) as f64);
    let (mut score, mut rare) = (vec![0.0; files.len()], Vec::new());
    for w in words {
        let times: Vec<f64> = files.iter().zip(&marks).map(|(f, m)| f64::from(words::times(&f.words, *w)) + f64::from(words::times(m, *w))).collect();
        let with = times.iter().filter(|t| **t > 0.0).count() as f64;
        let idf = (1.0 + (n - with + 0.5) / (with + 0.5)).ln();
        rare.push((*w, idf));
        for ((s, t), l) in score.iter_mut().zip(&times).zip(&lengths) {
            *s += idf * t * 1.8 / (t + 0.8 * (0.6 + 0.4 * l / middle));
        }
    }
    (score, rare)
}

/// The words of the path and of the defined names, with what they count.
fn marked(f: &File) -> Counts {
    let mut all: HashMap<u64, f64> = HashMap::new();
    words::stems(&Path::new(&f.shown).with_extension("").to_string_lossy()).for_each(|w| *all.entry(w).or_default() += IN_PATH);
    let mut defs = Vec::new();
    named(&f.items, &mut defs);
    defs.sort_unstable();
    defs.dedup();
    defs.iter().flat_map(|d| words::stems(d)).for_each(|w| *all.entry(w).or_default() += IN_NAME);
    let mut all: Counts = all.into_iter().map(|(w, n)| (w, n as u32)).collect();
    all.sort_unstable();
    all
}

fn named<'a>(items: &'a [Item], out: &mut Vec<&'a str>) {
    for i in items {
        out.extend(i.path.last().filter(|_| i.kind != Kind::Part).map(String::as_str));
        named(&i.inner, out);
    }
}

/// What a file is called in the code of others: `files` for `files.rs`, `agent` for `agent/mod.rs`.
fn module(shown: &str) -> Option<&str> {
    let p = Path::new(shown);
    let own = p.file_stem()?.to_str()?;
    let of_folder = ["mod", "__init__", "index", "lib", "main"].contains(&own);
    p.parent().filter(|_| of_folder).and_then(|d| d.file_name()?.to_str()).or(Some(own))
}

fn names(f: &File) -> Vec<Name> {
    let mut all = Vec::new();
    named(&f.items, &mut all);
    all.extend(module(&f.shown));
    all.sort_unstable();
    all.dedup();
    all.into_iter().map(|n| Name { number: words::number(n), weight: shape(n) }).collect()
}

/// `read_file` says more than `Path`, that more than `line`, and `id` nearly nothing.
fn shape(name: &str) -> f64 {
    let parts = words::parts(name).len();
    match name.len() {
        n if n < SHORT => 0.1,
        n if n >= 8 && parts > 1 => 2.0,
        _ if parts > 1 || name.starts_with(char::is_uppercase) => 1.0,
        _ => 0.5,
    }
}

/// For each file the others that it is connected to, in both directions, and how strongly.
fn edges(files: &[File], defined: &[Vec<Name>]) -> Vec<Vec<(usize, f64)>> {
    let mut places: HashMap<u64, (f64, Vec<usize>)> = HashMap::new();
    for (i, defs) in defined.iter().enumerate() {
        for d in defs {
            places.entry(d.number).or_insert((d.weight, Vec::new())).1.push(i);
        }
    }
    let mut all: Vec<Vec<(usize, f64)>> = vec![Vec::new(); files.len()];
    for (i, f) in files.iter().enumerate() {
        for (name, times) in &f.uses {
            let Some((weight, at)) = places.get(name) else { continue };
            // a name that the file defines itself is most likely its own
            if at.len() > COMMON || at.contains(&i) {
                continue;
            }
            let w = weight * f64::from(*times).sqrt() / (at.len() * at.len()) as f64;
            for j in at {
                all[i].push((*j, w));
                all[*j].push((i, w));
            }
        }
    }
    all.iter_mut().for_each(join);
    all
}

/// One edge for each other file.
fn join(edges: &mut Vec<(usize, f64)>) {
    edges.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
    edges.dedup_by(|b, a| {
        let same = a.0 == b.0;
        if same {
            a.1 += b.1;
        }
        same
    });
}

/// Where the walk starts, all together 1.
fn start(found: &[f64], open: &[(usize, f64)]) -> Vec<f64> {
    let share = |all: f64| if all > 0.0 { 1.0 / all } else { 0.0 };
    // squared: a file with all the words counts far more than many with one
    let words = share(found.iter().map(|x| x * x).sum());
    let shares = share(open.iter().map(|(_, s)| s).sum());
    let mut at: Vec<f64> = found.iter().map(|x| EVERY / found.len() as f64 + (1.0 - EVERY) * x * x * words).collect();
    if shares > 0.0 {
        at.iter_mut().for_each(|x| *x *= 1.0 - OPEN);
        open.iter().for_each(|(i, s)| at[*i] += OPEN * s * shares);
    }
    let all = share(at.iter().sum());
    at.iter_mut().for_each(|x| *x *= all);
    at
}

/// PageRank: each round a part of the rank goes along the edges, the rest back to the start.
fn walk(edges: &[Vec<(usize, f64)>], start: &[f64]) -> Vec<f64> {
    let sums: Vec<f64> = edges.iter().map(|e| e.iter().map(|(_, w)| w).sum()).collect();
    let mut ranks = start.to_vec();
    for _ in 0..ROUNDS {
        let mut next = vec![0.0; start.len()];
        let mut stays = 0.0; // of files without any edge
        for (i, e) in edges.iter().enumerate() {
            if sums[i] <= 0.0 {
                stays += ranks[i];
            }
            e.iter().for_each(|(j, w)| next[*j] += ranks[i] * w / sums[i]);
        }
        for (n, s) in next.iter_mut().zip(start) {
            *n = (1.0 - ALONG) * s + ALONG * (*n + stays * s);
        }
        ranks = next;
    }
    ranks
}
