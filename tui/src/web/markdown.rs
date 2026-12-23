//! A web page as Markdown, with the crate html2markdown. The page is hostile input, so the crate never sees it: it gets
//! small, well-formed HTML made here from the tags that matter for reading (headings, lists, tables, code). Links and
//! images are left out: `links` shows addresses, and in the text they would only fill the context.

/// Elements open at the same time; deeper ones only start a new line.
const DEPTH: usize = 40;
/// A table is written in columns if this many characters are surely enough for it, else line by line.
const TABLE_MAX: usize = 4_000_000;
/// Longest cell in columns: longer ones are layout or prose.
const CELL_MAX: usize = 600;
/// Largest colspan and rowspan.
const SPAN_MAX: u32 = 50;

/// A page in pieces, without scripts, comments and the like.
#[derive(Debug)]
pub(super) enum Piece {
    /// Raw text of the page (its entities are not decoded yet): from, to.
    Text(usize, usize),
    /// `num`: start of an ol. `span`: colspan and rowspan of a cell.
    Open { tag: Tag, num: u32, span: (u32, u32), lang: String },
    Close(Tag),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Tag {
    Ul,
    Ol,
    Li,
    Quote,
    Table,
    Tr,
    Cell(bool), // th?
    Pre,
    Code,
    H(u8),
    Br,
    /// Starts a new line, no more.
    Block,
}

pub(super) fn tag(name: &str) -> Option<Tag> {
    Some(match name {
        "ul" => Tag::Ul,
        "ol" => Tag::Ol,
        "li" => Tag::Li,
        "blockquote" => Tag::Quote,
        "table" => Tag::Table,
        "tr" => Tag::Tr,
        "td" => Tag::Cell(false),
        "th" => Tag::Cell(true),
        "pre" => Tag::Pre,
        "code" => Tag::Code,
        "br" => Tag::Br,
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => Tag::H(name.as_bytes()[1] - b'0'),
        "p" | "div" | "section" | "article" | "header" | "main" | "aside" | "dd" | "dt" | "dl" | "figure" | "figcaption" | "details" | "summary" | "hr"
        | "caption" => Tag::Block,
        _ => return None,
    })
}

/// The piece for the start tag `inner` (`td colspan="2"`).
pub(super) fn open(tag: Tag, inner: &str) -> Piece {
    let attr = |name: &str| attribute(inner, name);
    let num = |name: &str| attr(name).and_then(|v| v.trim().parse::<u32>().ok()).unwrap_or(1);
    let (mut start, mut span, mut lang) = (1, (1, 1), String::new());
    match tag {
        Tag::Ol => start = num("start").min(999_999),
        Tag::Cell(_) => span = (num("colspan").clamp(1, SPAN_MAX), num("rowspan").clamp(1, SPAN_MAX)),
        Tag::Pre | Tag::Code => {
            let class = attr("class").unwrap_or_default();
            let name = class.split_ascii_whitespace().find_map(|c| ["language-", "lang-", "highlight-source-"].iter().find_map(|p| c.strip_prefix(p)));
            lang = name.unwrap_or("").chars().take(20).filter(|c| c.is_ascii_alphanumeric() || "+#-".contains(*c)).collect();
        }
        _ => {}
    }
    Piece::Open { tag, num: start, span, lang }
}

/// The value of an attribute in a start tag.
fn attribute(inner: &str, name: &str) -> Option<String> {
    let low = inner.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = low[from..].find(name) {
        let at = from + i;
        from = at + name.len();
        let rest = inner[from..].trim_start();
        if !low[..at].ends_with(|c: char| c.is_ascii_whitespace() || c == '"' || c == '\'') || !rest.starts_with('=') {
            continue;
        }
        let v = rest[1..].trim_start();
        let end = match v.chars().next()? {
            q @ ('"' | '\'') => return v[1..].split(q).next().map(str::to_string),
            _ => v.find(|c: char| c.is_ascii_whitespace()).unwrap_or(v.len()),
        };
        return Some(v[..end].to_string());
    }
    None
}

/// What is known about a table before it is written.
#[derive(Default)]
struct Table {
    rows: usize,
    cols: usize,
    cell: usize,
    longest: usize,
    /// Cells that earlier rows put into this one and the next ones.
    cover: std::collections::VecDeque<usize>,
    /// Cells of this row so far.
    now: usize,
    layout: bool,
}

impl Table {
    fn row(&mut self) {
        self.rows += 1;
        self.now = self.cover.pop_front().unwrap_or(0);
        self.cell = 0;
    }

