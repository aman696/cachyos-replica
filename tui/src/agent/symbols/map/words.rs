//! Names and words as numbers, so that a file's are small to keep and quick to compare.

use std::collections::HashMap;

/// How often each word is in a file, sorted by its number.
pub(in crate::agent::symbols) type Counts = Vec<(u64, u32)>;

const WORD_MAX: usize = 40;
/// Different words of one file.
const WORDS_MAX: usize = 20_000;

/// Words that say nothing about the place in the code.
const EMPTY: &[&str] = &[
    "the", "and", "for", "with", "that", "this", "from", "are", "was", "not", "into", "when", "what", "its", "has", "have", "also", "only", "one", "two", "all", "any", "new", "now",
    "out", "off", "too", "can", "does", "did", "but", "than", "then", "them", "they", "their", "there", "which", "while", "after", "before", "more", "less", "without", "instead",
    "again", "file", "files", "code", "use", "uses", "used", "make", "makes", "made", "still", "other", "where", "how", "who", "why", "your", "you", "our", "see",
];

/// FNV-1a: the same in every run, unlike the hashes of the standard library.
pub(in crate::agent::symbols) fn number(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

/// The parts of `readFile`, `read_file` and `HTTPServer`, in small letters: read, file; http, server.
pub(super) fn parts(text: &str) -> Vec<String> {
    let (mut all, mut word) = (Vec::new(), String::new());
    let mut chars = text.chars().peekable();
    let mut last = ' ';
    while let Some(c) = chars.next() {
        let starts = c.is_uppercase() && (last.is_lowercase() || last.is_numeric() || (last.is_uppercase() && chars.peek().is_some_and(|n| n.is_lowercase())));
        if (starts || !c.is_alphanumeric()) && !word.is_empty() {
            all.push(std::mem::take(&mut word));
        }
        if c.is_alphanumeric() {
            word.extend(c.to_lowercase());
        }
        last = c;
    }
    all.push(word);
    all.retain(|w| w.chars().count() > 1 && w.chars().count() <= WORD_MAX);
    all
}

/// `edits`, `edited` and `editing` count as `edit`.
fn stem(w: &str) -> &str {
    ["ing", "ed", "es", "s"].iter().find_map(|e| w.strip_suffix(e).filter(|s| s.len() >= if *e == "s" { 3 } else { 4 })).unwrap_or(w)
}

pub(super) fn stems(text: &str) -> impl Iterator<Item = u64> {
    parts(text).into_iter().map(|w| number(stem(&w)))
}

/// The words of a question that can say something, each once.
pub(super) fn asked(question: &str) -> Vec<u64> {
    let mut all = Vec::new();
    for w in parts(question).iter().filter(|w| w.chars().count() > 2 && !EMPTY.contains(&w.as_str())) {
        let n = number(stem(w));
        if !all.contains(&n) {
            all.push(n);
        }
    }
    all
}

/// All words of a source file, comments too.
pub(in crate::agent::symbols) fn count(src: &[u8]) -> Counts {
    let mut found: HashMap<u64, u32> = HashMap::new();
    for line in String::from_utf8_lossy(src).lines() {
        for w in stems(line) {
            if found.len() < WORDS_MAX || found.contains_key(&w) {
                *found.entry(w).or_default() += 1;
            }
        }
    }
    let mut all: Counts = found.into_iter().collect();
    all.sort_unstable();
    all
}

pub(super) fn times(counts: &Counts, w: u64) -> u32 {
    counts.binary_search_by_key(&w, |(n, _)| *n).map_or(0, |i| counts[i].1)
}
