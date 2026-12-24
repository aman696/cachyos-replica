//! Markdown to HTML for the page. The text comes from Qwen, the web or files: everything is escaped, raw HTML is shown as text.

use super::code;
use pulldown_cmark::{Alignment, CodeBlockKind, Event, LinkType, Options, Parser, Tag, TagEnd, TextMergeStream};
use std::ops::Range;

/// Deeper nesting keeps its text but gets no tags.
const MAX_DEPTH: usize = 32;

pub(super) fn esc(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
}

/// The address, if a link to it is allowed.
fn safe_url(url: &str) -> Option<&str> {
    let url = url.trim();
    if url.chars().any(char::is_control) {
        return None;
    }
    let starts = |p: &str| url.get(..p.len()).is_some_and(|s| s.eq_ignore_ascii_case(p));
    // with "//": a bare "http:x" would be an address inside the app
    (starts("http://") || starts("https://") || starts("mailto:")).then_some(url)
}

fn open_link(url: &str, out: &mut String) {
    out.push_str("<a href=\"");
    esc(url, out);
    out.push_str("\" target=\"_blank\" rel=\"noopener noreferrer\">");
}

/// May an allowed address become a link? Not to a `.onion` host: the normal browser would show the user's real IP.
/// Not with other than ASCII in the host either: the browser folds many such letters into "onion".
fn linkable(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once(':') else { return false };
    let host = if scheme.eq_ignore_ascii_case("mailto") {
        let to = rest.split('?').next().unwrap_or("");
        to.rsplit('@').next().unwrap_or("")
    } else {
        // browsers skip more slashes and read `\` as `/`
        let authority = rest.trim_start_matches(['/', '\\']).split(['/', '\\', '?', '#']).next().unwrap_or("");
        let host = authority.rsplit('@').next().unwrap_or("");
        host.split(':').next().unwrap_or("")
    };
    let host = percent_decode(host).to_ascii_lowercase();
    let end = host.iter().rposition(|&b| b != b'.' && b != b' ').map_or(0, |i| i + 1);
    let host = &host[..end];
    host.is_ascii() && host != b"onion" && !host.ends_with(b".onion")
}

