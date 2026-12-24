//! Web tools for chat mode: `search` (host SearXNG on loopback), `open` (fetch a page through WARP with curl and turn
//! it into text), `find` (best passages from opened pages) and `links` (where opened pages lead). Qwen decides when to call them.
//! Everything returned to the model is sanitized, size-capped text from untrusted pages.

mod address;
mod fetch;
mod html;
mod markdown;
mod javascript;
mod links;
mod pages;
mod raw;
mod search;
#[cfg(test)]
pub(crate) mod testutil;

pub use search::{searxng_host, SEARX_STARTED};

use crate::engine::ToolCall;
use crate::json::{self, Val};
use crate::sanitize;
pub(crate) use javascript::{on_path, Group};
use javascript::JS_LIMIT;
use pages::Pages;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

pub const SEARXNG_PORT: u16 = 8890;
pub const WARP_SOCKS: &str = "127.0.0.1:40000";

/// Search result addresses remembered for `knows_url`.
const MAX_FOUND: usize = 500;

/// How much one turn may collect.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Limits {
    /// Search results per query.
    hits: usize,
    /// Pages kept open.
    pages: usize,
    /// Characters shown per opened page.
    show: usize,
}

impl Limits {
    const NORMAL: Limits = Limits { hits: 8, pages: 10, show: 6000 };
    const DEEP: Limits = Limits { hits: 12, pages: 18, show: 9000 };
}

/// Tool definitions sent to Qwen (OpenAI format).
pub fn tool_defs() -> Val {
    json::parse(
        r#"[
 {"type":"function","function":{"name":"search","description":"Search the web (surface web, via our SearXNG). Returns titles, URLs and snippets.","parameters":{"type":"object","properties":{"q":{"type":"string","description":"search query"},"time_range":{"type":"string","enum":["day","week","month","year"]},"categories":{"type":"string","enum":["general","news","it","science"]}},"required":["q"]}}},
 {"type":"function","function":{"name":"open","description":"Open a web page (http/https URL, usually from search results) and read its text. Returns a page id like P1 and the start of the text. PDFs work too. To read a long page or PDF to its end, open it again with offset.","parameters":{"type":"object","properties":{"url":{"type":"string"},"offset":{"type":"integer","description":"optional: characters to skip, to read on in a long page"}},"required":["url"]}}},
 {"type":"function","function":{"name":"find","description":"Find the passages most relevant to a query inside opened pages (all, or one page id).","parameters":{"type":"object","properties":{"q":{"type":"string"},"page":{"type":"string","description":"optional page id, e.g. P2"}},"required":["q"]}}},
 {"type":"function","function":{"name":"links","description":"List the links of opened pages, to go on from a page to the ones it links to. Open a link to read it.","parameters":{"type":"object","properties":{"page":{"type":"string","description":"optional page id, e.g. P2"},"find":{"type":"string","description":"optional: only links with these words in their text or address"}}}}}
]"#,
    )
    .expect("static tool defs")
}

/// Executes Qwen's tool calls for one turn.
pub struct Web {
    pub search_port: u16,
    pub socks: String,
    pub pages: Pages,
    /// Addresses of all pages opened in this turn, before and after redirects.
    pub read: Vec<String>,
    /// Addresses from the search results of this turn, the newest `MAX_FOUND`.
    pub found: Vec<String>,
    /// A search or an open was tried.
    pub used: bool,
    /// Repo root with `bin/searxng-host`; used to start SearXNG the first time it is needed.
    pub repo_root: Option<PathBuf>,
    /// Deep research: more hits, more open pages and more text per page.
    pub deep: bool,
    /// lightpanda, for pages that have no text without JavaScript. None: not installed.
    pub js_bin: Option<PathBuf>,
    /// Hard wall-time limit of one lightpanda run.
    pub js_limit: Duration,
    /// pdftotext, for PDFs. None: not installed.
    pub pdf_bin: Option<String>,
    /// For scanned PDFs; None (runs without the user): never.
    pub ocr: Option<crate::vision::Tools>,
    /// Note the pictures of the pages, for `/footprint`.
    pub pictures: bool,
}

