//! HTML to readable text for the model: Markdown, made by `markdown` from the pieces found here.

use super::markdown::{self, markdown, Piece};
use crate::sanitize;

/// Elements that start a new line.
pub(super) const BLOCK: [&str; 24] = [
    "p", "div", "br", "li", "ul", "ol", "h1", "h2", "h3", "h4", "h5", "h6", "tr", "td", "th", "section", "article", "header",
    "main", "aside", "blockquote", "pre", "table", "dd",
];

fn decode_entity(e: &str) -> Option<char> {
    match e {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" | "#39" => Some('\''),
        "nbsp" => Some(' '),
        "mdash" => Some('—'),
        "ndash" => Some('–'),
        "copy" => Some('©'),
        "reg" => Some('®'),
        "trade" => Some('™'),
        "deg" => Some('°'),
        "micro" | "mu" => Some('µ'),
        "Omega" | "ohm" => Some('Ω'),
        "plusmn" => Some('±'),
        "times" => Some('×'),
        "middot" => Some('·'),
        "bull" => Some('•'),
        "rarr" => Some('→'),
        "le" => Some('≤'),
        "ge" => Some('≥'),
        "hellip" => Some('…'),
        "rsquo" | "lsquo" => Some('\''),
        "rdquo" | "ldquo" => Some('"'),
        _ => {
            let n = e.strip_prefix('#')?;
            let code = if let Some(h) = n.strip_prefix(['x', 'X']) { u32::from_str_radix(h, 16).ok()? } else { n.parse().ok()? };
            char::from_u32(code)
        }
    }
}

/// Text with its entities (`&amp;`, `&#8212;`) replaced; unknown ones stay as they are.
pub(super) fn decode_entities(raw: &str) -> String {
    let mut t = String::with_capacity(raw.len());
    let mut k = 0;
    while let Some(c) = raw[k..].chars().next() {
        if c == '&' {
            // Look only a few bytes ahead: a page full of `&` must not take quadratic time.
            if let Some(semi) = raw.as_bytes()[k + 1..].iter().take(11).position(|b| *b == b';') {
                if let Some(d) = decode_entity(&raw[k + 1..k + 1 + semi]) {
                    t.push(d);
                    k += semi + 2;
                    continue;
                }
            }
        }
        t.push(c);
        k += c.len_utf8();
    }
    t
}

/// Offset just past the next `</name ...>` at or after `from` (`low` is lowercase HTML).
pub(super) fn close_tag_end(low: &str, name: &str, mut from: usize) -> Option<usize> {
    let pat = format!("</{}", name);
    while let Some(j) = low[from..].find(&pat) {
        let after = from + j + pat.len();
        if low[after..].starts_with(|c: char| c == '>' || c == '/' || c.is_ascii_whitespace()) {
            return low[after..].find('>').map(|k| after + k + 1);
        }
        from = after;
    }
    None
}

/// End of the element `name` whose content starts at `from`, counting nested elements of the same name.
fn element_end(low: &str, name: &str, from: usize) -> Option<usize> {
    let open = format!("<{}", name);
    let (mut pos, mut depth) = (from, 1usize);
    loop {
        let end = close_tag_end(low, name, pos)?;
        depth += low[pos..end]
            .match_indices(&open)
            .filter(|(i, _)| low[pos + i + open.len()..].starts_with(|c: char| c == '>' || c.is_ascii_whitespace()))
            .count();
        depth -= 1;
        if depth == 0 {
            return Some(end);
        }
        pos = end;
    }
}

/// HTML to Markdown: drops script/style/nav/etc. Returns (title, text).
pub(super) fn html_to_text(html: &str) -> (String, String) {
    let (title, text) = extract_text(html, false);
    if text.chars().count() < 200 && html.to_ascii_lowercase().contains("<noscript") {
        // Forums (Discourse) keep the readable page in <noscript>.
        let (_, full) = extract_text(html, true);
        if full.len() > text.len() {
            return (title, full);
        }
    }
    (title, text)
}

fn letters(s: &str) -> usize {
    s.chars().filter(|c| c.is_alphanumeric()).count()
}