fn percent_decode(s: &str) -> Vec<u8> {
    let hex = |b: u8| (b as char).to_digit(16);
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match (b[i], b.get(i + 1).and_then(|&c| hex(c)), b.get(i + 2).and_then(|&c| hex(c))) {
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
    out
}

/// Where the first bare address in a word starts: `http(s)://`, or a host ending in `.onion`.
fn address_start(word: &str) -> Option<usize> {
    let low = word.to_ascii_lowercase();
    let b = low.as_bytes();
    let scheme = [low.find("http://"), low.find("https://")].into_iter().flatten().min();
    let host_byte = |c: &u8| c.is_ascii_alphanumeric() || b".-_".contains(c);
    let onion = low.match_indices(".onion").find_map(|(i, m)| {
        let end = i + m.len();
        let goes_on = match b.get(end) {
            Some(b'.') => b.get(end + 1).is_some_and(u8::is_ascii_alphanumeric),
            Some(c) => c.is_ascii_alphanumeric() || b"-_".contains(c),
            None => false,
        };
        if goes_on || i == 0 || !host_byte(&b[i - 1]) {
            return None;
        }
        Some(b[..i].iter().rposition(|c| !host_byte(c)).map_or(0, |p| p + 1))
    });
    [scheme, onion].into_iter().flatten().min()
}

/// The address without the punctuation of the sentence around it.
fn trim_address(a: &str) -> &str {
    let count = |c: char| a.matches(c).count();
    // closing brackets without an opening one
    let mut extra = [(')', count(')').saturating_sub(count('('))), (']', count(']').saturating_sub(count('['))), ('}', count('}').saturating_sub(count('{')))];
    let mut a = a;
    while let Some(c) = a.chars().next_back() {
        let drop = ".,;:!?'*_~".contains(c) || extra.iter_mut().any(|(close, n)| *close == c && *n > 0 && { *n -= 1; true });
        if !drop {
            break;
        }
        a = &a[..a.len() - c.len_utf8()];
    }
    a
}

pub(super) fn address_span(address: &str, out: &mut String) {
    out.push_str("<span class=\"address\">");
    esc(address, out);
    out.push_str("</span>");
}

/// Where the bare addresses in a text are.
pub(super) fn addresses(text: &str) -> Vec<Range<usize>> {
    let (mut out, mut at) = (Vec::new(), 0);
    for piece in text.split_inclusive(|c: char| c.is_whitespace() || "<>\"`|".contains(c)) {
        if let Some(i) = address_start(piece) {
            let word = piece[i..].trim_end_matches(|c: char| c.is_whitespace() || "<>\"`|".contains(c));
            out.push(at + i..at + i + trim_address(word).len());
        }
        at += piece.len();
    }
    out
}

/// Escaped text in which every bare address is marked.
fn mark_addresses(text: &str, out: &mut String) {
    let mut at = 0;
    for a in addresses(text) {
        esc(&text[at..a.start], out);
        address_span(&text[a.clone()], out);
        at = a.end;
    }
    esc(&text[at..], out);
}

/// Is the address of a link worth showing as text? Not `javascript:`, `data:` and the like.
fn shown(url: &str) -> bool {
    safe_url(url).is_some() || address_start(url).is_some() || !url.split('/').next().unwrap_or("").contains(':')
}

/// After the text of a link that is none: its address, or only that if the text was the address.
fn finish_address(out: &mut String, start: usize, address: &str) {
    let mut plain = String::new();
    esc(address, &mut plain);
    let mut marked = String::new();
    address_span(address, &mut marked);
    let text = &out[start..];
    if text == plain || text == marked || text.is_empty() {
        out.truncate(start);
    } else {
        out.push(' ');
    }
    out.push_str(&marked);
}

/// Stops lines like `>>>>…` or `- - - …`: the parser walks every open block on every line, so depth costs time.
pub(super) fn limit_nesting(md: &str) -> std::borrow::Cow<'_, str> {
    let b = md.as_bytes();
    let mut cuts = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let (mut markers, mut column) = (0, 0);
        while i < b.len() && b[i] != b'\n' {
            let space_at = |j: usize| matches!(b.get(j), None | Some(b' ' | b'\t' | b'\n'));
            let len = match b[i] {
                b' ' => {
                    column += 1;
                    i += 1;
                    continue;
                }
                b'\t' => {
                    column += 4;
                    i += 1;
                    continue;
                }
                b'>' => 1,
                b'-' | b'*' | b'+' if space_at(i + 1) => 1,
                b'0'..=b'9' => {
                    let n = b[i..].iter().take(10).take_while(|c| c.is_ascii_digit()).count();
                    if !(matches!(b.get(i + n), Some(b'.' | b')')) && space_at(i + n + 1)) {
                        break;
                    }
                    n + 1
                }
                b'[' if b.get(i + 1) == Some(&b'^') => match b[i..].iter().take(64).position(|&c| c == b']') {
                    Some(n) if b.get(i + n + 1) == Some(&b':') => n + 2,
                    _ => break,
                },
                _ => break,
            };
            if markers >= MAX_DEPTH || column > 4 * MAX_DEPTH {
                // a backslash makes the marker plain text; before a number it goes to the '.'
                cuts.push(if b[i].is_ascii_digit() { i + len - 1 } else { i });
                break;
            }
            markers += 1;
            column += len;
            i += len;
        }
        i += b[i..].iter().position(|&c| c == b'\n').map_or(b.len() - i, |n| n + 1);
    }
    if cuts.is_empty() {
        return md.into();
    }
    let mut out = String::with_capacity(md.len() + cuts.len());
    let mut from = 0;
    for cut in cuts {
        out.push_str(&md[from..cut]);
        out.push('\\');
        from = cut;
    }
    out.push_str(&md[from..]);
    out.into()
}

/// The language of a code fence, only harmless characters.
fn language(info: &str) -> String {
    let word = info.trim_start().split([' ', '\t', ',', '{']).next().unwrap_or("");
    word.chars().filter(|c| c.is_ascii_alphanumeric() || "+#.-".contains(*c)).take(20).collect()
}

/// An open element: what closes it. `None` if it got no tags.
type Open = Option<&'static str>;

struct Html {
    out: String,
    no_links: bool,
    address: Option<(usize, String)>, // in a link that is shown as its address: where its text starts
    open: Vec<Open>,
    links: usize, // open <a>, they must not nest
    code: Option<String>, // in a code block with tags: its language
    aligns: Vec<Alignment>,
    column: usize,
    head: bool,
    body: bool,
}

impl Html {
    fn text(&mut self, text: &str) {
        if self.code.as_ref().is_some_and(|lang| code::block(lang, text, self.no_links, &mut self.out)) {
            return;
        }
        if self.no_links { mark_addresses(text, &mut self.out) } else { esc(text, &mut self.out) }
    }

