//! Pages that the preview server builds itself: Markdown files, and pages that the VM read (text only, from the dark web too).

const STYLE: &str = "<style>:root{color-scheme:light dark;--fg:#1f2328;--bg:#fff;--soft:#f3f4f6;--line:#d5d9df;--dim:#5b6470;--link:#0b5cad;--mark:#ffe58a;--on:#1f2328}\
@media(prefers-color-scheme:dark){:root{--fg:#e4e6ea;--bg:#17191d;--soft:#22252b;--line:#3a3f48;--dim:#a2a9b4;--link:#7ab7ff;--mark:#6b5312;--on:#fff6d8}}\
body{margin:0;background:var(--bg);color:var(--fg);font:16px/1.6 system-ui,sans-serif}main{max-width:46rem;margin:auto;padding:1.5rem;overflow-wrap:break-word}\
h1,h2,h3,h4{line-height:1.25;margin:1.6em 0 .5em}h1{font-size:1.7rem}h2{font-size:1.35rem}h3{font-size:1.1rem}a{color:var(--link)}\
code{background:var(--soft);padding:.1em .3em;border-radius:4px;font:.9em ui-monospace,monospace}pre{background:var(--soft);padding:.9rem;border-radius:6px;overflow:auto}\
pre code{padding:0;background:none}table{border-collapse:collapse;display:block;overflow:auto}td,th{border:1px solid var(--line);padding:.35em .7em}\
blockquote{margin:1em 0;padding-left:1em;border-left:3px solid var(--line);color:var(--dim)}hr{border:0;border-top:1px solid var(--line)}\
mark{background:var(--mark);color:var(--on)}.from{color:var(--dim);font-size:.85rem;border-bottom:1px solid var(--line);padding-bottom:.8rem;overflow-wrap:anywhere}</style>";

