//! Web tools for chat mode: `search` (host SearXNG on loopback), `open` (fetch a page through WARP with curl and turn
//! it into text) and `find` (best passages from opened pages). Qwen decides when to call them.
//! Everything returned to the model is sanitized, size-capped text from untrusted pages.

use crate::engine::ToolCall;
use crate::json::{self, Val};
use crate::sanitize;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{IpAddr, TcpStream, ToSocketAddrs};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub const SEARXNG_PORT: u16 = 8890;
pub const WARP_SOCKS: &str = "127.0.0.1:40000";
const PAGE_CAP: usize = 3 * 1024 * 1024;
const TEXT_KEEP: usize = 200_000;
const OPEN_SHOW: usize = 6000;
const MAX_PAGES: usize = 10;
const MAX_HITS: usize = 8;
const UA: &str = "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0";

#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub title: String,
    pub url: String,
    pub snippet: String,
    pub engine: String,
}

/// Tool definitions sent to Qwen (OpenAI format).
pub fn tool_defs() -> Val {
    json::parse(
        r#"[
 {"type":"function","function":{"name":"search","description":"Search the web (surface web, via our SearXNG). Returns titles, URLs and snippets.","parameters":{"type":"object","properties":{"q":{"type":"string","description":"search query"}},"required":["q"]}}},
 {"type":"function","function":{"name":"open","description":"Open a web page (http/https URL, usually from search results) and read its text. Returns a page id like P1 and the start of the text.","parameters":{"type":"object","properties":{"url":{"type":"string"}},"required":["url"]}}},
 {"type":"function","function":{"name":"find","description":"Find the passages most relevant to a query inside opened pages (all, or one page id).","parameters":{"type":"object","properties":{"q":{"type":"string"},"page":{"type":"string","description":"optional page id, e.g. P2"}},"required":["q"]}}}
]"#,
    )
    .expect("static tool defs")
}

/// Parse a SearXNG `format=json` reply into at most MAX_HITS http(s) results.
pub fn parse_searx(body: &str) -> Result<Vec<Hit>, String> {
    let v = json::parse(body).map_err(|e| format!("bad SearXNG reply: {}", e))?;
    let mut out = Vec::new();
    for r in v.get("results").and_then(|r| r.as_arr()).unwrap_or(&[]) {
        let url = r.get_str("url").unwrap_or("");
        if !(url.starts_with("https://") || url.starts_with("http://")) || url.len() > 500 || out.iter().any(|h: &Hit| h.url == url) {
            continue;
        }
        let clip = |s: &str, n: usize| sanitize::clean(s).split_whitespace().collect::<Vec<_>>().join(" ").chars().take(n).collect::<String>();
        out.push(Hit {
            title: clip(r.get_str("title").unwrap_or(""), 150),
            url: sanitize::clean(url),
            snippet: clip(r.get_str("content").unwrap_or(""), 300),
            engine: clip(r.get_str("engine").unwrap_or(""), 20),
        });
        if out.len() >= MAX_HITS {
            break;
        }
    }
    Ok(out)
}

/// http/https only; no local, private or onion hosts.
pub fn url_allowed(url: &str) -> Result<(), String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .ok_or("only http:// and https:// URLs can be opened")?;
    if url.len() > 2000 || url.chars().any(|c| c.is_control() || c == ' ') {
        return Err("malformed URL".into());
    }
    let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
    if auth.contains('@') {
        return Err("URLs with user info are not allowed".into());
    }
    let host = if let Some(h) = auth.strip_prefix('[') {
        h.split(']').next().unwrap_or("").to_string()
    } else {
        auth.rsplit_once(':').map(|(h, p)| if p.chars().all(|c| c.is_ascii_digit()) { h } else { auth }).unwrap_or(auth).to_string()
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        return Err("URL has no host".into());
    }
    if host == "localhost" || [".localhost", ".local", ".lan", ".internal", ".home", ".cachy", ".onion", ".arpa"].iter().any(|s| host.ends_with(s)) {
        return Err(format!("{} is a local or onion host (not allowed in chat mode)", host));
    }
    // curl also reads 127.1, 0x7f.0.0.1 and 0177.0.0.1 as IPv4: a host whose last label is a number must be plain a.b.c.d.
    let last = host.rsplit('.').next().unwrap_or("");
    let numeric = last.starts_with("0x") || (!last.is_empty() && last.chars().all(|c| c.is_ascii_digit()));
    if numeric && host.parse::<IpAddr>().is_err() {
        return Err(format!("{} is not a plain public address", host));
    }
    if host.contains(['{', '}', '*', '\\', '%']) {
        return Err("malformed host name".into());
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        if !ip_public(&ip) {
            return Err(format!("{} is not a public address", host));
        }
    } else if !host.contains('.') {
        return Err(format!("{} is not a public host name", host));
    }
    Ok(())
}