    fn push(&mut self, tag: &str, close: &'static str) {
        if self.open.len() < MAX_DEPTH {
            self.out.push_str(tag);
            self.open.push(Some(close));
        } else {
            self.open.push(None);
        }
    }

    /// For parts of a list or table: they go with their parent, whatever the depth.
    fn part(&mut self, tag: &str, close: &'static str) {
        if matches!(self.open.last(), Some(Some(_))) {
            self.out.push_str(tag);
            self.open.push(Some(close));
        } else {
            self.open.push(None);
        }
    }

    fn start(&mut self, tag: Tag) {
        match tag {
            Tag::Paragraph | Tag::HtmlBlock => self.push("<p>", "</p>"),
            Tag::Heading { level, .. } => {
                let (o, c) = match level as u8 {
                    1 => ("<h1>", "</h1>"),
                    2 => ("<h2>", "</h2>"),
                    3 => ("<h3>", "</h3>"),
                    4 => ("<h4>", "</h4>"),
                    5 => ("<h5>", "</h5>"),
                    _ => ("<h6>", "</h6>"),
                };
                self.push(o, c);
            }
            Tag::BlockQuote(_) => self.push("<blockquote>", "</blockquote>"),
            Tag::CodeBlock(kind) => {
                let lang = match kind {
                    CodeBlockKind::Fenced(info) => language(&info),
                    CodeBlockKind::Indented => String::new(),
                };
                let tag = if lang.is_empty() { "<pre><code>".to_string() } else { format!("<pre data-lang=\"{lang}\"><code>") };
                self.push(&tag, "</code></pre>");
                self.code = matches!(self.open.last(), Some(Some(_))).then_some(lang);
            }
            Tag::List(Some(1)) => self.push("<ol>", "</ol>"),
            Tag::List(Some(n)) => self.push(&format!("<ol start=\"{n}\">"), "</ol>"),
            Tag::List(None) => self.push("<ul>", "</ul>"),
            Tag::Item => self.part("<li>", "</li>"),
            Tag::Table(aligns) => {
                self.aligns = aligns;
                self.body = false;
                self.push("<div class=\"table\"><table>", "</table></div>");
            }
            Tag::TableHead => {
                self.head = true;
                self.column = 0;
                self.part("<thead><tr>", "</tr></thead>");
            }
            Tag::TableRow => {
                self.column = 0;
                if !self.body && matches!(self.open.last(), Some(Some(_))) {
                    self.body = true;
                    self.out.push_str("<tbody>");
                }
                self.part("<tr>", "</tr>");
            }
            Tag::TableCell => {
                let (name, close) = if self.head { ("th", "</th>") } else { ("td", "</td>") };
                let align = match self.aligns.get(self.column) {
                    Some(Alignment::Left) => " align=\"left\"",
                    Some(Alignment::Center) => " align=\"center\"",
                    Some(Alignment::Right) => " align=\"right\"",
                    _ => "",
                };
                self.column += 1;
                self.part(&format!("<{name}{align}>"), close);
            }
            Tag::Emphasis => self.push("<em>", "</em>"),
            Tag::Strong => self.push("<strong>", "</strong>"),
            Tag::Strikethrough => self.push("<del>", "</del>"),
            Tag::Link { link_type, dest_url, .. } => {
                let mail = link_type == LinkType::Email;
                let url = if mail { format!("mailto:{dest_url}") } else { dest_url.to_string() };
                let safe = safe_url(&url);
                let as_address = match safe {
                    _ if self.no_links => shown(&dest_url),
                    Some(u) => !linkable(u),
                    None => false,
                };
                if as_address && !dest_url.is_empty() {
                    let a = if mail || self.no_links { dest_url.to_string() } else { url.trim().to_string() };
                    self.address = Some((self.out.len(), a));
                }
                match safe {
                    Some(u) if !as_address && !self.no_links && self.links == 0 && self.open.len() < MAX_DEPTH => {
                        open_link(u, &mut self.out);
                        self.links += 1;
                        self.open.push(Some("</a>"));
                    }
                    _ => self.open.push(None),
                }
            }
            Tag::FootnoteDefinition(name) => {
                self.push("<div>", "</div>");
                if matches!(self.open.last(), Some(Some(_))) {
                    self.footnote(&name);
                }
            }
            _ => self.open.push(None),
        }
    }

