//! A unified diff, line by line, with the colours of the code in it. Each hunk is a piece of a file: its old and its new
//! side are read as two texts, so that a string or comment over several lines is found.

use super::{code, inside, Piece};
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    /// `--- a/x` and `+++ b/x`.
    Name,
    /// `@@ -1,2 +1,3 @@`.
    Hunk,
    Added,
    Removed,
    Context,
}

#[derive(Debug, PartialEq)]
pub struct Line<'a> {
    pub row: Row,
    /// With its sign.
    pub text: &'a str,
    /// Places in `text`. None: a language without colours, or no code.
    pub pieces: Option<Vec<Piece>>,
}

/// The ending of the file in a line like `+++ b/src/x.rs`; "" for no file.
fn ending(line: &str) -> &str {
    let path = line[4..].split('\t').next().unwrap_or("");
    let name = path.rsplit('/').next().unwrap_or("");
    name.rsplit_once('.').map_or("", |n| n.1)
}

/// How many lines of the old and of the new file a hunk has: `@@ -1,2 +1 @@` is 2 and 1.
fn counts(head: &str) -> Option<(usize, usize)> {
    let mut words = head.strip_prefix("@@ ")?.split(' ');
    let mut count = |sign: char| {
        let range = words.next()?.strip_prefix(sign)?;
        range.split_once(',').map_or(Some(1), |(_, n)| n.parse().ok())
    };
    Some((count('-')?, count('+')?))
}

/// One side of a hunk: its lines without the sign, and which lines of the diff they are.
#[derive(Default)]
struct Side {
    text: String,
    lines: Vec<(usize, Range<usize>)>,
}

impl Side {
    fn add(&mut self, i: usize, line: &str) {
        let start = self.text.len();
        self.text.push_str(line.get(1..).unwrap_or(""));
        self.lines.push((i, start..self.text.len()));
        self.text.push('\n');
    }

    /// Colours the lines of the kind `rows`.
    fn colour(self, language: &str, rows: &[Row], out: &mut [Line]) {
        if !self.lines.iter().any(|(i, _)| rows.contains(&out[*i].row)) {
            return;
        }
        let Some(pieces) = code(language, &self.text) else { return };
        for (i, range) in self.lines {
            if rows.contains(&out[i].row) {
                out[i].pieces = Some(inside(&pieces, range).map(|(r, k)| (r.start + 1..r.end + 1, k)).collect());
            }
        }
    }
}

pub fn diff(text: &str) -> Vec<Line<'_>> {
    let mut out: Vec<Line> = Vec::new();
    let mut language = "";
    let (mut old, mut new) = (Side::default(), Side::default());
    // of the open hunk: lines that are still to come
    let mut left = (0, 0);
    let finish = |old: &mut Side, new: &mut Side, language: &str, out: &mut Vec<Line>| {
        std::mem::take(old).colour(language, &[Row::Removed], out);
        std::mem::take(new).colour(language, &[Row::Added, Row::Context], out);
    };
    for (i, text) in text.lines().enumerate() {
        let first = text.bytes().next().unwrap_or(b' ');
        // only the numbers tell a removed line "-- x" from the name of a file
        let row = match first {
            b' ' if left.0 > 0 && left.1 > 0 => Some(Row::Context),
            b'-' if left.0 > 0 => Some(Row::Removed),
            b'+' if left.1 > 0 => Some(Row::Added),
            _ => None,
        };
        if let Some(row) = row {
            if row != Row::Added {
                old.add(i, text);
                left.0 -= 1;
            }
            if row != Row::Removed {
                new.add(i, text);
                left.1 -= 1;
            }
            out.push(Line { row, text, pieces: None });
            continue;
        }
        let row = match first {
            _ if text.starts_with("--- ") || text.starts_with("+++ ") => Row::Name,
            b'@' => Row::Hunk,
            b'+' => Row::Added,
            b'-' => Row::Removed,
            _ => Row::Context,
        };
        if row != Row::Context {
            finish(&mut old, &mut new, language, &mut out);
            left = counts(text).unwrap_or_default();
        }
        if row == Row::Name && !text.ends_with("/dev/null") {
            language = ending(text);
        }
        out.push(Line { row, text, pieces: None });
    }
    finish(&mut old, &mut new, language, &mut out);
    out
}