    fn in_columns(&self) -> bool {
        let size = (self.rows + 2).saturating_mul(self.cols).saturating_mul(self.longest + 3);
        !self.layout && self.rows > 1 && self.cols > 1 && self.longest <= CELL_MAX && size <= TABLE_MAX
    }
}

/// Which tables of the page are written in columns: for each `<table>` in turn.
fn tables(pieces: &[Piece]) -> Vec<bool> {
    let mut all: Vec<Table> = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    for p in pieces {
        if let Piece::Open { tag: Tag::Table, .. } = p {
            if let Some(t) = open.last() {
                all[*t].layout = true;
            }
            open.push(all.len());
            all.push(Table::default());
            continue;
        }
        let Some(t) = open.last().map(|t| &mut all[*t]) else { continue };
        match p {
            Piece::Text(a, b) => {
                t.cell += b - a;
                t.longest = t.longest.max(t.cell);
            }
            Piece::Open { tag: Tag::Tr, .. } => t.row(),
            Piece::Open { tag: Tag::Cell(_), span: (w, h), .. } => {
                if t.rows == 0 {
                    t.row();
                }
                t.cell = 0;
                t.now += *w as usize;
                t.cols = t.cols.max(t.now);
                for i in 0..*h as usize - 1 {
                    if t.cover.len() == i {
                        t.cover.push_back(0);
                    }
                    t.cover[i] += *w as usize;
                }
            }
            Piece::Open { tag: Tag::Pre | Tag::H(_), .. } => t.layout = true,
            Piece::Close(Tag::Table) => {
                open.pop();
            }
            _ => {}
        }
    }
    all.iter().map(Table::in_columns).collect()
}

#[derive(Clone, Copy, PartialEq)]
enum El {
    Ul,
    Ol,
    /// Has it text? And did a new line start after it?
    Li(bool, bool),
    Quote,
    Table,
    Tr,
    Cell(bool),
    Pre(bool), // with <code class> inside
    H(u8),
    P,
    Code,
}

/// Writes the small HTML. Every element that it opens is closed again, in order.
#[derive(Default)]
struct Writer {
    out: String,
    open: Vec<El>,
}

/// Characters with a meaning in Markdown are hidden from the crate as private ones: it would write a\_b for a_b, which
/// neither `find` nor Qwen would take for the name in the page.
const HIDDEN: &str = "\\`*_[]<>!&~#+-=.)";

fn hide(c: char) -> char {
    if HIDDEN.contains(c) { char::from_u32(0xe000 + c as u32).unwrap_or(c) } else { c }
}

fn show(c: char) -> char {
    match c as u32 {
        n @ 0xe000..=0xe07f => (n - 0xe000) as u8 as char,
        _ => c,
    }
}

/// The page's own private characters are icons of its fonts; none may pass for a hidden one.
fn own(c: char) -> bool {
    !('\u{e000}'..='\u{f8ff}').contains(&c)
}

impl Writer {
    fn push(&mut self, e: El) {
        match e {
            El::Ul => self.out.push_str("<ul>"),
            El::Ol => self.out.push_str("<ol>"),
            El::Li(..) => self.out.push_str("<li>"),
            El::Quote => self.out.push_str("<blockquote>"),
            El::Table => self.out.push_str("<table>"),
            El::Tr => self.out.push_str("<tr>"),
            El::Cell(th) => self.out.push_str(if th { "<th>" } else { "<td>" }),
            El::Pre(_) => self.out.push_str("<pre>"),
            El::H(n) => self.out.push_str(&format!("<h{}>", n)),
            El::P => self.out.push_str("<p>"),
            El::Code => self.out.push_str("<code>"),
        }
        self.open.push(e);
    }

