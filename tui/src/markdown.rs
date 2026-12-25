//! Markdown → styled terminal lines (ratatui), wrapped to a width. Untrusted text is sanitized first.

use crate::highlight::{self, Kind};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub color: bool,
}

impl Theme {
    pub fn from_env() -> Theme {
        Theme { color: std::env::var("NO_COLOR").map(|v| v.is_empty()).unwrap_or(true) }
    }
    pub fn accent(&self) -> Style {
        if self.color { Style::default().fg(Color::Cyan) } else { Style::default() }
    }
    pub fn warn(&self) -> Style {
        if self.color { Style::default().fg(Color::Yellow) } else { Style::default().add_modifier(Modifier::BOLD) }
    }
    /// A piece of code. Never red, so that a line that a diff removes cannot be missed.
    pub fn code(&self, kind: Kind, base: Style) -> Style {
        let color = match kind {
            Kind::Comment => return base.add_modifier(Modifier::DIM),
            Kind::Keyword => Color::Magenta,
            Kind::Text => Color::Green,
            Kind::Number | Kind::Constant => Color::Yellow,
            Kind::Function => Color::LightBlue,
            Kind::Type => Color::Cyan,
            Kind::Attribute => Color::LightMagenta,
            Kind::Property => return base,
        };
        if self.color { base.fg(color) } else { base }
    }
}

/// Split text into segments, colouring `[nN]` citations and verifier/removed markers.
fn styled_text(t: &str, base: Style, theme: &Theme, out: &mut Vec<(String, Style)>) {
    let mut rest = t;
    while let Some(i) = rest.find('[') {
        let Some(j) = rest[i..].find(']') else { break };
        let tag = &rest[i..i + j + 1];
        let inner = &tag[1..tag.len() - 1];
        let style = if inner.len() > 1 && inner.starts_with(['n', 'p', 'u']) && inner[1..].chars().all(|c| c.is_ascii_digit()) {
            Some(base.patch(theme.accent()))
        } else if inner.starts_with("verifier-flag") || inner == "removed" {
            Some(base.patch(theme.warn()))
        } else {
            None
        };
        match style {
            Some(st) => {
                if i > 0 {
                    out.push((rest[..i].to_string(), base));
                }
                out.push((tag.to_string(), st));
                rest = &rest[i + j + 1..];
            }
            None => {
                out.push((rest[..i + 1].to_string(), base));
                rest = &rest[i + 1..];
            }
        }
    }
    if !rest.is_empty() {
        out.push((rest.to_string(), base));
    }
}

/// Greedy word-wrap of styled segments into lines no wider than `width`.
fn wrap(segs: &[(String, Style)], first_prefix: &str, cont_prefix: &str, prefix_style: Style, width: usize) -> Vec<Line<'static>> {
    use unicode_width::UnicodeWidthStr;
    let mut lines = Vec::new();
    let mut cur: Vec<Span<'static>> = vec![Span::styled(first_prefix.to_string(), prefix_style)];
    let mut cur_w = first_prefix.width();
    let mut fresh = true; // nothing but the prefix on this line
    let pw = cont_prefix.width();
    let avail = width.max(pw + 4);
    // tokens: words and single spaces, each with its style
    let mut toks: Vec<(String, Style)> = Vec::new();
    for (txt, st) in segs {
        let mut word = String::new();
        for ch in txt.chars() {
            if ch == ' ' {
                if !word.is_empty() {
                    toks.push((std::mem::take(&mut word), *st));
                }
                toks.push((" ".into(), *st));
            } else {
                word.push(ch);
            }
        }
        if !word.is_empty() {
            toks.push((word, *st));
        }
    }
    let push_line = |cur: &mut Vec<Span<'static>>, lines: &mut Vec<Line<'static>>| {
        // drop trailing space tokens (never the prefix span)
        while cur.len() > 1 && cur.last().map(|s| s.content == " ").unwrap_or(false) {
            cur.pop();
        }
        lines.push(Line::from(std::mem::take(cur)));
    };
    for (tok, st) in toks {
        let w = tok.width();
        if tok == " " {
            if !fresh && cur_w < avail {
                cur.push(Span::styled(tok, st));
                cur_w += 1;
            }
            continue;
        }
        if cur_w + w > avail && !fresh {
            push_line(&mut cur, &mut lines);
            cur.push(Span::styled(cont_prefix.to_string(), prefix_style));
            cur_w = pw;
        }
        if pw + w > avail {
            // hard-break a very long word
            let mut piece = String::new();
            for ch in tok.chars() {
                let cw = UnicodeWidthStr::width(ch.encode_utf8(&mut [0; 4]) as &str);
                if cur_w + piece.width() + cw > avail {
                    cur.push(Span::styled(std::mem::take(&mut piece), st));
                    push_line(&mut cur, &mut lines);
                    cur.push(Span::styled(cont_prefix.to_string(), prefix_style));
                    cur_w = pw;
                }
                piece.push(ch);
            }
            cur_w += piece.width();
            cur.push(Span::styled(piece, st));
        } else {
            cur.push(Span::styled(tok, st));
            cur_w += w;
        }
        fresh = false;
    }
    if !fresh {
        push_line(&mut cur, &mut lines);
    }
    // drop empty prefix spans
    for l in &mut lines {
        l.spans.retain(|s| !s.content.is_empty());
    }
    lines
}

