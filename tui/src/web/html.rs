//! HTML to readable text for the model, without a parser library.

use crate::sanitize;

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

/// Offset just past the next `</name ...>` at or after `from` (`low` is lowercase HTML).
fn close_tag_end(low: &str, name: &str, mut from: usize) -> Option<usize> {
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

/// HTML to readable text: drops script/style/nav/etc, keeps block structure as lines. Returns (title, text).
pub(super) fn html_to_text(html: &str) -> (String, String) {
    let (title, text) = extract_text(html, false);
    if text.chars().count() < 200 {
        // Forums (Discourse) keep the readable page in <noscript>.
        let (_, full) = extract_text(html, true);
        if full.len() > text.len() {
            return (title, full);
        }
    }
    (title, text)
}

fn extract_text(html: &str, keep_noscript: bool) -> (String, String) {
    const SKIP: [&str; 9] = ["script", "style", "noscript", "svg", "template", "nav", "footer", "iframe", "select"];
    const BLOCK: [&str; 24] = [
        "p", "div", "br", "li", "ul", "ol", "h1", "h2", "h3", "h4", "h5", "h6", "tr", "td", "th", "section", "article", "header",
        "main", "aside", "blockquote", "pre", "table", "dd",
    ];
    let mut out = String::new();
    let mut title = String::new();
    let mut in_title = false;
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
            continue;
        }
        let next = html[i..].find('<').map(|j| i + j).unwrap_or(b.len());
        let raw = &html[i..next];
        let mut t = String::with_capacity(raw.len());
        let mut k = 0;
        while k < raw.len() {
            let c = raw[k..].chars().next().unwrap();
            if c == '&' {
                if let Some(semi) = raw[k + 1..].find(';').filter(|&j| j <= 10) {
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
        push_text(&mut out, &mut title, in_title, &t);
        i = next;
    }
    let lines: Vec<String> = out
        .lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| l.chars().count() >= 2)
        .collect();
    let mut text = lines.join("\n");
    text = sanitize::clean(&text);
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
    fn html_text_is_sanitized() {
        let (_, x) = html_to_text("<p>a\u{1b}]0;pwn\u{7}b</p>");
        assert!(!x.contains('\u{1b}'), "{:?}", x);
    }
}
