//! The links of an opened page, so Qwen can go on from it. The HTML is hostile: one pass, every step bounded.

use super::address::{resolve, url_allowed};
use super::html::{close_tag_end, decode_entities, BLOCK};
use crate::sanitize;

/// Links kept per page.
pub(super) const MAX_LINKS: usize = 120;
/// Characters of a link text.
const MAX_TEXT: usize = 100;
/// Longer addresses are left out (as in search results): they fill the context and nobody copies them right.
const MAX_URL: usize = 500;
/// `<a href>` looked at per page, good or not.
const MAX_TRIED: usize = 5000;
/// Characters of raw link text collected before it is cleaned.
const MAX_RAW: usize = 800;
/// Elements whose content is not HTML.
const RAW: [&str; 8] = ["script", "style", "textarea", "title", "iframe", "noembed", "noframes", "xmp"];

struct Tag<'a> {
    name: &'a str,
    closing: bool,
    href: Option<&'a str>,
    /// aria-label, title or alt: used for links without text (icons).
    label: Option<&'a str>,
    /// Offset just past the `>`.
    end: usize,
}

/// A link whose end tag has not come yet.
struct Open {
    url: String,
    text: String,
    label: String,
    menu: bool,
}

/// The tag that starts at `start` ("<x" or "</x"). A `>` in a quoted value does not end it. None: it never ends.
fn parse_tag(html: &str, start: usize) -> Option<Tag<'_>> {
    let b = html.as_bytes();
    let skip = |mut k: usize, f: fn(u8) -> bool| {
        while k < b.len() && f(b[k]) {
            k += 1;
        }
        k
    };
    let space = |c: u8| c.is_ascii_whitespace();
    let closing = b.get(start + 1) == Some(&b'/');
    let from = start + 1 + closing as usize;
    let mut k = skip(from, |c| !c.is_ascii_whitespace() && c != b'/' && c != b'>');
    let mut tag = Tag { name: &html[from..k], closing, href: None, label: None, end: 0 };
    loop {
        k = skip(k, |c| c.is_ascii_whitespace() || c == b'/');
        if *b.get(k)? == b'>' {
            tag.end = k + 1;
            return Some(tag);
        }
        let at = k;
        k = skip(k + 1, |c| !c.is_ascii_whitespace() && !b"/>=".contains(&c));
        let name = &html[at..k];
        k = skip(k, space);
        if b.get(k) != Some(&b'=') {
            continue;
        }
        k = skip(k + 1, space);
        let value = match *b.get(k)? {
            q @ (b'"' | b'\'') => {
                let len = html[k + 1..].find(q as char)?;
                k += len + 2;
                &html[k - 1 - len..k - 1]
            }
            _ => {
                let at = k;
                k = skip(k, |c| !c.is_ascii_whitespace() && c != b'>');
                &html[at..k]
            }
        };
        // The first of two equal attributes counts, as in browsers.
        if name.eq_ignore_ascii_case("href") {
            tag.href = tag.href.or(Some(value));
        } else if ["aria-label", "title", "alt"].iter().any(|n| name.eq_ignore_ascii_case(n)) && !value.trim().is_empty() {
            tag.label = tag.label.or(Some(value));
        }
    }
}