/// A line of code; `base` is for what has no colour of its own.
pub fn code_spans(line: &str, pieces: impl IntoIterator<Item = highlight::Piece>, base: Style, theme: &Theme) -> Vec<Span<'static>> {
    highlight::all(line, pieces).into_iter().map(|(t, kind)| Span::styled(t.to_string(), kind.map_or(base, |k| theme.code(k, base)))).collect()
}

/// Wrap plain (non-markdown) untrusted text with a first-line and continuation prefix.
pub fn wrap_plain(text: &str, first_prefix: &str, cont_prefix: &str, style: Style, prefix_style: Style, width: u16) -> Vec<Line<'static>> {
    let clean = crate::sanitize::clean(text);
    let mut out = Vec::new();
    for (i, para) in clean.split('\n').enumerate() {
        let fp = if i == 0 { first_prefix } else { cont_prefix };
        let segs = vec![(para.to_string(), style)];
        let mut ls = wrap(&segs, fp, cont_prefix, prefix_style, width.max(8) as usize);
        if ls.is_empty() {
            ls.push(Line::from(Span::styled(fp.to_string(), prefix_style)));
        }
        out.extend(ls);
    }
    out
}

/// Plain text with lists of kestrel's own, such as `  /pack     your own notes`: the space at the start of a line stays, and
/// what does not fit goes on under the text of its row.
pub fn wrap_list(text: &str, prefix: &str, style: Style, width: u16) -> Vec<Line<'static>> {
    use unicode_width::UnicodeWidthStr;
    let most = width as usize * 2 / 5;
    let mut out = Vec::new();
    for line in crate::sanitize::clean(text).split('\n') {
        let row = line.trim_start_matches(' ');
        let start = line.len() - row.len();
        // the first column ends at two spaces; a wide one would leave too little room for the text
        let column = row.find("  ").map(|i| start + row[..i].width() + row[i..].len() - row[i..].trim_start_matches(' ').len());
        let next = match column {
            Some(c) if c <= most => c,
            Some(_) => start + 2,
            None => start,
        };
        let pad = |n: usize| format!("{}{}", prefix, " ".repeat(n.min(most)));
        out.extend(wrap_plain(row, &pad(start), &pad(next), style, style, width));
    }
    out
}