    fn pop(&mut self) {
        // nothing in it: leave it out, a page of a million empty headings would take 700 MB
        let empty = match self.open.last() {
            Some(El::Ul) => "<ul>",
            Some(El::Ol) => "<ol>",
            Some(El::Li(..)) => "<li>",
            Some(El::Quote) => "<blockquote>",
            Some(El::P) => "<p>",
            Some(El::Code) => "<code>",
            Some(El::H(n)) => ["<h1>", "<h2>", "<h3>", "<h4>", "<h5>", "<h6>"][*n as usize - 1],
            _ => "</>", // stands nowhere
        };
        let text = self.out.trim_end_matches(' ').len();
        if self.out[..text].ends_with(empty) {
            self.out.truncate(text - empty.len());
            self.open.pop();
            return;
        }
        if matches!(self.open.last(), Some(El::Pre(false))) && self.out.trim_end().ends_with("<pre>") {
            self.out.truncate(self.out.trim_end().len() - 5);
            self.open.pop();
            return;
        }
        match self.open.pop() {
            Some(El::Ul) => self.out.push_str("</ul>"),
            Some(El::Ol) => self.out.push_str("</ol>"),
            Some(El::Li(..)) => self.out.push_str("</li>"),
            Some(El::Quote) => self.out.push_str("</blockquote>"),
            Some(El::Table) => self.out.push_str("</table>"),
            Some(El::Tr) => self.out.push_str("</tr>"),
            Some(El::Cell(th)) => self.out.push_str(if th { "</th>" } else { "</td>" }),
            Some(El::Pre(code)) => self.out.push_str(if code { "</code></pre>" } else { "</pre>" }),
            Some(El::H(n)) => self.out.push_str(&format!("</h{}>", n)),
            Some(El::P) => self.out.push_str("</p>"),
            Some(El::Code) => self.out.push_str("</code>"),
            None => {}
        }
    }

    /// Close everything down to the newest element that `is` fits, if there is one above every `wall`.
    fn close(&mut self, is: fn(&El) -> bool, wall: fn(&El) -> bool) {
        let found = self.open.iter().rposition(|e| is(e) || wall(e)).filter(|i| is(&self.open[*i]));
        if let Some(i) = found {
            while self.open.len() > i {
                self.pop();
            }
        }
    }

    /// A new line starts here.
    fn line(&mut self) {
        while matches!(self.open.last(), Some(El::Code | El::P)) {
            self.pop();
        }
        match self.open.last_mut() {
            Some(El::H(_) | El::Cell(_)) if !self.out.ends_with(' ') => self.out.push(' '),
            Some(El::Pre(_)) if !self.out.ends_with(['\n', '>']) => self.out.push('\n'),
            Some(El::Li(true, new)) => *new = true,
            _ => {}
        }
    }

    /// Room for an element that holds others: a new line, and no heading around it. False: write only its text.
    fn block(&mut self) -> bool {
        self.line();
        if let Some(El::H(_)) = self.open.last() {
            self.pop();
            self.line();
        }
        self.open.len() < DEPTH && !matches!(self.open.last(), Some(El::Cell(_) | El::Pre(_) | El::Table | El::Tr))
    }