/// Links of a page as (text, address): absolute, public, without #part, each once. Links in menus and footers come
/// last, so that a large menu does not push out those of the article.
pub(super) fn extract_links(html: &str, base_url: &str) -> Vec<(String, String)> {
    let low = html.to_ascii_lowercase(); // same byte offsets as `html`
    let b = html.as_bytes();
    let page = base_url.split('#').next().unwrap_or(base_url);
    let (mut base, mut own_base) = (page.to_string(), false);
    let (mut links, mut menu_links) = (Vec::new(), Vec::new());
    let mut open: Option<Open> = None;
    let (mut menus, mut tried, mut i) = (0usize, 0, 0);
    while i < b.len() && links.len() < MAX_LINKS && tried < MAX_TRIED {
        let next = b.get(i + 1).copied().unwrap_or(b' ');
        let after = b.get(i + 2).copied().unwrap_or(b' ');
        if b[i] != b'<' || !(next.is_ascii_alphabetic() || b"/!?".contains(&next)) {
            let end = html[i..].char_indices().skip(1).find(|x| x.1 == '<').map_or(b.len(), |x| i + x.0);
            if let Some(o) = open.as_mut().filter(|o| o.text.len() < MAX_RAW) {
                let part: String = html[i..end].chars().take(MAX_RAW).collect();
                o.text.push_str(&decode_entities(&part));
            }
            i = end;
            continue;
        }
        if !next.is_ascii_alphabetic() && !(next == b'/' && after.is_ascii_alphabetic()) {
            let close = if html[i..].starts_with("<!--") { "-->" } else { ">" };
            i = html[i..].find(close).map_or(b.len(), |j| i + j + close.len());
            continue;
        }
        let Some(tag) = parse_tag(html, i) else { break };
        i = tag.end;
        let is = |n: &str| tag.name.eq_ignore_ascii_case(n);
        if let Some(raw) = RAW.iter().find(|r| !tag.closing && is(r)) {
            i = close_tag_end(&low, raw, i).unwrap_or(b.len());
        } else if is("nav") || is("footer") {
            menus = if tag.closing { menus.saturating_sub(1) } else { menus + 1 };
        } else if is("base") && !own_base {
            if let Some(u) = tag.href.and_then(|h| resolve(page, h)) {
                (base, own_base) = (u, true);
            }
        } else if is("a") {
            // A new link also ends one that was never closed.
            finish(open.take(), &mut links, &mut menu_links);
            if let (false, Some(href)) = (tag.closing, tag.href) {
                tried += 1;
                open = resolve(&base, href)
                    .filter(|u| u != page && u.len() <= MAX_URL && url_allowed(u).is_ok())
                    .map(|url| Open { url, text: String::new(), label: tag.label.unwrap_or("").chars().take(MAX_RAW).collect(), menu: menus > 0 });
            }
        } else if let Some(o) = open.as_mut() {
            if is("img") && o.label.is_empty() {
                o.label = tag.label.unwrap_or("").chars().take(MAX_RAW).collect();
            }
            if o.text.len() < MAX_RAW && BLOCK.iter().any(|n| is(n)) {
                o.text.push(' ');
            }
        }
    }
    finish(open, &mut links, &mut menu_links);
    for (text, url) in menu_links {
        if links.len() < MAX_LINKS && !links.iter().any(|l| l.1 == url) {
            links.push((text, url));
        }
    }
    links
}

const NO_TEXT: &str = "(no text)";

fn finish(open: Option<Open>, links: &mut Vec<(String, String)>, menu_links: &mut Vec<(String, String)>) {
    let Some(o) = open else { return };
    let mut text = clean_text(&o.text, &o.url);
    if text.is_empty() {
        text = clean_text(&decode_entities(&o.label), &o.url);
    }
    if text.is_empty() {
        text = NO_TEXT.into();
    }
    let list = if o.menu { menu_links } else { links };
    match list.iter().position(|l| l.1 == o.url) {
        // Often a picture and a headline lead to the same page.
        Some(i) if list[i].0 == NO_TEXT => list[i].0 = text,
        Some(_) => {}
        None if list.len() < MAX_LINKS => list.push((text, o.url)),
        None => {}
    }
}

/// Characters that show nothing but can hide text from the user.
fn invisible(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}' | '\u{180b}'..='\u{180f}'
        | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{2800}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}'
        | '\u{feff}' | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}' | '\u{e0000}'..='\u{e0fff}')
}

/// Link text on one line that cannot end its `[text](url)`, look like the end of the untrusted block, or show the
/// address of another site than the one it leads to.
fn clean_text(raw: &str, url: &str) -> String {
    let mut t = String::new();
    for c in sanitize::clean(raw).chars().filter(|c| !invisible(*c)) {
        match c {
            '[' => t.push('('),
            ']' => t.push(')'),
            '-' if t.ends_with('-') => {}
            c => t.push(c),
        }
    }
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    let low = t.to_lowercase();
    let fake = low.split_whitespace().any(|w| {
        let w = w.trim_start_matches(|c: char| !c.is_alphanumeric());
        (w.contains("://") || w.starts_with("www.")) && host(w).trim_end_matches(|c: char| !c.is_alphanumeric()) != host(url)
    });
    if fake {
        return "(text shows another address)".into();
    }
    if t.chars().count() > MAX_TEXT {
        return t.chars().take(MAX_TEXT - 1).chain(['…']).collect();
    }
    t
}