    fn end(&mut self, tag: TagEnd) {
        if let Some(Some(close)) = self.open.pop() {
            if close == "</a>" {
                self.links -= 1;
            }
            if close == "</table></div>" && self.body {
                self.out.push_str("</tbody>");
            }
            self.out.push_str(close);
        }
        let address = if tag == TagEnd::Link { self.address.take() } else { None };
        if let Some((start, address)) = address {
            finish_address(&mut self.out, start, &address);
        }
        match tag {
            TagEnd::TableHead => self.head = false,
            TagEnd::CodeBlock => self.code = None,
            _ => {}
        }
    }

    fn footnote(&mut self, name: &str) {
        self.out.push_str("<sup>[");
        esc(name, &mut self.out);
        self.out.push_str("]</sup>");
    }

    /// A picture is never loaded: a link with its alt text, or with its address.
    fn image(&mut self, url: &str, alt: &str) {
        let start = self.out.len();
        let safe = safe_url(url);
        let as_address = if self.no_links { shown(url) && !url.is_empty() } else { safe.is_some_and(|u| !linkable(u)) };
        let link = safe.filter(|_| !as_address && !self.no_links && self.links == 0);
        let text = if alt.trim().is_empty() && !as_address { url } else { alt.trim() };
        if let Some(u) = link {
            open_link(u, &mut self.out);
        }
        self.text(text);
        if link.is_some() {
            self.out.push_str("</a>");
        }
        if as_address {
            finish_address(&mut self.out, start, url.trim());
        }
    }

    /// The box of a task list item; the `<li>` before it gets the class.
    fn task(&mut self, done: bool) {
        for (end, new) in [("<li>", "<li class=\"task\">"), ("<li><p>", "<li class=\"task\"><p>")] {
            if self.out.ends_with(end) {
                self.out.truncate(self.out.len() - end.len());
                self.out.push_str(new);
                break;
            }
        }
        self.out.push_str(if done { "<input type=\"checkbox\" checked disabled> " } else { "<input type=\"checkbox\" disabled> " });
    }

    /// Raw HTML as text, with its line breaks.
    fn raw(&mut self, text: &str) {
        for line in text.split_inclusive('\n') {
            self.text(line.trim_end_matches('\n'));
            if line.ends_with('\n') {
                self.out.push_str("<br>");
            }
        }
    }
}

/// Links only to http, https and mailto (`target=_blank rel="noopener noreferrer"`), pictures become links, code blocks
/// are `<pre data-lang="x"><code>`.
pub fn render(md: &str) -> String {
    to_html(md, false)
}

/// For answers from dark web research: no link at all, every address is `<span class="address">`, so that no click
/// opens it in the normal browser.
pub fn render_no_links(md: &str) -> String {
    to_html(md, true)
}