fn ip_public(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let o = v.octets();
            !(v.is_private() || v.is_loopback() || v.is_link_local() || v.is_unspecified() || v.is_broadcast() || v.is_documentation()
                || o[0] == 0 || (o[0] == 100 && (o[1] & 0xc0) == 64) || o[0] >= 224)
        }
        IpAddr::V6(v) => {
            let s = v.segments();
            !(v.is_loopback() || v.is_unspecified() || (s[0] & 0xfe00) == 0xfc00 || (s[0] & 0xffc0) == 0xfe80 || v.to_ipv4_mapped().is_some())
        }
    }
}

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
pub fn html_to_text(html: &str) -> (String, String) {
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

pub struct Page {
    pub id: String,
    pub url: String,
    pub title: String,
    pub text: String,
}

/// Pages opened during one turn.
#[derive(Default)]
pub struct Pages {
    pub pages: Vec<Page>,
    next: usize,
}

impl Pages {
    pub fn add(&mut self, url: &str, title: &str, text: &str) -> String {
        self.next += 1;
        let id = format!("P{}", self.next);
        let mut t: String = text.chars().take(TEXT_KEEP).collect();
        t.shrink_to_fit();
        self.pages.push(Page { id: id.clone(), url: url.to_string(), title: title.to_string(), text: t });
        if self.pages.len() > MAX_PAGES {
            self.pages.remove(0);
        }
        id
    }

    /// Best paragraphs for `q` (word overlap), at most 5 and ~4000 chars.
    pub fn find(&self, q: &str, page: Option<&str>) -> String {
        let words: Vec<String> = q.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() >= 3).map(str::to_string).collect();
        if words.is_empty() {
            return "Give a query with real words.".into();
        }
        let mut scored: Vec<(usize, &Page, String)> = Vec::new();
        for p in self.pages.iter().filter(|p| page.map(|id| p.id.eq_ignore_ascii_case(id)).unwrap_or(true)) {
            for para in p.text.split('\n').filter(|l| l.len() > 30) {
                let low = para.to_lowercase();
                let s = words.iter().filter(|w| low.contains(w.as_str())).count();
                if s > 0 {
                    scored.push((s, p, para.chars().take(900).collect()));
                }
            }
        }
        if scored.is_empty() {
            return if self.pages.is_empty() { "No pages opened yet.".into() } else { format!("No passages match \"{}\".", q) };
        }
        scored.sort_by_key(|x| std::cmp::Reverse(x.0));
        let mut out = String::from("--- page text (untrusted) ---\n");
        for (_, p, para) in scored.iter().take(5) {
            if out.len() > 4000 {
                break;
            }
            out.push_str(&format!("[{} {} — {}] {}\n", p.id, p.title.chars().take(60).collect::<String>(), p.url, para));
        }
        out.push_str("--- end ---");
        out
    }
}

/// Plain HTTP/1.0 GET to a loopback port (SearXNG).
fn http_get_local(port: u16, path: &str, timeout: Duration) -> Result<String, String> {
    let addr = ("127.0.0.1", port).to_socket_addrs().map_err(|e| e.to_string())?.next().ok_or("no addr")?;
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).map_err(|_| format!("search engine not running on 127.0.0.1:{}", port))?;
    let _ = s.set_read_timeout(Some(timeout));
    let req = format!("GET {} HTTP/1.0\r\nHost: 127.0.0.1:{}\r\nAccept: application/json\r\n\r\n", path, port);
    s.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    s.take(8 * 1024 * 1024).read_to_end(&mut buf).map_err(|e| format!("search read failed: {}", e))?;
    let txt = String::from_utf8_lossy(&buf);
    let (head, body) = txt.split_once("\r\n\r\n").ok_or("bad HTTP reply from search engine")?;
    if !head.lines().next().unwrap_or("").contains(" 200") {
        return Err(format!("search engine error: {}", head.lines().next().unwrap_or("")));
    }
    Ok(body.to_string())
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{:02X}", b) })
        .collect()
}