fn extract_text(html: &str, keep_noscript: bool) -> (String, String) {
    const SKIP: [&str; 9] = ["script", "style", "noscript", "svg", "template", "nav", "footer", "iframe", "select"];
    let mut out = String::new();
    let mut title = String::new();
    let mut in_title = false;
    let mut pieces: Vec<Piece> = Vec::new();
    let low = html.to_ascii_lowercase(); // same byte offsets as `html`
    let mut unclosed = 0; // elements without an end tag; bounded so a hostile page cannot make this quadratic
    let mut i = 0;
    let b = html.as_bytes();
    let push_text = |out: &mut String, title: &mut String, in_title: bool, t: &str| {
        if in_title {
            title.push_str(t);
        } else {
            out.push_str(t);
        }
    };
    while i < b.len() {
        if b[i] == b'<' {
            if html[i..].starts_with("<!--") {
                i = html[i..].find("-->").map(|j| i + j + 3).unwrap_or(b.len());
                continue;
            }
            let end = match html[i..].find('>') {
                Some(j) => i + j,
                None => break,
            };
            let inner = &html[i + 1..end];
            let closing = inner.starts_with('/');
            let name: String = inner.trim_start_matches('/').chars().take_while(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
            i = end + 1;
            if !closing && matches!(name.as_str(), "script" | "style") {
                // Their content is not HTML ("a<b" is no tag): only the real end tag ends them.
                i = close_tag_end(&low, &name, i).unwrap_or(b.len());
                continue;
            }
            if !closing && SKIP.contains(&name.as_str()) && !(keep_noscript && name == "noscript") && !inner.ends_with('/') {
                // Never closed: ignore the tag and keep the text, instead of dropping the rest of the page.
                if unclosed < 20 {
                    match element_end(&low, &name, i) {
                        Some(e) => i = e,
                        None => unclosed += 1,
                    }
                }
                continue;
            }
            if name == "title" {
                in_title = !closing;
                continue;
            }
            if BLOCK.contains(&name.as_str()) {
                out.push('\n');
            }
            if let Some(t) = markdown::tag(&name) {
                pieces.push(if closing { Piece::Close(t) } else { markdown::open(t, inner) });
            }
            continue;
        }
        let next = html[i..].find('<').map(|j| i + j).unwrap_or(b.len());
        if !in_title {
            pieces.push(Piece::Text(i, next));
        }
        push_text(&mut out, &mut title, in_title, &decode_entities(&html[i..next]));
        i = next;
    }
    let lines: Vec<String> = out
        .lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| l.chars().count() >= 2)
        .collect();
    let plain = lines.join("\n");
    let md = markdown(&pieces, |a, b| decode_entities(&html[a..b]));
    // a conversion that loses text would mislead Qwen; the plain lines have all of it
    let text = sanitize::clean(if letters(&md) * 50 >= letters(&plain) * 49 { &md } else { &plain });
    (sanitize::clean(title.split_whitespace().collect::<Vec<_>>().join(" ").trim()), text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn html_text_drops_script_style() {
        let h = "<html><head><title>T &amp; X</title><style>p{}</style></head><body><nav>menu</nav><script>evil()</script>\
                 <p>Hello &lt;world&gt; &#8212; ok</p><div>Second line</div><!-- hidden --><footer>foot</footer></body></html>";
        let (t, x) = html_to_text(h);
        assert_eq!(t, "T & X");
        assert!(x.contains("Hello <world> — ok") && x.contains("Second line"), "{}", x);
        assert!(!x.contains("evil") && !x.contains("menu") && !x.contains("foot") && !x.contains("hidden") && !x.contains("p{}"), "{}", x);
    }

    #[test]
    fn html_text_keeps_page_after_script_and_unclosed_tags() {
        for h in [
            "<p>before</p><script>if (a<b) { x(); }</script><p>AFTER</p>",
            "<p>before</p><SCRIPT>s = '<nav>'; </scripts> 1<2</Script ><p>AFTER</p>",
            "<p>before</p><nav><a>x</a><p>AFTER</p>",
        ] {
            let (_, x) = html_to_text(h);
            assert!(x.contains("before") && x.contains("AFTER") && !x.contains("x()"), "{} => {}", h, x);
        }
        let post = "The November release brings a new kernel. ".repeat(8);
        assert!(html_to_text(&format!("<body><script>x</script><noscript><p>{}</p></noscript></body>", post)).1.contains("November release"));
        assert!(!html_to_text(&format!("<body><p>{}</p><noscript>enable js</noscript></body>", post)).1.contains("enable js"));
        // ASP.NET sites (rbi.org.in) wrap the whole page in one form
        assert!(html_to_text("<form id=f><p>repo rate</p></form>").1.contains("repo rate"));
        let (_, x) = html_to_text("<nav>m1<nav>m2</nav>m3<script>'</nav>'</script></nav><p>AFTER</p>");
        assert!(x.contains("AFTER") && !x.contains("m1") && !x.contains("m2") && !x.contains("m3"), "{}", x);
        // many unclosed tags stay fast
        let t = Instant::now();
        let (_, x) = html_to_text(&format!("{}<p>AFTER</p>", "<nav>".repeat(400_000)));
        assert!(x.contains("AFTER") && t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    }

    #[test]
    fn the_structure_becomes_markdown() {
        let md = |h: &str| html_to_text(h).1;
        let table = "<table class=x><caption>Pins</caption><thead><tr><th>Pin<th>Function</tr></thead><tr><td rowspan=2>PB6<td>I2C1_SCL | T4</tr><tr><td>a long remark about it</table>after";
        assert_eq!(md(table), "Pins\n\n| Pin | Function |\n| --- | --- |\n| PB6 | I2C1_SCL \\| T4 |\n| | a long remark about it |\n\nafter");
        assert_eq!(md("<h2 id=a>Setup <a href='#a'>¶</a></h2><p>Set <code>a_b</code>,<br>then x_y*2 &amp; [z] at 5&nbsp;&micro;s.</p>"), "## Setup\n\nSet `a_b`,\nthen x_y*2 & [z] at 5 µs.");
        assert_eq!(md("<ol start=3><li>one<li>two<ul><li>sub</ul></ol>"), "3. one\n4. two\n   - sub");
        let code = "<pre><code class=\"hljs language-c\"><span>int</span> main() {\n\n\n    a[1] = b_c &lt;&lt; 2; \\\n}</code></pre>";
        assert_eq!(md(code), "```c\nint main() {\n\n\n    a[1] = b_c << 2; \\\n}\n```");
        assert_eq!(md("<pre>``` <div>x</div><div>y</div>\n```</pre><pre> </pre>z1"), "````\n``` \nx\ny\n\n```\n````\n\nz1");
        // no addresses and pictures: `links` has them
        assert_eq!(md("<p><a href='https://a.org/x' title=T>the page</a><img src='data:image/png;base64,AAAA' alt=pic></p>"), "the page");
        // a table that only arranges the page is no table
        assert_eq!(md("<table><tr><td><table><tr><td>menu</table><td><h1>Head</h1><p>text</table>"), "menu\n\n# Head\n\ntext");
        assert_eq!(md("<p>\u{e02a}icon\u{e07c}</p>"), "icon", "the page cannot write kestrel's own marks");
    }

    #[test]
    fn hostile_pages_stay_fast_and_small() {
        let size = 400_000;
        let mut pages: Vec<String> = ["<ul><li>", "<blockquote>", "<table>", "<table><tr><td>", "<b><p>", "<h1>", "<h1>a<li>b", "<ol><li><table>", "<pre>`", "<code>`", "<tr><td>a<td>b", "x<br>"]
            .iter()
            .map(|t| t.repeat(size / t.len()))
            .collect();
        pages.push(format!("<table>{}", "<td colspan=4000000000 rowspan=4000000000>a".repeat(size / 44)));
        pages.push(format!("<table><tr>{}{}", "<td>a".repeat(size / 10), "<tr><td>b<td>c".repeat(size / 28))); // wide and long
        pages.push(format!("<table><tr><td>{}<td>b{}", "long ".repeat(size / 10), "<tr><td>b<td>c".repeat(size / 28))); // one long cell
        for p in pages {
            let t = Instant::now();
            let x = html_to_text(&format!("{}<p>AFTER</p>", p)).1;
            assert!(x.contains("AFTER") && x.len() < 3 * size && t.elapsed() < Duration::from_secs(8), "{}: {} in {:?}", &p[..30], x.len(), t.elapsed());
        }
    }

    #[test]
    fn many_entities_stay_fast() {
        let t = Instant::now();
        assert!(html_to_text(&"&".repeat(1_000_000)).1.len() == 1_000_000 && t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
        assert_eq!(decode_entities("a &amp;amp; &x; &é; &#x1F600; &"), "a &amp; &x; &é; 😀 &");
    }

    #[test]
    fn html_text_is_sanitized() {
        let (_, x) = html_to_text("<p>a\u{1b}]0;pwn\u{7}b</p>");
        assert!(!x.contains('\u{1b}'), "{:?}", x);
    }
}