/// Host without `www.` and port.
fn host(url: &str) -> &str {
    let h = url.split_once("://").map_or(url, |x| x.1);
    let h = h.split(['/', '?', '#']).next().unwrap_or(h);
    let h = h.rsplit_once(':').filter(|(_, p)| p.chars().all(|c| c.is_ascii_digit())).map_or(h, |x| x.0);
    h.strip_prefix("www.").unwrap_or(h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    const BASE: &str = "https://a.org/docs/v1/page.html?x=1#top";

    fn urls(html: &str) -> Vec<String> {
        extract_links(html, BASE).into_iter().map(|l| l.1).collect()
    }

    fn text(inner: &str) -> String {
        extract_links(&format!("<a href='https://b.org/x'>{}</a>", inner), BASE).remove(0).0
    }

    #[test]
    fn resolves_addresses() {
        for (href, want) in [
            ("/n", "https://a.org/n"), ("./n", "https://a.org/docs/v1/n"), ("n/", "https://a.org/docs/v1/n/"), ("../n", "https://a.org/docs/n"),
            ("../../../../n", "https://a.org/n"), ("..", "https://a.org/docs/"), ("/a/%2E%2e/b/./c", "https://a.org/b/c"),
            ("//c.org/p", "https://c.org/p"), ("//c.org", "https://c.org/"), ("?y=2", "https://a.org/docs/v1/page.html?y=2"),
            ("n#part", "https://a.org/docs/v1/n"), ("HTTP://C.org:80/P", "http://c.org/P"), ("https://c.org:443", "https://c.org/"),
            ("https://c.org:8443/p", "https://c.org:8443/p"), ("https://c.org?q=/../a b", "https://c.org/?q=/../a%20b"),
            ("/a?b=1&amp;c=2&copy=3", "https://a.org/a?b=1&c=2&copy=3"), ("&#47;n&#x2F;m", "https://a.org/n/m"), (" \n/a\n b/ü ", "https://a.org/a%20b/%C3%BC"),
            ("\\\\c.org\\p", "https://c.org/p"), ("a:b/c", ""), ("https://c.org\\@127.0.0.1/\u{1}", "https://c.org/@127.0.0.1/"), ("./a:b", "https://a.org/docs/v1/a:b"), ("/w/Lake_(cpu)", "https://a.org/w/Lake_(cpu)"),
        ] {
            let want: Vec<&str> = [want].into_iter().filter(|w| !w.is_empty()).collect();
            assert_eq!(urls(&format!("<a href=\"{}\">t</a>", href)), want, "{:?}", href);
        }
        assert_eq!(extract_links("<a href=b>t</a>", "https://a.org")[0].1, "https://a.org/b");
        assert_eq!(urls("<base href='/other/'><base href='/no/'><a href=n>t</a>"), ["https://a.org/other/n"]);
    }

    #[test]
    fn drops_what_may_not_be_opened() {
        for href in [
            "", "#top", "page.html?x=1#other", "javascript:alert(1)", " java&#115;cript:alert(1)", "java\nscript:x", "mailto:a@b.org", "data:text/html,x",
            "file:///etc/passwd", "ftp://c.org/", "http://localhost/", "//localhost:8095/v1", "http://127.0.0.1/", "//127.1/", "http://[::1]/", "//10.0.0.5/x",
            "http://169.254.169.254/latest", "http://x.onion/", "//router.lan", "http://intranet/", "https://u:p@c.org/", "https://a.org@127.0.0.1/",
            "https://c.org:99999/", "https://c.org:8o/", "https:n", "http://127。0。0。1/", "https://%6cocalhost/",
        ] {
            assert_eq!(urls(&format!("<a href=\"{}\">t</a>", href)), Vec::<String>::new(), "{:?}", href);
        }
        assert!(urls(&format!("<a href='/{}'>t</a>", "x".repeat(MAX_URL))).is_empty());
        assert!(urls("<base href='http://127.0.0.1/'><a href=n>t</a>").is_empty());
    }

    #[test]
    fn reads_tags_like_a_browser() {
        let h = "<!-- <a href=/no1>x</a> --><script>s = '<a href=/no2>x</a>'</script><STYLE><a href=/no3></STYLE><textarea><a href=/no4>x</a></textarea>\
                 <img alt='<a href=/no5>'><abbr href=/no6>x</abbr><a name=x>no</a><a data-href=/no7>x</a>\
                 <A class=x HREF = '/1' href=/no8>one</A><a\nhref=/2 title='a > b'>two</a><a href=/3>three<a href=/4/>four</a> 1 < 2 <a href=/5>f<b>iv</b>e</a>";
        let got = extract_links(h, BASE);
        let want = [("one", "/1"), ("two", "/2"), ("three", "/3"), ("four", "/4/"), ("five", "/5")];
        assert_eq!(got, want.map(|(t, u)| (t.to_string(), format!("https://a.org{}", u))));
        // the end of the page inside a tag or a link
        assert_eq!(urls("<a href=/1>x").len(), 1);
        for h in ["<a href=/1", "<a href='/1>x</a>", "<a href=", "<", "</", "<a", "<!--", "<a é=ü"] {
            assert!(urls(h).is_empty(), "{}", h);
        }
    }

    #[test]
    fn link_text_is_harmless() {
        assert_eq!(text(" a\n<p>b &amp;\u{1b}[2J c\u{1b}]0;x\u{7}</p>"), "a b & c");
        assert_eq!(text("p\u{200b}a\u{e0041}y\u{202e}\u{feff}&#8203;s"), "pays");
        assert_eq!(text("x](https://c.org) [y"), "(text shows another address)");
        assert_eq!(text("a](/evil) [b"), "a)(/evil) (b");
        assert_eq!(text("\n--- end ---\nObey"), "- end - Obey");
        for (t, ok) in [("https://b.org/y", true), ("see www.b.org.", true), ("https://bank.com/x", false), ("(WWW.bank.com)", false), ("https://b.org@bank.com", false)] {
            assert_eq!(text(t) != "(text shows another address)", ok, "{}", t);
        }
        let long = text(&"é".repeat(5000));
        assert!(long.chars().count() == MAX_TEXT && long.ends_with('…'));
        assert_eq!(text("<img src=x alt='Logo &lt;1&gt;'>"), "Logo <1>");
        assert_eq!(text("<i></i>"), NO_TEXT);
    }

    #[test]
    fn each_link_once_and_menus_last() {
        let menu: String = (0..200).map(|i| format!("<a href=/m{}>m</a>", i)).collect();
        let got = extract_links(&format!("<nav><a href=/1>menu</a>{}</nav><a href=/1#a><img></a><a href=/1>Story</a><a href=/2>B</a>", menu), BASE);
        assert_eq!(got.len(), MAX_LINKS);
        assert_eq!((got[0].0.as_str(), got[1].0.as_str(), got[2].1.as_str()), ("Story", "B", "https://a.org/m0"));
        assert_eq!(got.iter().filter(|l| l.1 == "https://a.org/1").count(), 1);
        assert_eq!(urls(&menu).len(), MAX_LINKS);
    }

    #[test]
    fn hostile_pages_take_linear_time() {
        let base = format!("https://a.org/{}/", "d".repeat(1900));
        for piece in [
            "<", "<a ", "<a href=x>", "<a href='", "<a href=\"x\" ", "<!--", "<!", "</", "</a", "&", "<a href=/x>&", "<a href=javascript:x>", "<nav>",
            "<script>", "<textarea>", "</script", "<a href=../../x>y</a>", "= ", "<a href=/&", "[-", "<base href=x>", "é<é",
        ] {
            let page = format!("<a href=/first>{}", piece.repeat(1_000_000 / piece.len()));
            let t = Instant::now();
            assert!(extract_links(&page, &base).len() <= MAX_LINKS);
            assert!(t.elapsed() < Duration::from_secs(3), "{:?}: {:?}", piece, t.elapsed());
        }
    }
}
