//! Does a quote really stand in what was read? kestrel looks it up; only white space, quotation marks, dashes and Markdown
//! marks may differ.

use super::report::{line, marked};

const MARK: &str = "QUOTE";
/// Shorter pieces prove nothing: they stand everywhere.
const SHORTEST: usize = 8;
/// Lines of the document around the quote that go with it.
const AROUND: usize = 1;
const LONGEST_LINE: usize = 400;
/// A line before quotes with at most this many words says nothing by itself: "The manual says:".
const LEAD: usize = 4;

#[derive(Debug, PartialEq)]
pub(super) struct Quote {
    pub(super) words: String,
    /// Where Qwen says that it stands.
    pub(super) source: String,
}

/// The lines `QUOTE: "words" (source)`.
pub(super) fn quotes(text: &str) -> Vec<Quote> {
    let mut found: Vec<Quote> = text.lines().filter_map(|l| quote(marked(l, MARK)?)).collect();
    let mut seen = Vec::new();
    found.retain(|q| {
        let key = plain(&q.words);
        let new = !seen.contains(&key);
        seen.push(key);
        new
    });
    found
}

fn quote(s: &str) -> Option<Quote> {
    let marks: &[char] = &['"', '“', '”', '„', '«', '»', '\''];
    let inner = s.trim().trim_start_matches(marks);
    let opened = inner.len() < s.trim().len();
    let end = inner.rfind(marks).filter(|_| opened).unwrap_or(inner.len());
    let words = inner[..end].trim().to_string();
    let source = inner[end..].trim_start_matches(marks).trim().trim_matches(['(', ')', ' ', '-', '—']).to_string();
    (!words.is_empty()).then(|| Quote { words, source: line(&source) })
}

/// The text without quote lines, and without the gaps they would leave: a line that only led to them goes, too, and a
/// sentence before them ends with a full stop.
pub(super) fn without(text: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    for l in text.lines() {
        if marked(l, MARK).is_none() {
            let double = l.trim().is_empty() && out.last().is_some_and(|o| o.trim().is_empty());
            out.extend((!double).then(|| l.to_string()));
            continue;
        }
        let Some(at) = out.iter().rposition(|o| !o.trim().is_empty()) else { continue };
        let bare = out[at].trim_end_matches([' ', '*', '_', '`']);
        if let Some(lead) = bare.strip_suffix(':') {
            let words: Vec<String> = lead.split_whitespace().map(|w| w.to_lowercase()).collect();
            if words.len() <= LEAD || words[0].trim_start_matches(['*', '#', '_', '-']).starts_with("quote") {
                out.truncate(at);
            } else {
                let end = lead.len();
                out[at].replace_range(end..=end, ".");
            }
        }
    }
    out.join("\n").trim().to_string()
}

/// `read` puts the number of each line and a tab before it.
fn unnumbered(l: &str) -> &str {
    l.split_once('\t').filter(|(n, _)| !n.is_empty() && n.trim().bytes().all(|b| b.is_ascii_digit())).map_or(l, |p| p.1)
}

fn push_plain(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '"' | '“' | '”' | '„' | '«' | '»' | '\'' | '’' | '‘' | '`' | '*' | '\u{ad}' | '\u{200b}' => {}
            '–' | '—' | '−' | '‐' | '‑' => out.push('-'),
            c if c.is_whitespace() => {
                if !out.is_empty() && !out.ends_with(' ') {
                    out.push(' ');
                }
            }
            c => out.extend(c.to_lowercase()),
        }
    }
}

fn plain(s: &str) -> String {
    let mut out = String::new();
    push_plain(&mut out, s);
    out.trim().to_string()
}

/// One text that was read, ready to be searched.
pub(super) struct Source {
    lines: Vec<String>,
    plain: String,
    /// Where each line begins in `plain`.
    starts: Vec<usize>,
}

impl Source {
    pub(super) fn new(text: &str) -> Source {
        let lines: Vec<String> = text.lines().map(|l| unnumbered(l).to_string()).collect();
        let (mut all, mut starts) = (String::new(), Vec::new());
        for l in &lines {
            starts.push(all.len());
            push_plain(&mut all, l);
            if !all.is_empty() && !all.ends_with(' ') {
                all.push(' ');
            }
        }
        Source { lines, plain: all, starts }
    }