    fn start(&mut self, t: Tag, num: u32, span: (u32, u32), lang: &str, columns: bool) {
        match t {
            Tag::Block => self.line(),
            Tag::Br => match self.open.last() {
                Some(El::Pre(_)) => self.out.push('\n'),
                Some(El::P | El::Li(true, false)) => self.out.push_str("<br>"),
                Some(_) => self.out.push(' '),
                None => {}
            },
            Tag::Ul | Tag::Ol => {
                if self.block() {
                    if matches!(self.open.last(), Some(El::Ul | El::Ol)) {
                        self.push(El::Li(true, true));
                    }
                    self.push(if t == Tag::Ol { El::Ol } else { El::Ul });
                    if t == Tag::Ol && num != 1 {
                        self.out.truncate(self.out.len() - 1);
                        self.out.push_str(&format!(" start=\"{}\">", num));
                    }
                }
            }
            Tag::Li => {
                self.line();
                self.close(|e| matches!(e, El::Li(..)), |e| matches!(e, El::Ul | El::Ol | El::Cell(_) | El::Quote));
                if self.block() {
                    if !matches!(self.open.last(), Some(El::Ul | El::Ol)) {
                        self.push(El::Ul);
                    }
                    self.push(El::Li(false, false));
                }
            }
            Tag::Quote => {
                if self.block() {
                    if matches!(self.open.last(), Some(El::Ul | El::Ol)) {
                        self.push(El::Li(true, true));
                    }
                    self.push(El::Quote);
                }
            }
            Tag::H(n) => {
                if self.block() {
                    if matches!(self.open.last(), Some(El::Ul | El::Ol)) {
                        self.push(El::Li(true, true));
                    }
                    self.push(El::H(n));
                }
            }
            Tag::Pre => {
                if self.block() {
                    if matches!(self.open.last(), Some(El::Ul | El::Ol)) {
                        self.push(El::Li(true, true));
                    }
                    self.push(El::Pre(false));
                    self.language(lang);
                }
            }
            Tag::Code if matches!(self.open.last(), Some(El::Pre(_))) => self.language(lang),
            Tag::Code => {
                if self.ready() && self.open.last() != Some(&El::Code) {
                    self.push(El::Code);
                }
            }
            Tag::Table => {
                if self.block() && columns {
                    if matches!(self.open.last(), Some(El::Ul | El::Ol)) {
                        self.push(El::Li(true, true));
                    }
                    self.push(El::Table);
                }
            }
            Tag::Tr | Tag::Cell(_) if !columns => self.line(),
            Tag::Tr => {
                self.close(|e| *e == El::Tr, |e| *e == El::Table);
                if self.open.last() == Some(&El::Table) {
                    self.push(El::Tr);
                }
            }
            Tag::Cell(th) => {
                self.close(|e| matches!(e, El::Cell(_)), |e| *e == El::Table);
                if self.open.last() == Some(&El::Table) {
                    self.push(El::Tr);
                }
                if self.open.last() == Some(&El::Tr) {
                    self.push(El::Cell(th));
                    if span != (1, 1) {
                        self.out.truncate(self.out.len() - 1);
                        self.out.push_str(&format!(" colspan=\"{}\" rowspan=\"{}\">", span.0, span.1));
                    }
                }
            }
        }
    }

    fn language(&mut self, lang: &str) {
        if !lang.is_empty() && self.out.ends_with("<pre>") {
            self.out.push_str(&format!("<code class=\"language-{}\">", lang));
            if let Some(e) = self.open.last_mut() {
                *e = El::Pre(true);
            }
        }
    }

    fn end(&mut self, t: Tag, columns: bool) {
        let table = |e: &El| *e == El::Table;
        match t {
            Tag::Code => self.close(|e| *e == El::Code, |e| *e != El::Code),
            Tag::Block | Tag::Br => self.line(),
            Tag::Ul | Tag::Ol => {
                self.line();
                self.close(|e| matches!(e, El::Ul | El::Ol), |e| matches!(e, El::Cell(_) | El::Pre(_) | El::Quote));
                self.line();
            }
            Tag::Li => {
                self.line();
                self.close(|e| matches!(e, El::Li(..)), |e| matches!(e, El::Ul | El::Ol | El::Cell(_) | El::Quote));
            }
            Tag::Quote => {
                self.line();
                self.close(|e| *e == El::Quote, |e| matches!(e, El::Cell(_) | El::Pre(_)));
                self.line();
            }
            Tag::Pre => {
                self.close(|e| matches!(e, El::Pre(_)), |_| false);
                self.line();
            }
            Tag::H(_) => {
                self.close(|e| matches!(e, El::H(_)), |e| matches!(e, El::Cell(_)));
                self.line();
            }
            Tag::Table if columns => {
                self.close(table, |_| false);
                self.line();
            }
            Tag::Tr if columns => self.close(|e| *e == El::Tr, table),
            Tag::Cell(_) if columns => self.close(|e| matches!(e, El::Cell(_)), table),
            Tag::Table | Tag::Tr | Tag::Cell(_) => self.line(),
        }
    }

    /// A place for text. False: none here (between the cells of a table).
    fn ready(&mut self) -> bool {
        match self.open.last_mut() {
            None | Some(El::Quote) => self.push(El::P),
            Some(El::Ul | El::Ol) => self.push(El::Li(true, false)),
            Some(El::Li(_, true)) => self.push(El::P),
            Some(El::Li(text, _)) => *text = true,
            Some(El::Table | El::Tr) => return false,
            _ => {}
        }
        true
    }