fn escape(s: &str, out: &mut String) {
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

fn page(title: &str, body: &str) -> String {
    let mut out = String::with_capacity(body.len() + STYLE.len() + 300);
    out.push_str("<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\"><title>");
    escape(title, &mut out);
    out.push_str("</title>");
    out.push_str(STYLE);
    out.push_str("</head><body><main>");
    out.push_str(body);
    out.push_str("</main></body></html>");
    out
}

pub fn markdown(title: &str, md: &str) -> String {
    page(title, &super::super::html::render(md))
}

/// The text without repeated white space, and for each of its bytes the place in the original.
fn squeeze(text: &str) -> (String, Vec<u32>) {
    let (mut out, mut at) = (String::with_capacity(text.len()), Vec::with_capacity(text.len()));
    let mut gap = false;
    for (i, c) in text.char_indices() {
        if c.is_whitespace() {
            gap = !out.is_empty();
            continue;
        }
        if std::mem::take(&mut gap) {
            out.push(' ');
            at.push(i as u32);
        }
        out.push(c);
        at.extend((0..c.len_utf8()).map(|n| (i + n) as u32));
    }
    (out, at)
}

/// Where the quotes stand in the text, in order and without overlaps. One that is not found is left out.
fn marks(text: &str, quotes: &[String]) -> Vec<(usize, usize)> {
    let (flat, at) = squeeze(text);
    let mut found: Vec<(usize, usize)> = quotes
        .iter()
        .take(200)
        .filter_map(|q| {
            let q = squeeze(q).0;
            let from = flat.find(&q).filter(|_| !q.is_empty())?;
            Some((*at.get(from)? as usize, *at.get(from + q.len() - 1)? as usize + 1))
        })
        .collect();
    found.sort_unstable();
    let mut out: Vec<(usize, usize)> = Vec::new();
    for (a, b) in found {
        match out.last_mut() {
            Some(l) if a <= l.1 => l.1 = l.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

/// `text[from..to]` escaped, with the quotes marked.
fn marked(text: &str, from: usize, to: usize, marks: &[(usize, usize)], out: &mut String) {
    let mut i = from;
    let first = marks.partition_point(|m| m.1 <= from);
    for (a, b) in marks[first..].iter().take_while(|m| m.0 < to) {
        let (a, b) = ((*a).max(from), (*b).min(to));
        escape(&text[i..a], out);
        out.push_str("<mark>");
        escape(&text[a..b], out);
        out.push_str("</mark>");
        i = b;
    }
    escape(&text[i..to], out);
}

/// A page from the VM. Nothing in it is a link or loads anything; the address is only text.
pub fn webpage(title: &str, address: &str, text: &str, quotes: &[String]) -> String {
    let marks = marks(text, quotes);
    let mut body = String::from("<p class=\"from\">");
    escape(address, &mut body);
    body.push_str("</p>");
    let (mut at, mut open) = (0, false);
    for raw in text.split_inclusive('\n') {
        let start = at + (raw.len() - raw.trim_start().len());
        let end = at + raw.trim_end().len();
        at += raw.len();
        let level = heading(raw.trim());
        if open && (start >= end || level > 0) {
            body.push_str("</p>");
            open = false;
        }
        if start >= end {
            continue;
        }
        if level > 0 {
            let start = start + level + 1;
            let tag = if level == 1 { "h2" } else { "h3" };
            body.push_str(&format!("<{}>", tag));
            marked(text, start.min(end), end, &marks, &mut body);
            body.push_str(&format!("</{}>", tag));
            continue;
        }
        body.push_str(if open { "<br>" } else { "<p>" });
        open = true;
        marked(text, start, end, &marks, &mut body);
    }
    if open {
        body.push_str("</p>");
    }
    page(title, &body)
}

/// `## Title` is 2, anything else 0.
fn heading(line: &str) -> usize {
    let n = line.bytes().take_while(|b| *b == b'#').count();
    if (1..=6).contains(&n) && line[n..].starts_with(' ') { n } else { 0 }
}

/// The first line of the text, or the host.
pub fn title(address: &str, text: &str) -> String {
    let line = text.lines().map(|l| l.trim().trim_start_matches('#').trim()).find(|l| !l.is_empty()).unwrap_or("");
    let words = line.split_whitespace().collect::<Vec<_>>().join(" ");
    if words.is_empty() {
        let rest = address.split_once("://").map_or(address, |a| a.1);
        return rest.split('/').next().unwrap_or(rest).chars().take(80).collect();
    }
    if words.chars().count() > 80 { format!("{}…", words.chars().take(79).collect::<String>()) } else { words }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_from_the_vm_is_only_text() {
        let evil = "# Shop <script>alert(1)</script>\n\nBuy at http://evil.onion/ <a href=\"http://x\">x</a> <img src=x onerror=a()>\nsecond line\n\n\nend & \"done\"";
        let h = webpage("T</title><script>", "http://a.onion/?q=<b>\"", evil, &[]);
        let body = h.split("<main>").nth(1).unwrap();
        for bad in ["<script", "<a ", "<img", "href=\"", "<b>"] {
            assert!(!body.contains(bad), "{}: {}", bad, body);
        }
        assert!(!h.contains("T</title>"));
        assert!(body.starts_with("<p class=\"from\">http://a.onion/?q=&lt;b&gt;&quot;</p><h2>Shop &lt;script&gt;"), "{}", body);
        assert!(body.contains("<br>second line</p><p>end &amp; &quot;done&quot;</p>"), "{}", body);
    }

    #[test]
    fn quotes_are_marked() {
        let q = |s: &str| s.to_string();
        let h = webpage("t", "a", "One  two\n three ünd vier.\n\nFive six.", &[q("two three  ünd"), q("ünd vier"), q("not there"), q(" "), q("Five")]);
        assert!(h.contains("<p>One  <mark>two</mark><br><mark>three ünd vier</mark>.</p><p><mark>Five</mark> six.</p>"), "{}", h);
        assert!(webpage("t", "a", "## ab cd\nx", &[q("## ab"), q("##")]).contains("<h3><mark>ab</mark> cd</h3>"));
        webpage("t", "a", "#  \n# \n\u{3000}\n", &[q("#")]);
        assert_eq!(webpage("t", "a", "", &[q("x")]).matches("<p").count(), 1);
    }

    #[test]
    fn titles() {
        assert_eq!(title("http://a.onion/x", "\n ##  Market   news \nmore"), "Market news");
        assert_eq!(title("http://a.onion/x", " \n"), "a.onion");
        assert_eq!(title("a", &"ä".repeat(200)).chars().count(), 80);
    }
}