    /// Bytes of `plain` in which the quote stands. A quote with "…" has all its parts there, in their order and near.
    fn place(&self, words: &str) -> Option<(usize, usize)> {
        let words = words.replace("[...]", "…").replace("...", "…").replace("[…]", "…");
        let parts: Vec<String> = words.split('…').map(plain).filter(|p| !p.is_empty()).collect();
        if parts.is_empty() || parts.iter().any(|p| p.chars().count() < SHORTEST) {
            return None;
        }
        self.plain.match_indices(&parts[0]).filter(|(i, m)| self.whole(*i, m.len())).find_map(|(from, first)| {
            let mut end = from + first.len();
            for p in &parts[1..] {
                let at = self.plain[end..].find(p.as_str()).filter(|at| *at < 2000)?;
                end += at + p.len();
            }
            self.whole(from, end - from).then_some((from, end))
        })
    }

    /// Does it begin and end with whole words? "5 V" does not stand in "15 V", nor "is 3" in "is 3.6".
    fn whole(&self, from: usize, len: usize) -> bool {
        let (before, after) = (&self.plain[..from], &self.plain[from + len..]);
        let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
        let digit = |c: Option<char>| c.is_some_and(|c| c.is_ascii_digit());
        let inside = &self.plain[from..from + len];
        let cut_start = word(before.chars().last()) && word(inside.chars().next());
        let cut_end = word(inside.chars().last()) && word(after.chars().next());
        let mut next = after.chars();
        let cut_number = digit(inside.chars().last()) && matches!(next.next(), Some('.' | ',')) && digit(next.next());
        !cut_start && !cut_end && !cut_number
    }

    /// The quote with the lines around it and the heading above, as they stand in the text. None: it does not stand there.
    pub(super) fn find(&self, words: &str) -> Option<String> {
        let (from, end) = self.place(words)?;
        let line_of = |at: usize| self.starts.partition_point(|s| *s <= at).saturating_sub(1);
        let (first, last) = (line_of(from).saturating_sub(AROUND), (line_of(end - 1) + AROUND).min(self.lines.len() - 1));
        let heading = self.lines[..first].iter().rev().find(|l| l.trim_start().starts_with('#'));
        let shown: Vec<String> = heading.into_iter().chain(&self.lines[first..=last]).map(|l| l.trim().chars().take(LONGEST_LINE).collect::<String>()).filter(|l| !l.is_empty()).collect();
        Some(shown.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = "1\t# Rev A\n2\tThe supply voltage is 3.3 V.\n3\t# Rev B\n4\t\n5\tThe supply **voltage** is “5.0 V”\n6\tand must not be more — ever — than 15 V.\n7\tOther text here.\n[file has 90 lines]";

    #[test]
    fn a_quote_is_found_with_what_stands_around_it() {
        let s = Source::new(DOC);
        let got = s.find("the supply voltage is \"5.0 V\" and must not be more - ever").unwrap();
        assert_eq!(got, "# Rev B\nThe supply **voltage** is “5.0 V”\nand must not be more — ever — than 15 V.\nOther text here.");
        assert!(s.find("The supply voltage is 3.3 V.").unwrap().starts_with("# Rev A\n"));
        assert!(s.find("The supply voltage … than 15 V").is_some() && s.find("than 15 V ... supply voltage").is_none(), "the parts in their order");
    }

    #[test]
    fn a_quote_that_does_not_stand_there_is_not_found() {
        let s = Source::new(DOC);
        for q in ["The supply voltage is 5.5 V", "The supply voltage is 3", "5 V.", "", "…", "The supply voltage is", "upply voltage is 3.3 V"] {
            assert_eq!(s.find(q).is_some(), q == "The supply voltage is", "{}", q);
        }
        assert!(Source::new("").find("something long").is_none());
    }

    #[test]
    fn quote_lines_as_qwen_writes_them() {
        let t = "QUOTE: \"The \"big\" one is 5 V\" (a.md, line 3)\n- **QUOTE:** “Two words” — b.md\nQUOTE: no marks at all\nQUOTE: \"two  words\" (c)\nThe answer.\nQUOTE:";
        let q = quotes(t);
        assert_eq!(q.iter().map(|q| (q.words.as_str(), q.source.as_str())).collect::<Vec<_>>(), [("The \"big\" one is 5 V", "a.md, line 3"), ("Two words", "b.md"), ("no marks at all", "")]);
        assert_eq!(without(t), "The answer.");
        // no line that leads to nothing
        let t = "It is 5 V.\n\n**Quotes (copied letter by letter from the output of the tool):**\n\nQUOTE: \"a b\"\n\nThe whole file has no line with the word \"theorem\":\n\n- QUOTE: \"c d\"\nQUOTE: \"e f\"\n\nThe manual says:\nQUOTE: \"g\"\nThe parts:\n- one";
        assert_eq!(without(t), "It is 5 V.\n\nThe whole file has no line with the word \"theorem\".\n\nThe parts:\n- one");
    }
}