    fn text(&mut self, t: &str) {
        let raw = matches!(self.open.last(), Some(El::Pre(_)));
        if !raw && t.trim().is_empty() {
            if matches!(self.open.last(), Some(El::P | El::H(_) | El::Cell(_) | El::Code | El::Li(true, false))) {
                self.out.push(' ');
            }
            return;
        }
        let hidden = self.ready() && !raw && self.open.last() != Some(&El::Code);
        for c in t.chars().filter(|c| own(*c)) {
            match if hidden { hide(c) } else { c } {
                '&' => self.out.push_str("&amp;"),
                '<' => self.out.push_str("&lt;"),
                '>' => self.out.push_str("&gt;"),
                c => self.out.push(c),
            }
        }
    }
}

/// The page as Markdown. `text`: decodes a piece of the page.
pub(super) fn markdown(pieces: &[Piece], text: impl Fn(usize, usize) -> String) -> String {
    let columns = tables(pieces);
    let mut w = Writer::default();
    let mut n = 0;
    let mut open: Vec<bool> = Vec::new(); // the tables around this place: in columns?
    for p in pieces {
        match p {
            Piece::Text(a, b) => w.text(&text(*a, *b)),
            Piece::Open { tag, num, span, lang } => {
                if *tag == Tag::Table {
                    open.push(columns[n]);
                    n += 1;
                }
                w.start(*tag, *num, *span, lang, open.last() == Some(&true));
            }
            Piece::Close(tag) => {
                w.end(*tag, open.last() == Some(&true));
                if *tag == Tag::Table {
                    open.pop();
                }
            }
        }
    }
    while !w.open.is_empty() {
        w.pop();
    }
    tidy(&html2markdown::convert_with(&w.out, &html2markdown::Options::new().with_bullet('-')))
}

/// Without the padding of table columns, lines of one character and more than one empty line in a row; code stays as it is.
fn tidy(md: &str) -> String {
    let mut out = String::with_capacity(md.len());
    let mut fence = 0; // length of the fence of the code around this line
    let mut empty = true;
    for l in md.lines() {
        let inner = l.trim_start_matches([' ', '>', '-']);
        let ticks = inner.bytes().take_while(|b| *b == b'`').count();
        if fence > 0 {
            if ticks >= fence && inner.trim_end().len() == ticks {
                fence = 0;
            }
        } else if ticks >= 3 && !inner[ticks..].contains('`') {
            fence = ticks;
        } else {
            let mut l = l.trim_end().trim_end_matches('\\').trim_end().to_string();
            if inner.starts_with('#') {
                // the sign that links to the heading itself
                let head = l.trim_end_matches(['¶', '\u{e023}', ' ']).len();
                if l[head..].starts_with([' ', '¶']) {
                    l.truncate(head);
                }
            }
            if inner.starts_with("| ") {
                squeeze(&mut l);
            }
            // also a list item without text
            let short = inner.trim_end().chars().count() < 2 && l.trim().chars().count() < 2 || (inner.trim_end().is_empty() && !l.trim().is_empty());
            if !(short && empty) && !(short && !l.trim().is_empty()) {
                out.extend(l.chars().map(show));
                out.push('\n');
                empty = short;
            }
            continue;
        }
        out.extend(l.chars().map(show));
        out.push('\n');
        empty = false;
    }
    out.truncate(out.trim_end().len());
    out
}

/// One space between the columns, three dashes under the head.
fn squeeze(l: &mut String) {
    let (mut last, mut run) = (' ', 0);
    let start = l.len() - l.trim_start().len();
    let mut s = l[..start].to_string();
    for c in l[start..].chars() {
        run = if c == last { run + 1 } else { 1 };
        last = c;
        if !(c == ' ' && run > 1) && !(c == '-' && run > 3) {
            s.push(c);
        }
    }
    *l = s;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_elements_are_left_out() {
        for t in [Tag::H(1), Tag::Li, Tag::Quote, Tag::Code, Tag::Block, Tag::Ul] {
            let mut w = Writer::default();
            for _ in 0..1000 {
                w.start(t, 1, (1, 1), "", false);
            }
            while !w.open.is_empty() {
                w.pop();
            }
            assert!(w.out.trim().is_empty() && w.out.len() <= 1000, "{:?}: {}", t, w.out.len());
        }
    }
}