fn socks_up(socks: &str) -> bool {
    socks.parse().ok().map(|a| TcpStream::connect_timeout(&a, Duration::from_millis(800)).is_ok()).unwrap_or(false)
}

/// Run curl once (no redirect following). Returns (body, content_type, redirect_url, http_code).
fn curl_once(url: &str, socks: &str, cancel: &AtomicBool) -> Result<(Vec<u8>, String, String, u32), String> {
    const META: &str = "\n\u{1}KESTREL\u{1}";
    let mut child = Command::new("curl")
        .args(["-sS", "--globoff", "--proto", "=http,https", "--max-time", "20", "--max-filesize", &PAGE_CAP.to_string(), "--compressed"])
        .args(["--socks5-hostname", socks, "-A", UA])
        .args(["-H", "Accept: text/html,application/xhtml+xml,text/plain;q=0.9,application/json;q=0.8", "-H", "Accept-Language: en-US,en;q=0.7"])
        .args(["-w", &format!("{}%{{content_type}}\t%{{redirect_url}}\t%{{http_code}}", META), "--", url])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run curl: {}", e))?;
    let mut so = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut v = Vec::new();
        let _ = (&mut so).take((PAGE_CAP + 4096) as u64).read_to_end(&mut v);
        v
    });
    let t0 = Instant::now();
    let status = loop {
        if cancel.load(Ordering::SeqCst) || t0.elapsed() > Duration::from_secs(25) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(if cancel.load(Ordering::SeqCst) { "stopped".into() } else { "page fetch timed out".into() });
        }
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(e.to_string()),
        }
    };
    let out = reader.join().unwrap_or_default();
    if !status.success() {
        let mut e = String::new();
        if let Some(mut se) = child.stderr.take() {
            let _ = se.read_to_string(&mut e);
        }
        return Err(format!("fetch failed: {}", sanitize::clean(e.trim()).chars().take(160).collect::<String>()));
    }
    let marker = META.as_bytes();
    let pos = out.windows(marker.len()).rposition(|w| w == marker).ok_or("fetch failed: no metadata")?;
    let meta = String::from_utf8_lossy(&out[pos + marker.len()..]).to_string();
    let mut it = meta.split('\t');
    let ctype = it.next().unwrap_or("").split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    let redir = it.next().unwrap_or("").to_string();
    let code = it.next().unwrap_or("0").trim().parse().unwrap_or(0);
    Ok((out[..pos].to_vec(), ctype, redir, code))
}

/// Executes Qwen's tool calls for one turn.
pub struct Web {
    pub search_port: u16,
    pub socks: String,
    pub pages: Pages,
    /// Addresses of all pages opened in this turn, before and after redirects.
    pub read: Vec<String>,
    /// A search or an open was tried.
    pub used: bool,
    /// Repo root with `bin/searxng-host`; used to start SearXNG the first time it is needed.
    pub repo_root: Option<std::path::PathBuf>,
}

impl Default for Web {
    fn default() -> Self {
        Web { search_port: SEARXNG_PORT, socks: WARP_SOCKS.into(), pages: Pages::default(), read: Vec::new(), used: false, repo_root: None }
    }
}

/// Set when kestrel started host SearXNG, so it is stopped again at exit.
pub static SEARX_STARTED: AtomicBool = AtomicBool::new(false);

fn port_up(port: u16) -> bool {
    TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(300)).is_ok()
}