#[allow(unused_assignments)] // the last flush!() resets need_blank
pub fn render(md: &str, width: u16, theme: &Theme) -> Vec<Line<'static>> {
    use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag, TagEnd, TextMergeStream};
    let md = crate::sanitize::clean(md);
    let width = width.max(8) as usize;
    let mut out: Vec<Line<'static>> = Vec::new();
    let mut segs: Vec<(String, Style)> = Vec::new();
    let mut bold = 0u32;
    let mut italic = 0u32;
    let mut heading = false;
    let mut in_code = None; // the language of the block
    let mut lists: Vec<Option<u64>> = Vec::new();
    let mut item_prefix: Option<String> = None;
    let mut need_blank = false;
    let mut link: Option<String> = None;
    let dim = Style::default().add_modifier(Modifier::DIM);

    let style_now = |bold: u32, italic: u32, heading: bool| {
        let mut st = Style::default();
        if bold > 0 || heading {
            st = st.add_modifier(Modifier::BOLD);
        }
        if italic > 0 {
            st = st.add_modifier(Modifier::ITALIC);
        }
        st
    };
    macro_rules! flush {
        () => {
            if !segs.is_empty() {
                let indent = "  ".repeat(lists.len().saturating_sub(1));
                let (first, cont) = match item_prefix.take() {
                    Some(p) => (format!("{}{}", indent, p), format!("{}{}", indent, " ".repeat(p.chars().count()))),
                    None if !lists.is_empty() => (format!("{}  ", indent), format!("{}  ", indent)),
                    None => (String::new(), String::new()),
                };
                if need_blank && !out.is_empty() {
                    out.push(Line::default());
                }
                need_blank = false;
                let hs = if heading { theme.accent().add_modifier(Modifier::BOLD) } else { Style::default() };
                let segs2: Vec<(String, Style)> = if heading { segs.iter().map(|(t, s)| (t.clone(), s.patch(hs))).collect() } else { segs.clone() };
                out.extend(wrap(&segs2, &first, &cont, theme.accent(), width));
                segs.clear();
            }
        };
    }
    for ev in TextMergeStream::new(Parser::new(&md)) {
        match ev {
            Event::Start(Tag::Heading { .. }) => heading = true,
            Event::End(TagEnd::Heading(_)) => {
                flush!();
                heading = false;
                need_blank = true;
            }
            Event::End(TagEnd::Paragraph) => {
                flush!();
                need_blank = lists.is_empty();
            }
            Event::Start(Tag::List(start)) => {
                flush!();
                if lists.is_empty() && !out.is_empty() {
                    need_blank = true;
                }
                lists.push(start);
            }
            Event::End(TagEnd::List(_)) => {
                flush!();
                lists.pop();
                need_blank = lists.is_empty();
            }
            Event::Start(Tag::Item) => {
                flush!();
                let p = match lists.last_mut() {
                    Some(Some(n)) => {
                        let p = format!("{}. ", n);
                        *n += 1;
                        p
                    }
                    _ => "• ".to_string(),
                };
                item_prefix = Some(p);
            }
            Event::End(TagEnd::Item) => flush!(),
            Event::Start(Tag::CodeBlock(kind)) => {
                flush!();
                in_code = Some(match kind {
                    CodeBlockKind::Fenced(info) => info.trim_start().split([' ', '\t', ',', '{']).next().unwrap_or("").to_string(),
                    CodeBlockKind::Indented => String::new(),
                });
                if !out.is_empty() {
                    out.push(Line::default());
                }
                need_blank = false;
            }
            Event::End(TagEnd::CodeBlock) => {
                in_code = None;
                need_blank = true;
            }
            Event::Start(Tag::Link { dest_url, .. }) => link = Some(dest_url.to_string()),
            Event::End(TagEnd::Link) => {
                if let Some(u) = link.take() {
                    let shown: String = segs.iter().rev().take(1).map(|(t, _)| t.clone()).collect();
                    if !u.is_empty() && shown != u {
                        segs.push((format!(" ({})", u), dim));
                    }
                }
            }
            Event::Start(Tag::Strong) => bold += 1,
            Event::End(TagEnd::Strong) => bold = bold.saturating_sub(1),
            Event::Start(Tag::Emphasis) => italic += 1,
            Event::End(TagEnd::Emphasis) => italic = italic.saturating_sub(1),
            Event::Text(t) if in_code.is_some() => {
                let pieces = highlight::code(in_code.as_deref().unwrap_or(""), &t);
                let mut at = 0;
                for l in t.trim_end_matches('\n').split('\n') {
                    let mut line = vec![Span::styled("│ ".to_string(), dim)];
                    match &pieces {
                        Some(p) => line.extend(code_spans(l, highlight::inside(p, at..at + l.len()), Style::default(), theme)),
                        None => line.push(Span::styled(l.to_string(), theme.accent())),
                    }
                    out.push(Line::from(line));
                    at += l.len() + 1;
                }
            }
            Event::Text(t) | Event::Html(t) | Event::InlineHtml(t) => styled_text(&t, style_now(bold, italic, heading), theme, &mut segs),
            Event::Code(t) => segs.push((t.to_string(), theme.accent())),
            Event::SoftBreak => flush!(), // chat replies use single newlines as real line breaks
            Event::HardBreak => flush!(),
            Event::Rule => {
                flush!();
                out.push(Line::from(Span::styled("─".repeat(width.min(40)), dim)));
                need_blank = true;
            }
            _ => {}
        }
    }
    flush!();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicode_width::UnicodeWidthStr;

    fn text(l: &Line) -> String {
        l.spans.iter().map(|s| s.content.as_ref()).collect()
    }
    const C: Theme = Theme { color: true };

    #[test]
    fn md_heading_bold() {
        let ls = render("# Title", 80, &C);
        assert_eq!(ls.len(), 1);
        assert_eq!(text(&ls[0]), "Title");
        assert!(ls[0].spans.iter().all(|s| s.style.add_modifier.contains(Modifier::BOLD)));
    }

    #[test]
    fn md_list_and_code() {
        let ls = render("- a\n- b\n\n```\nx=1\n```", 80, &C);
        let t: Vec<String> = ls.iter().map(text).collect();
        assert_eq!(t, vec!["• a", "• b", "", "│ x=1"]);
    }

    #[test]
    fn md_code_has_colours() {
        let md = "```rust\n// \u{1b}[31mnote\nlet a = \"b\";\n```";
        let ls = render(md, 80, &C);
        assert_eq!(ls.iter().map(text).collect::<Vec<_>>(), ["│ // note", "│ let a = \"b\";"]);
        let fg = |i: usize, t: &str| ls[i].spans.iter().find(|s| s.content == t).unwrap_or_else(|| panic!("{t}: {ls:?}")).style;
        assert!(fg(0, "// note").add_modifier.contains(Modifier::DIM));
        assert_eq!((fg(1, "let").fg, fg(1, "\"b\"").fg, fg(1, " a = ").fg), (Some(Color::Magenta), Some(Color::Green), None));
        assert!(render(md, 80, &Theme { color: false }).iter().flat_map(|l| &l.spans).all(|s| s.style.fg.is_none()));
        assert_eq!(render("```go\nlet a\n```", 80, &C)[0].spans[1].style, C.accent(), "another language is as it was");
    }

    #[test]
    fn md_citation_colored() {
        let ls = render("see [n3]", 80, &C);
        let sp = ls[0].spans.iter().find(|s| s.content == "[n3]").expect("citation span");
        assert!(sp.style.fg.is_some());
        let ls2 = render("see [n3]", 80, &Theme { color: false });
        let sp2 = ls2[0].spans.iter().find(|s| s.content == "[n3]").expect("citation span");
        assert!(sp2.style.fg.is_none());
    }

    #[test]
    fn md_escape_inert() {
        let ls = render("hi \x1b[2J", 80, &C);
        let all: String = ls.iter().map(text).collect();
        assert!(!all.contains('\x1b'));
        assert_eq!(all.trim_end(), "hi");
    }

    #[test]
    fn md_newline_is_line_break() {
        let t: Vec<String> = render("first line\nsecond line", 80, &C).iter().map(text).collect();
        assert_eq!(t, vec!["first line", "second line"]);
    }

    #[test]
    fn md_link_keeps_url() {
        let all: String = render("see [docs](https://example.org/x)", 80, &C).iter().map(text).collect();
        assert!(all.contains("docs") && all.contains("https://example.org/x"), "{}", all);
    }

    #[test]
    fn a_list_keeps_its_columns() {
        let rows = |t: &str, w| wrap_list(t, "  ", Style::default(), w).iter().map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect::<String>()).collect::<Vec<_>>();
        assert_eq!(rows("Commands:\n  /pack     your own notes for a subject", 36), ["  Commands:", "    /pack     your own notes for a", "              subject"]);
        // a wide first column, and a line without columns
        assert_eq!(rows("  /mode chat|auto|web   switch the mode", 30), ["    /mode chat|auto|web   ", "      switch the mode"].map(|l| if l.ends_with("   ") { l.trim_end() } else { l }));
        assert_eq!(rows("     one two three four", 20), ["       one two three", "       four"]);
        assert_eq!(rows("a\n\nb", 20), ["  a", "  ", "  b"]);
        assert!(rows(&format!("{}x {}", " ".repeat(70), "y".repeat(50)), 24).iter().all(|l| l.chars().count() <= 24));
    }

    #[test]
    fn md_wraps_to_width() {
        let para = vec!["word"; 30].join(" ");
        let ls = render(&para, 20, &C);
        assert!(ls.len() > 1);
        assert!(ls.iter().all(|l| text(l).width() <= 20), "{:?}", ls.iter().map(text).collect::<Vec<_>>());
    }
}
