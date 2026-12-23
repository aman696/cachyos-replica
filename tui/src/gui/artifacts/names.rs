//! Paths of files that an answer names.

use std::path::Path;

/// A long answer is looked at up to here.
const MAX_ANSWER: usize = 256 * 1024;
const MAX_NAMES: usize = 200;

/// What can be a path: in backticks, quotes, links or alone. Whoever calls this checks which ones exist.
pub fn named(answer: &str) -> Vec<String> {
    let mut end = answer.len().min(MAX_ANSWER);
    while !answer.is_char_boundary(end) {
        end -= 1;
    }
    let mut out: Vec<String> = Vec::new();
    for line in answer[..end].lines() {
        // each piece between two signs of a pair; apostrophes in the text only make some pieces too many
        for signs in ["`", "\"", "'", "“”„", "‘’", "()<>", "*", "|"] {
            let mut pieces = line.split(|c| signs.contains(c)).skip(1).peekable();
            while let Some(p) = pieces.next() {
                if pieces.peek().is_some() {
                    add(&mut out, p);
                }
            }
        }
        line.split(|c: char| c.is_whitespace() || "`\"'“”„‘’()<>[]*|".contains(c)).for_each(|w| add(&mut out, w));
        if out.len() >= MAX_NAMES {
            break;
        }
    }
    out.truncate(MAX_NAMES);
    out
}

fn add(out: &mut Vec<String>, piece: &str) {
    let p = piece.trim().trim_end_matches([',', ';', ':', '!', '?', '.', ')', ']']);
    let p = p.strip_prefix("file://").unwrap_or(p);
    let p = without_line(p);
    if !likely(p) {
        return;
    }
    if !out.iter().any(|o| o == p) {
        out.push(p.to_string());
    }
    // links are often encoded
    if let Some(d) = decoded(p).filter(|d| likely(d) && !out.contains(d)) {
        out.push(d);
    }
}

/// Without the `:12` or `:12:5` of a place in the file.
fn without_line(mut p: &str) -> &str {
    while let Some((rest, n)) = p.rsplit_once(':') {
        if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
            break;
        }
        p = rest;
    }
    p
}

fn likely(p: &str) -> bool {
    if p.len() < 3 || p.len() > 1000 || p.contains("://") || p.chars().any(char::is_control) {
        return false;
    }
    let ending = Path::new(p).extension().is_some_and(|e| (1..=8).contains(&e.len()) && e.to_string_lossy().chars().all(|c| c.is_ascii_alphanumeric()));
    ending || p.starts_with(['/', '~']) || p.ends_with('/')
}

fn decoded(p: &str) -> Option<String> {
    if !p.contains('%') {
        return None;
    }
    let b = p.as_bytes();
    let (mut out, mut i) = (Vec::with_capacity(b.len()), 0);
    while i < b.len() {
        let hex = |n: usize| b.get(n).and_then(|c| (*c as char).to_digit(16));
        match (b[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 3;
            }
            (c, ..) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_paths_in_every_form() {
        let a = "I made `my page.html` and \"other plan.pdf\", see [the plot](out/plot%201.png) or ~/x/a.svg.\n\
                 **report.md** is done; it's in /tmp/site/ and file:///tmp/b.csv, also src/main.rs:12:3! | t.png |";
        let n = named(a);
        for want in ["my page.html", "other plan.pdf", "out/plot 1.png", "~/x/a.svg", "report.md", "/tmp/site/", "/tmp/b.csv", "src/main.rs", "t.png"] {
            assert!(n.iter().any(|x| x == want), "{}: {:?}", want, n);
        }
        assert!(!n.iter().any(|x| x.contains("://")));
        assert!(named("Nothing here, don't look. https://x.org/a.html").is_empty(), "{:?}", named("Nothing here, don't look. https://x.org/a.html"));
    }

    #[test]
    fn long_and_odd_answers_are_bounded() {
        assert_eq!(named(&"a.md b.md ".repeat(100_000)), ["a.md", "b.md"]);
        assert!(named(&(0..100_000).map(|i| format!("f{}.md\n", i)).collect::<String>()).len() <= MAX_NAMES);
        named(&"ä`\"'%%%(((".repeat(60_000));
        named("`%\u{0}a.html` %zz.html :1:2:3 :");
    }
}