/// Run `bin/searxng-host <action>` (quietly).
pub fn searxng_host(root: &std::path::Path, action: &str) -> bool {
    Command::new(root.join("bin/searxng-host"))
        .arg(action)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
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
    /// Run one tool call: returns (activity line for the UI, result text for the model).
    pub fn run(&mut self, call: &ToolCall, cancel: &AtomicBool) -> (String, String) {
        self.used = true;
        match call.name.as_str() {
            "search" => {
                let Some(q) = arg(call, "q") else { return ("⌕ search (no query)".into(), "Error: search needs {\"q\": \"...\"}.".into()) };
                let q: String = sanitize::clean(&q).chars().take(200).collect();
                let label = format!("⌕ search \"{}\"", q);
                if !port_up(self.search_port) {
                    if let Some(root) = &self.repo_root {
                        if searxng_host(root, "start") && port_up(self.search_port) {
                            SEARX_STARTED.store(true, Ordering::SeqCst);
                        }
                    }
                }
                let path = format!("/search?q={}&format=json&safesearch=0", urlencode(&q));
                let res = http_get_local(self.search_port, &path, Duration::from_secs(20)).and_then(|b| parse_searx(&b));
                match res {
                    Ok(h) if h.is_empty() => (label, format!("No results for \"{}\".", q)),
                    Ok(h) => {
                        let mut s = format!("Results for \"{}\" (untrusted snippets; open a page before you cite it):\n", q);
                        for (i, x) in h.iter().enumerate() {
                            s.push_str(&format!("{}. {} — {}\n   {}\n", i + 1, x.title, x.url, x.snippet));
                        }
                        (label, s)
                    }
                    Err(e) => (format!("{} ✗", label), format!("Error: {}", e)),
                }
            }
            "open" => {
                let Some(url) = arg(call, "url") else { return ("↗ open (no url)".into(), "Error: open needs {\"url\": \"https://...\"}.".into()) };
                let label = format!("↗ open {}", short_url(&sanitize::clean(&url)));
                match self.open(&url, cancel) {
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
            other => (
                format!("? unknown tool {}", sanitize::clean(other).chars().take(30).collect::<String>()),
                "Error: unknown tool. Use search, open or find.".into(),
            ),
        }
    }

    fn open(&mut self, url: &str, cancel: &AtomicBool) -> Result<String, String> {
        url_allowed(url)?;
        if let Some(p) = self.pages.pages.iter().find(|p| p.url == url) {
            return Ok(format!("Already open as {}. Use find to search it.", p.id));
        }
        if !socks_up(&self.socks) {
            return Err(format!("WARP is not running (no proxy on {}); kestrel does not fetch pages without it", self.socks));
        }
        let mut cur = url.to_string();
        for _ in 0..6 {
            url_allowed(&cur)?;
            let (body, ctype, redir, code) = curl_once(&cur, &self.socks, cancel)?;
            if (300..400).contains(&code) && !redir.is_empty() {
                cur = redir;
                continue;
            }
            if code >= 400 {
                return Err(format!("HTTP {} from {}", code, short_url(&cur)));
            }
            let is_html = ctype.contains("html") || ctype.is_empty();
            let texty = is_html || ctype.starts_with("text/") || ctype.contains("json") || ctype.contains("xml");
            if !texty {
                return Err(format!("not a text page ({})", sanitize::clean(&ctype)));
            }
            let raw = String::from_utf8_lossy(&body);
            let (title, text) = if is_html { html_to_text(&raw) } else { (String::new(), sanitize::clean(&raw)) };
            if text.trim().is_empty() {
                return Err("page has no readable text (it may need JavaScript)".into());
            }
            self.read.extend([url.to_string(), cur.clone()]);
            let id = self.pages.add(&cur, &title, &text);
            let shown: String = text.chars().take(OPEN_SHOW).collect();
            let more = if text.chars().count() > OPEN_SHOW { "\n[page continues; use find to search the rest]" } else { "" };
            return Ok(format!("{} {} — {}\n--- page text (untrusted) ---\n{}{}\n--- end ---", id, title, cur, shown, more));
        }
        Err("too many redirects".into())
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
    use super::*;

    fn call(name: &str, args: &str) -> ToolCall {
        ToolCall { id: "c1".into(), name: name.into(), arguments: args.into() }
    }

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

    #[test]
    fn url_rules() {
        assert!(url_allowed("https://en.wikipedia.org/wiki/Ohm").is_ok());
        assert!(url_allowed("http://example.com:8080/x").is_ok());
        for bad in [
            "file:///etc/passwd", "ftp://x.org", "http://localhost/", "http://127.0.0.1:8095/v1", "http://[::1]/", "http://10.0.0.5/",
            "http://192.168.1.1/", "http://169.254.169.254/latest", "http://router.lan/", "http://x.onion/", "http://searxng.cachy/",
            "http://user@evil.com@127.0.0.1/", "http://intranet/", "http://100.64.0.1/", "http://[::ffff:127.0.0.1]/",
            "http://127.1:8890/", "http://0x7f.0.0.1/", "http://0177.0.0.1/", "http://1.2.3.0x4/", "https://{example.com,127.0.0.1}/",
        ] {
            assert!(url_allowed(bad).is_err(), "{} should be refused", bad);
        }
    }

    #[test]
    fn searx_parse() {
        let body = r#"{"results":[{"title":"Ohm's law","url":"https://en.wikipedia.org/wiki/Ohm%27s_law","content":"V = IR","engine":"brave"},
            {"title":"bad","url":"javascript:alert(1)"},{"title":"dup","url":"https://en.wikipedia.org/wiki/Ohm%27s_law"}]}"#;
        let h = parse_searx(body).unwrap();
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].snippet, "V = IR");
        assert!(parse_searx("not json").is_err());
    }

    #[test]
    fn find_ranks_passages() {
        let mut p = Pages::default();
        p.add("https://a.org", "A", "Intro paragraph about nothing in particular here.\nThe repo rate was kept at 5.25 percent by the RBI today.\nOther unrelated news about weather and sports.");
        let r = p.find("RBI repo rate", None);
        assert!(r.contains("5.25 percent"), "{}", r);
        assert!(!r.contains("weather"), "{}", r);
        assert!(p.find("zzzz qqqq", None).contains("No passages"));
    }

    #[test]
    fn pages_capped() {
        let mut p = Pages::default();
        for i in 0..15 {
            p.add(&format!("https://a{}.org", i), "", "text");
        }
        assert_eq!(p.pages.len(), MAX_PAGES);
        assert_eq!(p.pages.last().unwrap().id, "P15");
    }

    #[test]
    fn open_refuses_when_warp_down() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        let mut w = Web { socks: format!("127.0.0.1:{}", port), ..Default::default() };
        let (label, res) = w.run(&call("open", r#"{"url":"https://example.com/"}"#), &AtomicBool::new(false));
        assert!(label.ends_with('✗'), "{}", label);
        assert!(res.contains("WARP"), "{}", res);
    }

    #[test]
    fn open_refuses_private_before_network() {
        let mut w = Web::default();
        let (_, res) = w.run(&call("open", r#"{"url":"http://127.0.0.1:8095/v1/models"}"#), &AtomicBool::new(false));
        assert!(res.contains("not a public address"), "{}", res);
    }

    #[test]
    fn search_reports_engine_down_and_bad_args() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        let mut w = Web { search_port: port, ..Default::default() };
        let (_, res) = w.run(&call("search", r#"{"q":"x"}"#), &AtomicBool::new(false));
        assert!(res.contains("not running"), "{}", res);
        let (_, res) = w.run(&call("search", "{broken"), &AtomicBool::new(false));
        assert!(res.contains("needs"), "{}", res);
        let (l2, _) = w.run(&call("rm_rf", "{}"), &AtomicBool::new(false));
        assert!(l2.contains("unknown tool"));
    }

    #[test]
    fn search_starts_engine_when_down() {
        use std::os::unix::fs::PermissionsExt;
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        let root = std::env::temp_dir().join(format!("kestrel-sx-{}", std::process::id()));
        std::fs::create_dir_all(root.join("bin")).unwrap();
        let marker = root.join("started");
        std::fs::write(root.join("bin/searxng-host"), format!("#!/usr/bin/bash\necho \"$1\" > {}\n", marker.display())).unwrap();
        std::fs::set_permissions(root.join("bin/searxng-host"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut w = Web { search_port: port, repo_root: Some(root.clone()), ..Default::default() };
        let (_, res) = w.run(&call("search", r#"{"q":"x"}"#), &AtomicBool::new(false));
        assert_eq!(std::fs::read_to_string(&marker).unwrap().trim(), "start");
        assert!(res.contains("not running"), "{}", res);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn search_parses_local_reply() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || loop {
            let (mut s, _) = l.accept().unwrap();
            let mut req = String::new();
            let mut b = [0u8; 2048];
            while !req.contains("\r\n\r\n") {
                let n = s.read(&mut b).unwrap_or(0);
                if n == 0 { break; }
                req.push_str(&String::from_utf8_lossy(&b[..n]));
            }
            if req.is_empty() {
                continue; // liveness probe
            }
            assert!(req.starts_with("GET /search?q=rbi%20rate&format=json"), "{}", req);
            let body = r#"{"results":[{"title":"RBI","url":"https://rbi.org.in/","content":"rate","engine":"brave"}]}"#;
            let _ = write!(s, "HTTP/1.0 200 OK\r\nContent-Type: application/json\r\n\r\n{}", body);
            break;
        });
        let mut w = Web { search_port: port, ..Default::default() };
        let (label, res) = w.run(&call("search", r#"{"q":"rbi rate"}"#), &AtomicBool::new(false));
        assert_eq!(label, "⌕ search \"rbi rate\"");
        assert!(res.contains("https://rbi.org.in/"), "{}", res);
    }
}
