//! What `/footprint` needs of the web tools: search results and pages as data instead of text for Qwen. The way out, the
//! address checks and the limits are those of `search` and `open`.

use super::html::decode_entities;
use super::pages::Page;
use super::search::{self, Hit};
use super::Web;
use crate::{json, sanitize};
use std::sync::atomic::AtomicBool;

/// Pictures noted per page, and characters of each.
const MAX_PICTURES: usize = 60;
const PICTURE_CHARS: usize = 200;

impl Web {
    /// One search. `news`: in the category of that name.
    pub fn hits(&mut self, q: &str, news: bool, cancel: &AtomicBool) -> Result<Vec<Hit>, String> {
        let q: String = sanitize::clean(q).chars().take(200).collect();
        let more = if news { "&categories=news" } else { "" };
        self.ask_searxng(&format!("{}{}", search::path(&q), more), cancel)
    }

    /// Open a page; the text is all that was read.
    pub fn page(&mut self, url: &str, cancel: &AtomicBool) -> Result<&Page, String> {
        self.open(url, None, cancel, &mut false)?;
        self.pages.at(url).ok_or("the page is gone".into())
    }

    /// The newest copy of a public page in the Wayback Machine, asked at its public address for this.
    pub fn archived(&mut self, url: &str, cancel: &AtomicBool) -> Option<String> {
        let ask = format!("https://archive.org/wayback/available?url={}", search::urlencode(url));
        copy_in(&self.page(&ask, cancel).ok()?.text)
    }
}

/// The address of the copy in an answer of the archive.
fn copy_in(answer: &str) -> Option<String> {
    let v = json::parse(answer).ok()?;
    let copy = v.get("archived_snapshots")?.get("closest")?.get_str("url")?;
    let rest = copy.strip_prefix("https://").or(copy.strip_prefix("http://"))?;
    let plain = rest.starts_with("web.archive.org/web/") && rest.len() < 2000 && !rest.contains(|c: char| c.is_whitespace() || c.is_control() || "<>\"`".contains(c));
    plain.then(|| format!("https://{}", rest))
}

/// The text and the address of each picture of a page, in one line each. Nothing is loaded.
pub(super) fn pictures(html: &str) -> Vec<String> {
    let low = html.to_ascii_lowercase(); // same byte offsets as `html`
    let (mut out, mut from) = (Vec::new(), 0);
    while let Some(i) = low[from..].find("<img").map(|i| from + i) {
        let Some(end) = low[i..].find('>').map(|j| i + j) else { break };
        from = end;
        let value = |name: &str| {
            let at = low[i..end].find(&format!(" {}=", name))? + i + name.len() + 2;
            let v = &html[at..end];
            let v = match v.chars().next().filter(|c| matches!(c, '"' | '\'')) {
                Some(q) => v[1..].split(q).next(),
                None => v.split(char::is_whitespace).next(),
            };
            v.map(|v| decode_entities(&v.chars().take(PICTURE_CHARS).collect::<String>()))
        };
        let line = sanitize::clean(&format!("{} {}", value("alt").unwrap_or_default(), value("src").unwrap_or_default()));
        out.push(line.split_whitespace().collect::<Vec<_>>().join(" "));
        if out.len() >= MAX_PICTURES {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    #[test]
    fn pictures_are_named_and_never_loaded() {
        let p = pictures("<IMG class=x alt='Jane &amp; dog' src=\"/a.png\"><img src=b.png data-alt=no><p>text</p><img");
        assert_eq!(p, ["Jane & dog /a.png", "b.png"]);
        assert_eq!(pictures(&"<img alt=é>".repeat(500)).len(), MAX_PICTURES);
    }

    #[test]
    fn a_copy_in_the_archive_is_an_address_of_the_archive() {
        let copy = |url: &str| copy_in(&format!(r#"{{"archived_snapshots":{{"closest":{{"available":true,"url":"{}"}}}}}}"#, url));
        assert_eq!(copy("http://web.archive.org/web/2020/http://a.org/").unwrap(), "https://web.archive.org/web/2020/http://a.org/");
        for bad in ["http://evil.org/web/2020/", "javascript:alert(1)", "http://web.archive.org.evil.org/web/", "https://web.archive.org/web/ x"] {
            assert_eq!(copy(bad), None, "{}", bad);
        }
        assert!(copy_in(r#"{"archived_snapshots":{}}"#).is_none() && copy_in("no").is_none());
    }

    #[test]
    fn results_and_pages_come_as_data() {
        let no = AtomicBool::new(false);
        let (port, h) = searx_once(r#"{"results":[{"title":"T","url":"https://a.org/","content":"S"}]}"#.into());
        let page = "<title>T</title><p>Hello there</p><img alt=Me src=/me.png>";
        let mut w = Web { search_port: port, socks: fake_warp(page.into(), "200 OK", "text/html"), js_bin: None, pictures: true, ..Default::default() };
        assert_eq!(w.hits("\"a b\"", true, &no).unwrap()[0].snippet, "S");
        assert_eq!(h.join().unwrap(), "GET /search?q=%22a%20b%22&format=json&safesearch=0&categories=news HTTP/1.0");
        let p = w.page("http://app.example.com/", &no).unwrap();
        assert!(p.title == "T" && p.text == "Hello there" && p.pictures == ["Me /me.png"], "{:?} {:?}", p.text, p.pictures);
        assert!(w.page("http://127.0.0.1/", &no).err().unwrap().contains("not a public address"));
    }
}