fn to_html(md: &str, no_links: bool) -> String {
    let clean = crate::sanitize::clean(md);
    let md = limit_nesting(&clean);
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS | Options::ENABLE_FOOTNOTES;
    let mut h = Html { out: String::with_capacity(md.len() * 2), no_links, address: None, open: Vec::new(), links: 0, code: None, aligns: Vec::new(), column: 0, head: false, body: false };
    // inside a picture: its address, the alt text so far, and how many pictures are inside it
    let mut picture: Option<(String, String, usize)> = None;
    for event in TextMergeStream::new(Parser::new_ext(&md, options)) {
        if let Some((url, alt, inner)) = &mut picture {
            match event {
                Event::Start(Tag::Image { .. }) => *inner += 1,
                Event::End(TagEnd::Image) if *inner > 0 => *inner -= 1,
                Event::End(TagEnd::Image) => {
                    h.image(url, alt);
                    picture = None;
                }
                Event::Text(t) | Event::Code(t) | Event::InlineHtml(t) => alt.push_str(&t),
                Event::SoftBreak | Event::HardBreak => alt.push(' '),
                _ => {}
            }
            continue;
        }
        match event {
            Event::Start(Tag::Image { dest_url, .. }) => picture = Some((dest_url.to_string(), String::new(), 0)),
            Event::Start(tag) => h.start(tag),
            Event::End(tag) => h.end(tag),
            Event::Text(t) | Event::InlineMath(t) | Event::DisplayMath(t) => h.text(&t),
            Event::Code(t) => {
                h.out.push_str("<code>");
                h.text(&t);
                h.out.push_str("</code>");
            }
            Event::Html(t) | Event::InlineHtml(t) => h.raw(&t),
            // a single newline is a line break in chat answers, as in the terminal
            Event::SoftBreak | Event::HardBreak => h.out.push_str("<br>"),
            Event::Rule => h.out.push_str("<hr>"),
            Event::FootnoteReference(name) => h.footnote(&name),
            Event::TaskListMarker(done) => h.task(done),
        }
    }
    h.out
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    const NAMES: [&str; 26] = [
        "p", "h1", "h2", "h3", "h4", "h5", "h6", "blockquote", "pre", "code", "ul", "ol", "li", "div", "table", "thead", "tbody", "tr", "th", "td", "em", "strong",
        "del", "a", "sup", "span",
    ];
    pub const COLOURS: [&str; 9] = ["c-key", "c-str", "c-num", "c-note", "c-fn", "c-type", "c-const", "c-prop", "c-attr"];
    const VOID: [&str; 3] = ["br", "hr", "input"];

    /// Tags are balanced, only known names and attributes appear, no `<` or `>` stands alone.
    fn check(html: &str) {
        let mut open: Vec<&str> = Vec::new();
        let mut rest = html;
        while let Some(i) = rest.find('<') {
            assert!(!rest[..i].contains(['>', '"', '\'']), "bare character in {html:?}");
            let j = rest[i..].find('>').unwrap_or_else(|| panic!("open < in {html:?}")) + i;
            let tag = &rest[i + 1..j];
            rest = &rest[j + 1..];
            if let Some(name) = tag.strip_prefix('/') {
                assert_eq!(open.pop(), Some(name), "unbalanced {html:?}");
                continue;
            }
            let (name, mut attrs) = tag.split_once(' ').unwrap_or((tag, ""));
            assert!(NAMES.contains(&name) || VOID.contains(&name), "tag {name} in {html:?}");
            assert!(name != "a" || !open.contains(&"a"), "nested links {html:?}");
            while !attrs.is_empty() {
                let end = attrs.find([' ', '=']).unwrap_or(attrs.len());
                let key = &attrs[..end];
                attrs = &attrs[end..];
                let mut value = "";
                if let Some(v) = attrs.strip_prefix("=\"") {
                    let q = v.find('"').expect("quote");
                    value = &v[..q];
                    attrs = &v[q + 1..];
                }
                attrs = attrs.trim_start();
                assert!(!value.contains(['<', '\'']), "value {value:?}");
                match key {
                    "href" => assert!(safe_url(value).is_some_and(linkable), "href {value:?}"),
                    "target" => assert_eq!(value, "_blank"),
                    "rel" => assert_eq!(value, "noopener noreferrer"),
                    "class" => assert!(["table", "task", "address"].contains(&value) || (name == "span" && COLOURS.contains(&value))),
                    "align" => assert!(["left", "center", "right"].contains(&value)),
                    "data-lang" => assert!(value.len() <= 20 && value.chars().all(|c| c.is_ascii_alphanumeric() || "+#.-".contains(c))),
                    "start" => assert!(value.parse::<u64>().is_ok()),
                    "type" => assert_eq!(value, "checkbox"),
                    "checked" | "disabled" => assert_eq!(name, "input"),
                    _ => panic!("attribute {key} in {html:?}"),
                }
            }
            if !VOID.contains(&name) {
                open.push(name);
            }
        }
        assert!(!rest.contains(['>', '"', '\'']), "bare character in {html:?}");
        assert!(open.is_empty(), "left open {open:?} in {html:?}");
    }

    fn ok(md: &str) -> String {
        let h = render(md);
        check(&h);
        h
    }

    const A: &str = "target=\"_blank\" rel=\"noopener noreferrer\">";

    #[test]
    fn normal_text() {
        assert_eq!(ok("# T\n\nsome *a* **b** ~~c~~ `d<e`"), "<h1>T</h1><p>some <em>a</em> <strong>b</strong> <del>c</del> <code>d&lt;e</code></p>");
        assert_eq!(ok("###### six"), "<h6>six</h6>");
        assert_eq!(ok("one\ntwo  \nthree\n\n---"), "<p>one<br>two<br>three</p><hr>");
        assert_eq!(ok("> q"), "<blockquote><p>q</p></blockquote>");
        assert_eq!(ok("$a^2$ and [n3]"), "<p>$a^2$ and [n3]</p>");
        assert_eq!(ok(""), "");
    }

    #[test]
    fn lists() {
        assert_eq!(ok("- a\n  - b\n- c"), "<ul><li>a<ul><li>b</li></ul></li><li>c</li></ul>");
        assert_eq!(ok("3. a\n\n4. b"), "<ol start=\"3\"><li><p>a</p></li><li><p>b</p></li></ol>");
        assert_eq!(ok("1. a"), "<ol><li>a</li></ol>");
        assert_eq!(
            ok("- [x] a\n- [ ] b"),
            "<ul><li class=\"task\"><input type=\"checkbox\" checked disabled> a</li><li class=\"task\"><input type=\"checkbox\" disabled> b</li></ul>"
        );
        assert!(ok("- [ ] a\n\n- [ ] b").starts_with("<ul><li class=\"task\"><p><input"));
    }

    #[test]
    fn code_and_tables() {
        assert_eq!(ok("```html\n<b>\n```"), "<pre data-lang=\"html\"><code>&lt;b&gt;\n</code></pre>");
        assert_eq!(ok("    x"), "<pre><code>x</code></pre>");
        assert_eq!(ok("```c++ title\n```"), "<pre data-lang=\"c++\"><code></code></pre>");
        assert_eq!(
            ok("|a|b|c|\n|:-|:-:|--:|\n|1|2|3|"),
            "<div class=\"table\"><table><thead><tr><th align=\"left\">a</th><th align=\"center\">b</th><th align=\"right\">c</th></tr></thead>\
             <tbody><tr><td align=\"left\">1</td><td align=\"center\">2</td><td align=\"right\">3</td></tr></tbody></table></div>"
        );
        assert_eq!(ok("|a|\n|-|"), "<div class=\"table\"><table><thead><tr><th>a</th></tr></thead></table></div>");
        assert_eq!(ok("x[^1]\n\n[^1]: y"), "<p>x<sup>[1]</sup></p><div><sup>[1]</sup><p>y</p></div>");
    }

    #[test]
    fn links() {
        assert_eq!(ok("[x](https://e.org/a?b=1&c=2)"), format!("<p><a href=\"https://e.org/a?b=1&amp;c=2\" {A}x</a></p>"));
        assert_eq!(ok("<HTTP://e.org>"), format!("<p><a href=\"HTTP://e.org\" {A}HTTP://e.org</a></p>"));
        assert_eq!(ok("<a@e.org>"), format!("<p><a href=\"mailto:a@e.org\" {A}a@e.org</a></p>"));
        assert_eq!(ok("![cat](https://e.org/c.png)"), format!("<p><a href=\"https://e.org/c.png\" {A}cat</a></p>"));
        assert_eq!(ok("![](https://e.org/c.png)"), format!("<p><a href=\"https://e.org/c.png\" {A}https://e.org/c.png</a></p>"));
        assert_eq!(ok("[![i](https://e.org/i)](https://e.org/l)"), format!("<p><a href=\"https://e.org/l\" {A}i</a></p>"));
        assert_eq!(ok("![a ![b](https://e.org/b) **c**](x.png)"), "<p>a b c</p>");
    }

    fn closed(md: &str) -> String {
        let h = render_no_links(md);
        check(&h);
        assert!(!h.contains("<a ") && !h.contains("href"), "{md:?} gave {h:?}");
        h
    }

    fn span(a: &str) -> String {
        format!("<span class=\"address\">{a}</span>")
    }

    #[test]
    fn onion_is_never_a_link() {
        let spellings = [
            "http://abc.onion", "HTTPS://ABC.ONION/x", "http://abc.onion.", "http://abc.onion..:80/", "http://abc.onion:8080", "http://u:p@abc.onion/",
            "http://e.org@abc.onion", "http://abc%2Eonion", "http://abc.%6Fnion/", "http://abc.on%69on", "http:///abc.onion", "http://\\\\abc.onion",
            "http://abc.onion?q", "http://abc.onion#f", "http://abc。onion", "http://abc.ｏｎｉｏｎ", "http://abc.on\u{ad}ion", "http://abc.%EF%BD%8Fnion",
            "http://onion", "mailto:a@abc.onion", "mailto:a@abc.onion?subject=x", "http://abc.onion\\\\@e.org",
        ];
        for u in spellings {
            for md in [format!("[x](<{u}>)"), format!("<{u}>"), format!("![x](<{u}>)"), format!("[x][r]\n\n[r]: <{u}>")] {
                let h = ok(&md);
                assert!(!h.contains("href"), "{md:?} gave {h:?}");
                closed(&md);
            }
        }
        for u in ["https://e.org/abc.onion", "https://abc.onion.ly/", "https://onion.org", "https://e.org/?u=http://a.onion", "https://abc.onion@e.org/", "mailto:abc.onion@e.org"] {
            assert!(ok(&format!("[x]({u})")).contains("href"), "{u}");
        }
        assert_eq!(ok("[x](http://a.onion/p)"), format!("<p>x {}</p>", span("http://a.onion/p")));
        assert_eq!(ok("<http://a.onion/>"), format!("<p>{}</p>", span("http://a.onion/")));
        assert_eq!(ok("![](http://a.onion/i.png)"), format!("<p>{}</p>", span("http://a.onion/i.png")));
        assert_eq!(ok("<a@b.onion>"), format!("<p>{}</p>", span("a@b.onion")));
    }

    #[test]
    fn no_links_marks_every_address() {
        assert_eq!(closed("[x](https://e.org/?a&b)"), format!("<p>x {}</p>", span("https://e.org/?a&amp;b")));
        assert_eq!(closed("<https://e.org>"), format!("<p>{}</p>", span("https://e.org")));
        assert_eq!(closed("[https://e.org](https://e.org)"), format!("<p>{}</p>", span("https://e.org")));
        assert_eq!(closed("![pic](/i.png)"), format!("<p>pic {}</p>", span("/i.png")));
        assert_eq!(closed("[x](javascript:alert(1))"), "<p>x</p>");
        assert_eq!(closed("see http://a.onion/p?q=1, ok"), format!("<p>see {}, ok</p>", span("http://a.onion/p?q=1")));
        assert_eq!(closed("(HTTPS://e.org/a_(b)). x"), format!("<p>({}). x</p>", span("HTTPS://e.org/a_(b)")));
        assert_eq!(closed("at abc.onion."), format!("<p>at {}.</p>", span("abc.onion")));
        assert_eq!(closed("**AbC.OnIoN:80/x**!"), format!("<p><strong>{}</strong>!</p>", span("AbC.OnIoN:80/x")));
        assert_eq!(closed("`abc.onion/x`"), format!("<p><code>{}</code></p>", span("abc.onion/x")));
        assert_eq!(closed("```\nabc.onion\n```"), format!("<pre><code>{}\n</code></pre>", span("abc.onion")));
        assert_eq!(closed("<b>abc.onion</b>"), format!("<p>&lt;b&gt;{}&lt;/b&gt;</p>", span("abc.onion")));
        for text in ["a.onions", "the .onion network", "abc.onion.ly", "my_onion", "e.org/page"] {
            assert!(!closed(text).contains("span"), "{text}");
        }
        for (i, _) in RICH.char_indices() {
            closed(&RICH[..i]);
            closed(&RICH[i..]);
        }
    }

    #[test]
    fn attacks() {
        let bad = [
            "[x](javascript:alert(1))", "[x](JaVaScRiPt:alert(1))", "[x](  javascript:alert(1))", "[x](<\tjavascript:alert(1)>)", "[x](java&#9;script:alert(1))",
            "[x](java&#x0A;script:alert(1))", "[x](&#106;avascript:alert(1))", "[x](javascript&colon;alert(1))", "[x](%6Aavascript:alert(1))", "[x](&#1;javascript:x)",
            "<javascript:alert(1)>", "[x][r]\n\n[r]: javascript:alert(1)", "[x](vbscript:x)", "[x](data:text/html,<script>alert(1)</script>)", "[x](<data:text/html;base64,AAAA>)",
            "![x](javascript:alert(1))", "![x](data:image/svg+xml,<svg>)", "[x](file:///etc/passwd)", "[x](/api/do)", "[x](//evil.example)", "[x](http:api/do)",
            "[x](http://a&#10;b)",
        ];
        for s in bad {
            let h = ok(s);
            assert!(!h.contains("href"), "{s:?} gave {h:?}");
        }
        let text = [
            "<script>alert(1)</script>", "<img src=x onerror=alert(1)>", "a <b onclick=\"x()\">c</b>", "# <iframe src=//e>", "|<script>|\n|-|\n|<svg/onload=1>|",
            "- <style>*{}</style>", "<!-- <script> -->", "<!DOCTYPE x>", "<?php ?>", "<![CDATA[<x>]]>", "```\"><script>\n</code></pre><script>\n```",
            "```x\" onmouseover=\"a\n```", "`</code><script>`", "![\"><script>](https://e.org)", "[^<script>]\n\n[^<script>]: <script>", "&lt;script&gt;",
            "[a](https://e.org/\"onmouseover=\"x)", "[a](https://e.org/'><script>)", "[a](<https://e.org/\"><script>>)", "[a](https://e.org \"\\\" onclick=x\")",
            "<https://e.org/\"x>", "<a href=\"javascript:x\">y</a>",
        ];
        for s in text {
            let h = ok(s); // the checker refuses any tag or attribute that is not ours
            assert!(!h.contains("<script") && !h.contains("<img"), "{h:?}");
        }
        assert_eq!(ok("<b>x</b>"), "<p>&lt;b&gt;x&lt;/b&gt;</p>");
        assert_eq!(ok("<div>\na\n</div>"), "<p>&lt;div&gt;<br>a<br>&lt;/div&gt;</p>");
        assert_eq!(language("x\"><i>"), "xi");
        assert_eq!(language(&"a".repeat(50)).len(), 20);
        assert!(!ok("a\u{0}b\u{1b}[2J\u{202e}c").contains(['\u{0}', '\u{1b}', '\u{202e}']));
    }

    const RICH: &str = "# H *e **s*** ~~d~~\n\n> quote\n> - [x] task [l](https://e.org \"t\") ![i](https://e.org/i.png)\n>\n> ```rust\n> fn x() {}\n\n\
        1. one\n\n   two\n2) - n\n\n| a | b |\n|:--|--:|\n| `c` | [d](javascript:x) |\n\n<div onclick=x>\n<em>html</em>\n\nfoot[^n] <i>x</i> <a@e.org>\n\n\
        [^n]: note **bold [link <https://e.org/a>](https://e.org)**\n\n---\n[r]: https://e.org\n[r] héllo 日本 & \"q\" 'q'\n\n~~~py\nopen";

    #[test]
    fn every_prefix_is_well_formed() {
        for (i, _) in RICH.char_indices() {
            ok(&RICH[..i]);
            ok(&RICH[i..]);
        }
        ok(RICH);
    }

    #[test]
    fn deep_nesting_stops() {
        for unit in [">", "> ", "- ", "1. ", "*a **", "[", "![", "_", "~~", "[^a]: "] {
            let h = ok(&format!("{}x{}", unit.repeat(10_000), "](u)".repeat(100)));
            assert!(h.matches("<blockquote>").count() <= MAX_DEPTH);
        }
        let mixed = format!("{}|a|\n{}|-|\n{}|b|", "> ".repeat(40), "> ".repeat(40), "> ".repeat(40));
        assert!(!ok(&mixed).contains("<table"));
        for n in MAX_DEPTH - 6..MAX_DEPTH + 2 {
            let q = "> ".repeat(n);
            ok(&format!("{q}- [x] a\n{q}\n{q}|a|\n{q}|-|\n{q}|b|\n{q}\n{q}[^f]: [l](https://e.org)"));
        }
    }

    /// Run in a debug build, so the limit is wide.
    #[test]
    fn big_input_is_quick() {
        let plain = RICH.replace("~~~py\nopen", "").repeat(200_000 / RICH.len() + 1);
        let shapes = [
            plain,
            "[".repeat(200_000),
            "*a_ ".repeat(50_000),
            "`".repeat(200_000),
            "<a ".repeat(60_000),
            "[x](".repeat(50_000),
            format!("{}\n{}", "> ".repeat(2_000), "a\n".repeat(20_000)),
            format!("{}a\n{}", "- ".repeat(2_000), "\n".repeat(100_000)),
            format!("{}\n{}\n{}", "|a".repeat(3_000), "|-".repeat(3_000), "|b|\n".repeat(20_000)),
        ];
        let containers = [
            format!("{}x\n{}", ">".repeat(100_000), "a\n".repeat(50_000)),
            format!("{}a\n{}", "- ".repeat(10_000), "  b\n".repeat(45_000)),
            format!("{}a\n{}", "> - ".repeat(10_000), "> x\n".repeat(40_000)),
            format!("{}a\n{}", "1. ".repeat(10_000), "\n".repeat(150_000)),
            (1..300).map(|i| format!("{}{}a\n", " ".repeat(i * 4), "- ".repeat(30))).collect::<String>() + &"\n".repeat(50_000),
        ];
        let marks = ["abc.onion.".repeat(20_000), ".onion".repeat(30_000), format!("http://a{}", ")".repeat(100_000))];
        for s in shapes.into_iter().chain(containers).chain(marks) {
            let t = Instant::now();
            check(&render_no_links(&s));
            let h = render(&s);
            let took = t.elapsed();
            check(&h);
            assert!(took < Duration::from_secs(2), "{:?} for {:?}", took, &s[..20]);
        }
    }
}
