//! Code and diffs as HTML for the page. Only `<span class="…">` with the names below and, in a diff, one `<div>` per line
//! are added; everything else is escaped text.

use super::html::{address_span, addresses, esc};
use crate::highlight::{self, all, inside, Kind, Piece, Row};
use std::ops::Range;

/// Lines that the code view of the page shows.
const SOURCE_LINES: usize = 5000;

/// The classes in `style.css`.
fn class(kind: Kind) -> &'static str {
    match kind {
        Kind::Keyword => "c-key",
        Kind::Text => "c-str",
        Kind::Number => "c-num",
        Kind::Comment => "c-note",
        Kind::Function => "c-fn",
        Kind::Type => "c-type",
        Kind::Constant => "c-const",
        Kind::Property => "c-prop",
        Kind::Attribute => "c-attr",
    }
}

fn span(class: &str, text: &str, out: &mut String) {
    out.push_str("<span class=\"");
    out.push_str(class);
    out.push_str("\">");
    esc(text, out);
    out.push_str("</span>");
}

fn coloured(text: &str, pieces: impl IntoIterator<Item = Piece>, out: &mut String) {
    for (t, kind) in all(text, pieces) {
        match kind {
            Some(k) => span(class(k), t, out),
            None => esc(t, out),
        }
    }
}

/// The inside of a code block. False: nothing was written, this code stays plain. With `no_links` every address is marked
/// as it is in plain text, whole and without colours in it.
pub fn block(language: &str, text: &str, no_links: bool, out: &mut String) -> bool {
    let Some(pieces) = highlight::code(language, text) else { return false };
    let marked: Vec<Range<usize>> = if no_links { addresses(text) } else { Vec::new() };
    let mut at = 0;
    for a in marked {
        coloured(&text[at..a.start], inside(&pieces, at..a.start), out);
        address_span(&text[a.clone()], out);
        at = a.end;
    }
    coloured(&text[at..], inside(&pieces, at..text.len()), out);
    true
}

/// A whole file for the code view. None: it stays plain.
pub fn source(language: &str, text: &str) -> Option<String> {
    if text.lines().nth(SOURCE_LINES).is_some() {
        return None;
    }
    let mut out = String::new();
    block(language, text, false, &mut out).then_some(out)
}