impl Default for Web {
    fn default() -> Self {
        Web {
            search_port: SEARXNG_PORT,
            socks: WARP_SOCKS.into(),
            pages: Pages::default(),
            read: Vec::new(),
            found: Vec::new(),
            used: false,
            repo_root: None,
            deep: false,
            js_bin: on_path("lightpanda"),
            js_limit: JS_LIMIT,
            pdf_bin: crate::pdf::find_bin(),
            ocr: None,
            pictures: false,
        }
    }
}

fn arg(call: &ToolCall, k: &str) -> Option<String> {
    json::parse(&call.arguments).ok()?.get_str(k).map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn short_url(u: &str) -> String {
    let s = u.trim_start_matches("https://").trim_start_matches("http://").trim_start_matches("www.");
    if s.chars().count() > 60 {
        format!("{}…", s.chars().take(59).collect::<String>())
    } else {
        s.to_string()
    }
}

impl Web {
    /// Did exactly this address come from a search result of this turn, a link of a page still held, or an opened page?
    /// Then opening it tells the site nothing that Qwen made up.
    pub fn knows_url(&self, url: &str) -> bool {
        self.found.iter().chain(&self.read).any(|u| u == url) || self.pages.pages.iter().any(|p| p.url == url || p.links.iter().any(|l| l.1 == url))
    }

    /// Would `open` try this address at all?
    pub fn may_open(url: &str) -> bool {
        address::url_allowed(url).is_ok()
    }

    /// Is it a search result or an opened page, and not only a link? A site chooses the links of its pages itself.
    pub fn found_or_read(&self, url: &str) -> bool {
        self.found.iter().chain(&self.read).any(|u| u == url)
    }

    fn remember_found(&mut self, urls: impl Iterator<Item = String>) {
        for u in urls {
            if !self.found.contains(&u) {
                self.found.push(u);
            }
        }
        let extra = self.found.len().saturating_sub(MAX_FOUND);
        self.found.drain(..extra);
    }

    /// Run one tool call: returns (activity line for the UI, result text for the model).
    pub fn run(&mut self, call: &ToolCall, cancel: &AtomicBool) -> (String, String) {
        self.used = true;
        match call.name.as_str() {
            "search" => self.search(call, cancel),
            "open" => {
                let Some(url) = arg(call, "url") else { return ("↗ open (no url)".into(), "Error: open needs {\"url\": \"https://...\"}.".into()) };
                let mut label = format!("↗ open {}", short_url(&sanitize::clean(&url)));
                let mut js = false;
                let offset = json::parse(&call.arguments).ok().and_then(|a| a.get("offset")?.as_u64()).filter(|o| *o > 0);
                if let Some(o) = offset {
                    label.push_str(&format!(" from {}", o));
                }
                let res = self.open(&url, offset.map(|o| o as usize), cancel, &mut js);
                if js {
                    label.push_str(" · JavaScript");
                }
                match res {
                    Ok(r) => (label, r),
                    Err(e) => (format!("{} ✗", label), format!("Error: {}", e)),
                }
            }
            "find" => {
                let Some(q) = arg(call, "q") else { return ("⌕ find (no query)".into(), "Error: find needs {\"q\": \"...\"}.".into()) };
                let page = arg(call, "page");
                let q: String = sanitize::clean(&q).chars().take(200).collect();
                (format!("⌕ find \"{}\"", q), self.pages.find(&q, page.as_deref()))
            }
            "links" => {
                let short = |k: &str, n: usize| arg(call, k).map(|v| sanitize::clean(&v).split_whitespace().collect::<Vec<_>>().join(" ").chars().take(n).collect::<String>());
                let (page, find) = (short("page", 10), short("find", 200));
                let mut label = String::from("⌕ links");
                if let Some(p) = &page {
                    label.push_str(&format!(" {}", p));
                }
                if let Some(f) = &find {
                    label.push_str(&format!(" \"{}\"", f));
                }
                (label, self.pages.links(page.as_deref(), find.as_deref()))
            }
            other => (
                format!("? unknown tool {}", sanitize::clean(other).chars().take(30).collect::<String>()),
                "Error: unknown tool. Use search, open, find or links.".into(),
            ),
        }
    }

    fn limits(&self) -> Limits {
        if self.deep { Limits::DEEP } else { Limits::NORMAL }
    }
}

/// Small helper so callers can build a tool-result message.
pub fn tool_result_msg(call: &ToolCall, content: &str) -> Val {
    let mut m = BTreeMap::new();
    m.insert("role".to_string(), Val::Str("tool".into()));
    m.insert("tool_call_id".to_string(), Val::Str(call.id.clone()));
    m.insert("name".to_string(), Val::Str(call.name.clone()));
    m.insert("content".to_string(), Val::Str(content.to_string()));
    Val::Obj(m)
}

/// The assistant message that requested `calls` (needed before tool results).
pub fn assistant_calls_msg(content: &str, calls: &[ToolCall]) -> Val {
    let mut arr = Vec::new();
    for c in calls {
        let mut f = BTreeMap::new();
        f.insert("name".to_string(), Val::Str(c.name.clone()));
        f.insert("arguments".to_string(), Val::Str(c.arguments.clone()));
        let mut t = BTreeMap::new();
        t.insert("id".to_string(), Val::Str(c.id.clone()));
        t.insert("type".to_string(), Val::Str("function".into()));
        t.insert("function".to_string(), Val::Obj(f));
        arr.push(Val::Obj(t));
    }
    let mut m = BTreeMap::new();
    m.insert("role".to_string(), Val::Str("assistant".into()));
    m.insert("content".to_string(), Val::Str(content.to_string()));
    m.insert("tool_calls".to_string(), Val::Arr(arr));
    Val::Obj(m)
}

#[cfg(test)]
mod tests {
    use super::search::parse_searx;
    use super::testutil::*;
    use super::*;

    #[test]
    fn deep_raises_limits() {
        let rs: Vec<String> = (0..20).map(|i| format!(r#"{{"title":"t","url":"https://a{}.org/"}}"#, i)).collect();
        let body = format!(r#"{{"results":[{}]}}"#, rs.join(","));
        let long = format!("<p>{}</p>", "word ".repeat(4000));
        for (deep, hits, show) in [(false, 8, 6000), (true, 12, 9000)] {
            assert_eq!(parse_searx(&body, hits).unwrap().len(), hits);
            let (port, h) = searx_once(body.clone());
            let mut w = Web { search_port: port, socks: fake_warp(long.clone(), "200 OK", "text/html"), deep, ..Default::default() };
            let (_, res) = w.run(&call("search", r#"{"q":"x"}"#), &AtomicBool::new(false));
            h.join().unwrap();
            assert_eq!(res.matches("https://a").count(), hits);
            let (_, res) = w.run(&call("open", OPEN_APP), &AtomicBool::new(false));
            let shown = res.split("(untrusted) ---\n").nth(1).unwrap().split("\n[page continues").next().unwrap();
            assert_eq!(shown.chars().count(), show);
        }
    }

    #[test]
    fn tool_names() {
        let defs = tool_defs();
        let names: Vec<_> = defs.as_arr().unwrap().iter().map(|d| d.get("function").unwrap().get_str("name").unwrap()).collect();
        assert_eq!(names, ["search", "open", "find", "links"]);
    }

    #[test]
    fn knows_search_results_and_forgets_the_oldest() {
        let (port, h) = searx_once(r#"{"results":[{"title":"see https://c.org/","url":"https://a.org/x"}]}"#.into());
        let mut w = Web { search_port: port, ..Default::default() };
        assert!(!w.knows_url("https://a.org/x"));
        w.run(&call("search", r#"{"q":"https://q.org/"}"#), &AtomicBool::new(false));
        h.join().unwrap();
        assert!(w.knows_url("https://a.org/x") && w.read.is_empty());
        for u in ["https://a.org/", "https://a.org/x/", "http://a.org/x", "https://c.org/", "https://q.org/"] {
            assert!(!w.knows_url(u), "{}", u);
        }
        w.remember_found((0..MAX_FOUND).map(|i| format!("https://n.org/{}", i)));
        assert!(w.found.len() == MAX_FOUND && !w.knows_url("https://a.org/x") && w.knows_url("https://n.org/0"));
    }
}