/// A `<div>` for each line of a diff. What was added or removed is told by its class and its sign.
pub fn diff(text: &str) -> String {
    let lines = highlight::diff(text);
    // the name of a single file stands above it
    let one = lines.iter().filter(|l| l.row == Row::Name && l.text.starts_with('+')).count() == 1;
    let mut out = String::with_capacity(text.len() * 3);
    for l in lines {
        let class = match l.row {
            Row::Name if one => continue,
            Row::Name => "name",
            Row::Hunk => "at",
            Row::Added => "add",
            Row::Removed => "del",
            Row::Context => "ctx",
        };
        out.push_str("<div class=\"");
        out.push_str(class);
        out.push_str("\">");
        let sign = if matches!(l.row, Row::Added | Row::Removed) { 1 } else { 0 };
        if sign == 1 {
            span("sign", &l.text[..1], &mut out);
        }
        coloured(&l.text[sign..], inside(&l.pieces.unwrap_or_default(), sign..l.text.len()), &mut out);
        if l.text.is_empty() {
            out.push(' ');
        }
        out.push_str("</div>");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::html::{render, render_no_links, tests::COLOURS};
    use super::*;

    /// The text without our tags, and the tags. `<` in the text itself is always escaped.
    fn taken_apart(html: &str) -> (String, Vec<&str>) {
        let (mut text, mut tags, mut rest) = (String::new(), Vec::new(), html);
        while let Some(i) = rest.find('<') {
            let end = i + rest[i..].find('>').expect("a closed tag");
            text.push_str(&rest[..i]);
            tags.push(&rest[i..=end]);
            rest = &rest[end + 1..];
        }
        text.push_str(rest);
        (text, tags)
    }

    /// The same text as without colours, the same other tags, and only spans of ours in addition.
    fn check(md: &str) {
        for show in [render, render_no_links] {
            let coloured = show(md);
            // a language that nobody knows, of the same length
            let plain = show(&LANGS.iter().fold(md.to_string(), |m, l| m.replace(&format!("```{l}\n"), "```none\n")));
            let ((text, tags), (plain_text, plain_tags)) = (taken_apart(&coloured), taken_apart(&plain));
            assert_eq!(text, plain_text, "{md:?}");
            assert!(!text.contains(['<', '>', '"', '\'']), "{md:?}");
            let mut left = Vec::new();
            let mut open = false;
            for t in tags {
                let ours = COLOURS.iter().any(|c| t == format!("<span class=\"{c}\">"));
                if ours || (open && t == "</span>") {
                    assert!(ours != open, "a span in a span: {coloured}");
                    open = ours;
                } else {
                    left.push(t);
                }
            }
            let others = |tags: Vec<&str>| tags.iter().map(|t| if t.starts_with("<pre ") { "<pre>" } else { t }.to_string()).collect::<Vec<_>>();
            assert_eq!(others(left), others(plain_tags), "{md:?}");
        }
    }

    const LANGS: [&str; 7] = ["rust", "py", "c", "cpp", "js", "ts", "tsx"];

    #[test]
    fn colours_change_no_text_and_no_other_tag() {
        let parts = [
            "\"", "'", "`", "<b onclick=x>", "</code></pre><script>", "<span class=\"c-key\">", "&lt;", "&", "é", "日本", "🦅\u{301}", "\u{202e}", "\u{2066}", "\u{0}", "\u{1b}]52;c;aa\u{7}",
            "\r\n", "\n", "\t", "/*", "*/", "//", "#", "return ", "fn x(", "{", "}", "http://a.onion/p?q=1&b", "https://e.org/x", "abc.onion", "```", "\n```\n", "${", "f\"{", "\\", "1.5", " ", "> ",
        ];
        // xorshift: any mix, but the same in every run
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        for i in 0..700 {
            let code: String = (0..next(25)).map(|_| parts[next(parts.len())]).collect();
            let end = ["\n```\n", "", "\n``"][next(3)];
            check(&format!("a\n\n```{}\n{code}{end}", LANGS[i % LANGS.len()]));
            let d = format!("--- a/x.{0}\n+++ b/x.{0}\n@@ -1,3 +1,4 @@\n {code}\n-{code}\n+{code}", LANGS[i % LANGS.len()]);
            let html = diff(&d);
            let (text, tags) = taken_apart(&html);
            let mut want = String::new();
            esc(&d.lines().skip(2).map(|l| if l.is_empty() { " " } else { l }).collect::<String>(), &mut want);
            // a line of the made-up code can look like a second file, then all names are shown
            if d.lines().filter(|l| l.starts_with("+++ ")).count() == 1 {
                assert_eq!(text, want, "{d:?}");
            }
            for t in tags {
                let class = t.split('"').nth(1).unwrap_or("");
                assert!(["</span>", "</div>"].contains(&t) || COLOURS.contains(&class) || ["name", "at", "add", "del", "ctx", "sign"].contains(&class), "{t}");
            }
        }
    }

    #[test]
    fn blocks_have_the_classes() {
        assert_eq!(render("```rust\nlet a = \"<b>\";\n```"), "<pre data-lang=\"rust\"><code><span class=\"c-key\">let</span> a = <span class=\"c-str\">&quot;&lt;b&gt;&quot;</span>;\n</code></pre>");
        for md in ["```go\nfunc x() {}\n```", "```\nlet a = 1;\n```", "    let a = 1;"] {
            assert!(!render(md).contains("<span"), "{md}");
        }
        // outside of the block nothing changes
        assert!(render("```rust\nx\n```\n\nlet `fn` 1").ends_with("<p>let <code>fn</code> 1</p>"));
        assert!(source("rust", &"\n".repeat(SOURCE_LINES + 1)).is_none() && source("text", "fn").is_none() && source("rust", "fn").is_some());
    }

    #[test]
    fn an_address_in_vm_code_stays_whole() {
        let md = "```c\nx = http://a.onion/return/1; // see https://e.org/if\n```";
        assert!(!render(md).contains("address") && !render(md).contains("href"));
        let h = render_no_links(md);
        for a in ["http://a.onion/return/1", "https://e.org/if"] {
            assert!(h.contains(&format!("<span class=\"address\">{a}</span>")), "{h}");
        }
    }

    /// An answer is made again for each few new words.
    #[test]
    fn a_growing_answer_stays_quick() {
        let line = "    let value = self.items.iter().map(|x| x.len() + 12).sum::<usize>(); // all\n";
        let mut md = format!("```rust\n{}```\n\n```python\n", line.repeat(300));
        let first = std::time::Instant::now();
        render(&md);
        let (first, t) = (first.elapsed(), std::time::Instant::now());
        for i in 0..100 {
            md.push_str(&format!("x{i} = 1\n"));
            render(&md);
        }
        eprintln!("first {first:?}, then {:?} per update", t.elapsed() / 100);
        assert!(t.elapsed().as_secs() < 10, "{:?}", t.elapsed());
    }

    #[test]
    fn a_diff_keeps_its_signs() {
        let h = diff("--- a/x.rs\n+++ b/x.rs\n@@ -1 +1 @@\n-let a = 1;\n+let a <= 2;\n");
        assert_eq!(h, "<div class=\"at\">@@ -1 +1 @@</div>\
            <div class=\"del\"><span class=\"sign\">-</span><span class=\"c-key\">let</span> a = <span class=\"c-num\">1</span>;</div>\
            <div class=\"add\"><span class=\"sign\">+</span><span class=\"c-key\">let</span> a &lt;= <span class=\"c-num\">2</span>;</div>");
        assert!(diff("--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n--- a/y\n+++ b/y\n").contains("<div class=\"name\">+++ b/x</div>"));
    }

    fn light(hex: &str) -> f64 {
        let c = |i: usize| {
            let v = f64::from(u8::from_str_radix(&hex[i..i + 2], 16).unwrap()) / 255.0;
            if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * c(0) + 0.7152 * c(2) + 0.0722 * c(4)
    }

    #[test]
    fn colours_can_be_read_in_both_themes() {
        let css = include_str!("page/style.css");
        let pair = |start: &str| {
            let rule = css.split(start).nth(1).unwrap_or_else(|| panic!("no {start}"));
            let (a, b) = rule.split_once("light-dark(#").unwrap().1.split_once(", #").unwrap();
            [light(a), light(&b[..6])]
        };
        for class in COLOURS {
            let ink = pair(&format!("\n.{class} {{"));
            for ground in ["--well:", "--raised:", "--good-bg:", "--bad-bg:"].map(pair) {
                for (i, g) in ink.iter().zip(ground) {
                    let ratio = (i.max(g) + 0.05) / (i.min(g) + 0.05);
                    assert!(ratio >= 4.5, "{class}: {ratio:.2}");
                }
            }
        }
    }
}
