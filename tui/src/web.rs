//! Web tools for chat mode: `search` (host SearXNG on loopback), `open` (fetch a page through WARP with curl and turn
//! it into text) and `find` (best passages from opened pages). Qwen decides when to call them.
//! Everything returned to the model is sanitized, size-capped text from untrusted pages.

use crate::engine::ToolCall;
use crate::json::{self, Val};
use crate::sanitize;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{IpAddr, TcpStream, ToSocketAddrs};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub const SEARXNG_PORT: u16 = 8890;
pub const WARP_SOCKS: &str = "127.0.0.1:40000";
const PAGE_CAP: usize = 3 * 1024 * 1024;
const TEXT_KEEP: usize = 200_000;
/// A script page with less readable text than this is tried again with JavaScript.
const NEAR_EMPTY: usize = 200;
/// Hard wall-time limit of one JavaScript fetch; lightpanda's own limits below end it earlier.
const JS_LIMIT: Duration = Duration::from_secs(19);
const JS_TERMINATE_MS: &str = "16000";
const JS_WAIT_MS: &str = "11000";
const TIME_RANGES: [&str; 4] = ["day", "week", "month", "year"];
const CATEGORIES: [&str; 4] = ["general", "news", "it", "science"];
const UA: &str = "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0";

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
 {"type":"function","function":{"name":"search","description":"Search the web (surface web, via our SearXNG). Returns titles, URLs and snippets.","parameters":{"type":"object","properties":{"q":{"type":"string","description":"search query"},"time_range":{"type":"string","enum":["day","week","month","year"]},"categories":{"type":"string","enum":["general","news","it","science"]}},"required":["q"]}}},
 {"type":"function","function":{"name":"open","description":"Open a web page (http/https URL, usually from search results) and read its text. Returns a page id like P1 and the start of the text.","parameters":{"type":"object","properties":{"url":{"type":"string"}},"required":["url"]}}},
 {"type":"function","function":{"name":"find","description":"Find the passages most relevant to a query inside opened pages (all, or one page id).","parameters":{"type":"object","properties":{"q":{"type":"string"},"page":{"type":"string","description":"optional page id, e.g. P2"}},"required":["q"]}}}
]"#,
    )
    .expect("static tool defs")
}

/// Parse a SearXNG `format=json` reply into at most `max_hits` http(s) results.
pub fn parse_searx(body: &str, max_hits: usize) -> Result<Vec<Hit>, String> {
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
        if out.len() >= max_hits {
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
    /// Add a page and drop the oldest ones above `max_pages`.
    pub fn add(&mut self, url: &str, title: &str, text: &str, max_pages: usize) -> String {
        self.next += 1;
        let id = format!("P{}", self.next);
        let mut t: String = text.chars().take(TEXT_KEEP).collect();
        t.shrink_to_fit();
        self.pages.push(Page { id: id.clone(), url: url.to_string(), title: title.to_string(), text: t });
        let extra = self.pages.len().saturating_sub(max_pages);
        self.pages.drain(..extra);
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

/// First executable `name` on PATH.
fn on_path(name: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join(name))
        .find(|p| p.is_absolute() && p.metadata().map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false))
}

/// A child that leads its own process group; the whole group is killed when this is dropped.
struct Group(Child);

impl Drop for Group {
    fn drop(&mut self) {
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        // The leader is not reaped yet, so its group id cannot belong to anyone else.
        unsafe { kill(-(self.0.id() as i32), 9) };
        let _ = self.0.wait();
    }
}

/// URL patterns lightpanda must not request. Only defence in depth: WARP reaches no local address, and the final URL is
/// checked with `url_allowed`. (`--block-private-networks` would block the loopback proxy itself.)
fn js_block_patterns() -> Vec<String> {
    let mut v: Vec<String> = ["file:*", "*://localhost*", "*://[*", "*://0.*", "*://0x7f*", "*://0177.*", "*://10.*", "*://127.*", "*://169.254.*", "*://192.168.*"]
        .map(String::from)
        .to_vec();
    v.extend((16..32).map(|n| format!("*://172.{}.*", n)));
    v.extend((64..128).map(|n| format!("*://100.{}.*", n)));
    for tld in ["localhost", "local", "lan", "internal", "home", "cachy", "onion", "arpa"] {
        v.extend([format!("*.{}/*", tld), format!("*.{}:*", tld)]);
    }
    v
}

/// Load `url` with lightpanda (JavaScript on) through the WARP proxy. Returns (html, final URL).
fn js_fetch(bin: &Path, url: &str, socks: &str, limit: Duration, cancel: &AtomicBool) -> Result<(String, String), String> {
    url_allowed(url)?;
    let t0 = Instant::now();
    let mut cmd = Command::new(bin);
    cmd.args(["fetch", "--json", "--dump", "html", "--strip-mode", "js", "--strip-mode", "css", "--log-level", "fatal"])
        .args(["--http-proxy", &format!("socks5h://{}", socks)])
        .args(["--wait-until", "done", "--wait-ms", JS_WAIT_MS, "--terminate-ms", JS_TERMINATE_MS])
        // JSON escaping makes the dump longer, so it is cut well below PAGE_CAP.
        .args(["--dump-max-bytes", &(PAGE_CAP / 2).to_string(), "--http-max-response-size", &PAGE_CAP.to_string(), "--v8-max-heap-mb", "256"]);
    for p in js_block_patterns() {
        cmd.args(["--block-urls", &p]);
    }
    let child = cmd
        .arg(url)
        .env_clear()
        .envs([("PATH", "/usr/bin:/bin"), ("HOME", "/nonexistent"), ("LIGHTPANDA_DISABLE_TELEMETRY", "true")])
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|e| format!("cannot run lightpanda: {}", e))?;
    let mut group = Group(child);
    let so = group.0.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut v = Vec::new();
        let _ = so.take(PAGE_CAP as u64 + 1).read_to_end(&mut v);
        let _ = tx.send(v);
    });
    let out = loop {
        if cancel.load(Ordering::SeqCst) {
            return Err("stopped".into());
        }
        if t0.elapsed() >= limit {
            return Err("timed out".into());
        }
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(v) => break v,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err("no output".into()),
        }
    };
    drop(group);
    if out.len() > PAGE_CAP {
        return Err("page too large".into());
    }
    let v = json::parse(&String::from_utf8_lossy(&out)).map_err(|_| "no usable output".to_string())?;
    let clip = |s: &str| sanitize::clean(s).chars().take(60).collect::<String>();
    if let Some(e) = v.get_str("error") {
        return Err(clip(e));
    }
    let last = v.get_str("url").ok_or("no final URL")?;
    url_allowed(last).map_err(|e| format!("it led to a refused address: {}", e.chars().take(120).collect::<String>()))?;
    match v.get("http_status").and_then(|c| c.as_u64()) {
        Some(200..=299) => {}
        c => return Err(format!("HTTP {}", c.unwrap_or(0))),
    }
    if !matches!(v.get("bot_challenge"), None | Some(Val::Null) | Some(Val::Bool(false))) {
        return Err("the site asks for a bot check".into());
    }
    Ok((v.get_str("content").ok_or("no content")?.to_string(), sanitize::clean(last)))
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
    pub repo_root: Option<PathBuf>,
    /// Deep research: more hits, more open pages and more text per page.
    pub deep: bool,
    /// lightpanda, for pages that have no text without JavaScript. None: not installed.
    pub js_bin: Option<PathBuf>,
    /// Hard wall-time limit of one lightpanda run.
    pub js_limit: Duration,
}

impl Default for Web {
    fn default() -> Self {
        Web {
            search_port: SEARXNG_PORT,
            socks: WARP_SOCKS.into(),
            pages: Pages::default(),
            read: Vec::new(),
            used: false,
            repo_root: None,
            deep: false,
            js_bin: on_path("lightpanda"),
            js_limit: JS_LIMIT,
        }
    }
}

/// Set when kestrel started host SearXNG, so it is stopped again at exit.
pub static SEARX_STARTED: AtomicBool = AtomicBool::new(false);

fn port_up(port: u16) -> bool {
    TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(300)).is_ok()
}

/// Run `bin/searxng-host <action>` (quietly).
pub fn searxng_host(root: &Path, action: &str) -> bool {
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

/// Optional argument that must be exactly one of `allowed`. Absent, null and "" mean not given.
fn choice(call: &ToolCall, k: &str, allowed: &[&'static str]) -> Result<Option<&'static str>, String> {
    let args = json::parse(&call.arguments).unwrap_or(Val::Null);
    let given = match args.get(k) {
        None | Some(Val::Null) => return Ok(None),
        Some(v) => v.as_str(),
    };
    if given == Some("") {
        return Ok(None);
    }
    match allowed.iter().find(|a| given == Some(**a)) {
        Some(a) => Ok(Some(a)),
        None => Err(format!("{} must be one of: {}", k, allowed.join(", "))),
    }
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
                let mut label = format!("⌕ search \"{}\"", q);
                let mut path = format!("/search?q={}&format=json&safesearch=0", urlencode(&q));
                for (k, allowed) in [("time_range", &TIME_RANGES), ("categories", &CATEGORIES)] {
                    match choice(call, k, allowed) {
                        Ok(None) => {}
                        Ok(Some(v)) => {
                            path.push_str(&format!("&{}={}", k, v));
                            label.push_str(&format!(" · {}", v));
                        }
                        Err(e) => return (format!("{} ✗", label), format!("Error: {}.", e)),
                    }
                }
                if !port_up(self.search_port) {
                    if let Some(root) = &self.repo_root {
                        if searxng_host(root, "start") && port_up(self.search_port) {
                            SEARX_STARTED.store(true, Ordering::SeqCst);
                        }
                    }
                }
                let res = http_get_local(self.search_port, &path, Duration::from_secs(20)).and_then(|b| parse_searx(&b, self.limits().hits));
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
                let mut label = format!("↗ open {}", short_url(&sanitize::clean(&url)));
                let mut js = false;
                let res = self.open(&url, cancel, &mut js);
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
            other => (
                format!("? unknown tool {}", sanitize::clean(other).chars().take(30).collect::<String>()),
                "Error: unknown tool. Use search, open or find.".into(),
            ),
        }
    }

    fn limits(&self) -> Limits {
        if self.deep { Limits::DEEP } else { Limits::NORMAL }
    }

    /// Open a page. `js` is set when lightpanda was run for it.
    fn open(&mut self, url: &str, cancel: &AtomicBool, js: &mut bool) -> Result<String, String> {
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
            let (mut title, mut text) = if is_html { html_to_text(&raw) } else { (String::new(), sanitize::clean(&raw)) };
            // Tier 2: the page is there, but its text is made by scripts.
            let scripted = code == 200 && is_html && text.trim().chars().count() < NEAR_EMPTY && raw.to_ascii_lowercase().contains("<script");
            let mut why = String::new();
            if let (true, Some(bin)) = (scripted, self.js_bin.as_deref()) {
                let got = if socks_up(&self.socks) {
                    *js = true;
                    js_fetch(bin, &cur, &self.socks, self.js_limit, cancel)
                } else {
                    Err("WARP is down".into())
                };
                if cancel.load(Ordering::SeqCst) {
                    return Err("stopped".into());
                }
                match got.map(|(html, last)| (html_to_text(&html), last)) {
                    Ok(((t, x), last)) if !x.trim().is_empty() => (title, text, cur) = (t, x, last),
                    Ok(_) => why = "; no text with JavaScript either".into(),
                    Err(e) => why = format!("; JavaScript try failed: {}", e),
                }
            }
            if text.trim().is_empty() {
                return Err(format!("page has no readable text (it may need JavaScript){}", why));
            }
            self.read.extend([url.to_string(), cur.clone()]);
            let lim = self.limits();
            let id = self.pages.add(&cur, &title, &text, lim.pages);
            let shown: String = text.chars().take(lim.show).collect();
            let more = if text.chars().count() > lim.show { "\n[page continues; use find to search the rest]" } else { "" };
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

    /// Nothing listens here. (A port that was bound and freed again can be taken by a test running in parallel.)
    const DEAD_PORT: u16 = 1;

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
        let h = parse_searx(body, 8).unwrap();
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].snippet, "V = IR");
        assert!(parse_searx("not json", 8).is_err());
    }

    #[test]
    fn find_ranks_passages() {
        let mut p = Pages::default();
        p.add("https://a.org", "A", "Intro paragraph about nothing in particular here.\nThe repo rate was kept at 5.25 percent by the RBI today.\nOther unrelated news about weather and sports.", 10);
        let r = p.find("RBI repo rate", None);
        assert!(r.contains("5.25 percent"), "{}", r);
        assert!(!r.contains("weather"), "{}", r);
        assert!(p.find("zzzz qqqq", None).contains("No passages"));
    }

    #[test]
    fn pages_capped() {
        for lim in [Limits::NORMAL, Limits::DEEP] {
            let mut p = Pages::default();
            for i in 0..25 {
                p.add(&format!("https://a{}.org", i), "", "text", lim.pages);
            }
            assert_eq!(p.pages.len(), lim.pages);
            assert_eq!(p.pages.last().unwrap().id, "P25");
        }
    }

    #[test]
    fn open_refuses_when_warp_down() {
        let mut w = Web { socks: format!("127.0.0.1:{}", DEAD_PORT), ..Default::default() };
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
        let mut w = Web { search_port: DEAD_PORT, ..Default::default() };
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
        let root = std::env::temp_dir().join(format!("kestrel-sx-{}", std::process::id()));
        std::fs::create_dir_all(root.join("bin")).unwrap();
        let marker = root.join("started");
        std::fs::write(root.join("bin/searxng-host"), format!("#!/usr/bin/bash\necho \"$1\" > {}\n", marker.display())).unwrap();
        std::fs::set_permissions(root.join("bin/searxng-host"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut w = Web { search_port: DEAD_PORT, repo_root: Some(root.clone()), ..Default::default() };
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

    /// One-shot local HTTP server: answers the first real request with `body`, returns its request line.
    fn searx_once(body: String) -> (u16, std::thread::JoinHandle<String>) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let h = std::thread::spawn(move || loop {
            let (mut s, _) = l.accept().unwrap();
            let req = read_head(&mut s);
            if req.is_empty() {
                continue; // liveness probe
            }
            let _ = write!(s, "HTTP/1.0 200 OK\r\n\r\n{}", body);
            return req.lines().next().unwrap().to_string();
        });
        (port, h)
    }

    fn read_head(s: &mut TcpStream) -> String {
        let (mut req, mut b) = (String::new(), [0u8; 2048]);
        while !req.contains("\r\n\r\n") {
            match s.read(&mut b) {
                Ok(n) if n > 0 => req.push_str(&String::from_utf8_lossy(&b[..n])),
                _ => break,
            }
        }
        req
    }

    #[test]
    fn search_filters_are_allowlisted() {
        let (port, h) = searx_once(r#"{"results":[]}"#.into());
        let mut w = Web { search_port: port, ..Default::default() };
        let no = AtomicBool::new(false);
        for (args, want) in [
            (r#"{"q":"x","time_range":"decade"}"#, "time_range must be one of: day, week, month, year"),
            (r#"{"q":"x","time_range":"day&q=evil"}"#, "time_range must be"),
            (r#"{"q":"x","categories":"files"}"#, "categories must be one of: general, news, it, science"),
            (r#"{"q":"x","categories":["news"]}"#, "categories must be"),
            (r#"{"q":"x","categories":7}"#, "categories must be"),
        ] {
            let (label, res) = w.run(&call("search", args), &no);
            assert!(label.ends_with('✗') && res.starts_with("Error: ") && res.contains(want) && !res.contains("evil"), "{}", res);
        }
        let (label, _) = w.run(&call("search", r#"{"q":"x","time_range":"week","categories":"news"}"#), &no);
        assert_eq!(label, "⌕ search \"x\" · week · news");
        // The first request the server saw is the valid one.
        assert_eq!(h.join().unwrap(), "GET /search?q=x&format=json&safesearch=0&time_range=week&categories=news HTTP/1.0");
        let (port, h) = searx_once(r#"{"results":[]}"#.into());
        w.search_port = port;
        w.run(&call("search", r#"{"q":"x","time_range":"","categories":null}"#), &no);
        assert_eq!(h.join().unwrap(), "GET /search?q=x&format=json&safesearch=0 HTTP/1.0");
    }

    #[test]
    fn tool_defs_match_allowlists() {
        let d = tool_defs();
        let props = d.as_arr().unwrap()[0].get("function").unwrap().get("parameters").unwrap().get("properties").unwrap().clone();
        for (k, allowed) in [("time_range", TIME_RANGES), ("categories", CATEGORIES)] {
            let e: Vec<&str> = props.get(k).unwrap().get("enum").unwrap().as_arr().unwrap().iter().filter_map(|v| v.as_str()).collect();
            assert_eq!(e, allowed);
        }
    }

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

    // ---- JavaScript fallback: curl talks to a fake WARP (SOCKS5) proxy, lightpanda is a script ----

    const OPEN_APP: &str = r#"{"url":"http://app.example.com/"}"#;
    const SHELL: &str = "<html><title>App</title><body><div id=root></div><script src=a.js></script></body></html>";

    /// SOCKS5 proxy that answers every request itself with one fixed page. Returns its address.
    fn fake_warp(body: String, status: &'static str, ctype: &'static str) -> String {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let mut s = s.unwrap();
                let mut b = [0u8; 262];
                if s.read_exact(&mut b[..2]).is_err() {
                    continue; // liveness probe
                }
                let n = b[1] as usize;
                s.read_exact(&mut b[..n]).unwrap();
                s.write_all(&[5, 0]).unwrap();
                s.read_exact(&mut b[..5]).unwrap();
                let n = b[4] as usize + 2;
                s.read_exact(&mut b[..n]).unwrap();
                s.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).unwrap();
                read_head(&mut s);
                let _ = write!(s, "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", status, ctype, body.len(), body);
            }
        });
        addr
    }

    /// Folder with a fake `lightpanda`; removed on drop.
    struct Fake(PathBuf);

    impl Fake {
        fn new(name: &str, script: &str) -> Fake {
            use std::os::unix::fs::PermissionsExt;
            let d = std::env::temp_dir().join(format!("kestrel-lp-{}-{}", name, std::process::id()));
            std::fs::create_dir_all(&d).unwrap();
            // Written by a child process: a write handle inherited by another test's fork would give "text file busy".
            let mut c = Command::new("tee").arg(d.join("lightpanda")).stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
            write!(c.stdin.take().unwrap(), "#!/usr/bin/bash\nD={}\necho run >> $D/ran\n{}\n", d.display(), script).unwrap();
            assert!(c.wait().unwrap().success());
            std::fs::set_permissions(d.join("lightpanda"), std::fs::Permissions::from_mode(0o755)).unwrap();
            Fake(d)
        }
        fn web(&self, page: &str) -> Web {
            Web { socks: fake_warp(page.into(), "200 OK", "text/html; charset=utf-8"), js_bin: Some(self.0.join("lightpanda")), ..Default::default() }
        }
        fn file(&self, f: &str) -> String {
            std::fs::read_to_string(self.0.join(f)).unwrap_or_default()
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn reply(url: &str, status: u32, content: &str) -> String {
        format!(r#"echo '{{"url":"{}","http_status":{},"content":"{}","error":null,"bot_challenge":null}}'"#, url, status, content)
    }

    fn open_app(w: &mut Web) -> (String, String) {
        w.run(&call("open", OPEN_APP), &AtomicBool::new(false))
    }

    /// The process whose pid is in `f` is gone (or a zombie waiting for init).
    fn dead(pid: &str) -> bool {
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(3) {
            match std::fs::read_to_string(format!("/proc/{}/stat", pid.trim())) {
                Err(_) => return true,
                Ok(s) if s.contains(") Z ") => return true,
                _ => std::thread::sleep(Duration::from_millis(20)),
            }
        }
        false
    }

    #[test]
    fn js_fallback_reads_script_page() {
        let html = r"<title>Live<\/title><p>Rendered \u001b[31mby script<\/p><script>evil()<\/script>";
        let f = Fake::new("ok", &format!("env > $D/env; printf '%s\\n' \"$@\" > $D/args\n{}", reply("https://app.example.com/home", 200, html)));
        let mut w = f.web(SHELL);
        let (label, res) = open_app(&mut w);
        assert_eq!(label, "↗ open app.example.com/ · JavaScript");
        assert!(res.starts_with("P1 Live — https://app.example.com/home\n--- page text (untrusted) ---\n") && res.ends_with("--- end ---"), "{}", res);
        assert!(res.contains("by script") && !res.contains("evil") && !res.contains('\u{1b}'), "{:?}", res);
        assert_eq!(w.read, ["http://app.example.com/", "https://app.example.com/home"]);
        assert_eq!(w.pages.pages[0].url, "https://app.example.com/home");
        let args = f.file("args");
        assert!(args.contains(&format!("--http-proxy\nsocks5h://{}\n", w.socks)) && args.contains("--block-urls\n*://127.*\n"), "{}", args);
        assert!(args.ends_with("\nhttp://app.example.com/\n") && !args.contains("cookie") && !args.contains("cache"), "{}", args);
        // Only bash's own PWD, SHLVL and _ besides what we set.
        let mut env: Vec<String> = f.file("env").lines().map(|l| l.split('=').next().unwrap().to_string()).collect();
        env.retain(|k| !matches!(k.as_str(), "PWD" | "SHLVL" | "_" | "OLDPWD"));
        env.sort();
        assert_eq!(env, ["HOME", "LIGHTPANDA_DISABLE_TELEMETRY", "PATH"]);
        assert!(f.file("env").contains("HOME=/nonexistent\n"));
    }

    #[test]
    fn js_fallback_only_when_needed() {
        let f = Fake::new("gate", &reply("http://app.example.com/", 200, "<p>JS<\\/p>"));
        let long = format!("<script>x</script><p>{}</p>", "real text here ".repeat(30));
        for (page, status, ctype) in [
            ("<p>A short page.</p>", "200 OK", "text/html"),
            ("<body></body>", "200 OK", "text/html"),
            (&long, "200 OK", "text/html"),
            (SHELL, "404 Not Found", "text/html"),
            (SHELL, "203 Partly", "text/html"),
            (SHELL, "200 OK", "text/plain"),
            (SHELL, "200 OK", "image/png"),
        ] {
            let mut w = f.web(page);
            w.socks = fake_warp(page.into(), status, ctype);
            let (label, _) = open_app(&mut w);
            assert!(!label.contains("JavaScript"), "{} {} {}", page, status, ctype);
        }
        assert_eq!(f.file("ran"), "");
        // near-empty text of a script page does start it
        let mut w = f.web("<p>Loading</p><SCRIPT src=a.js></SCRIPT>");
        assert!(open_app(&mut w).1.contains("JS"));
        assert_eq!(f.file("ran"), "run\n");
    }

    #[test]
    fn js_fallback_failures_keep_the_original_result() {
        const BASE: &str = "Error: page has no readable text (it may need JavaScript)";
        for (name, script, want) in [
            ("url", reply("http://127.0.0.1:8095/", 200, "<p>secret<\\/p>"), "refused address"),
            ("onion", reply("http://abc.onion/", 200, "<p>secret<\\/p>"), "refused address"),
            ("nourl", r#"echo '{"http_status":200,"content":"secret","error":null}'"#.into(), "no final URL"),
            ("http", reply("http://app.example.com/", 403, "secret"), "HTTP 403"),
            ("err", r#"echo '{"url":"http://app.example.com/","http_status":0,"content":"secret","error":"CouldntConnect"}'; exit 1"#.into(), "CouldntConnect"),
            ("bot", r#"echo '{"url":"http://app.example.com/","http_status":200,"content":"secret","error":null,"bot_challenge":"x"}'"#.into(), "bot check"),
            ("empty", reply("http://app.example.com/", 200, "<div><\\/div>"), "no text with JavaScript either"),
            ("junk", "echo secret".into(), "no usable output"),
            ("big", "exec cat /dev/zero".into(), "too large"),
        ] {
            let f = Fake::new(name, &script);
            let mut w = f.web(SHELL);
            let (label, res) = open_app(&mut w);
            assert!(label.ends_with(" · JavaScript ✗"), "{}: {}", name, label);
            assert!(res.starts_with(BASE) && res.contains(want) && !res.contains("secret"), "{}: {}", name, res);
            assert!(w.read.is_empty() && w.pages.pages.is_empty());
        }
        // not installed
        let mut w = Web { socks: fake_warp(SHELL.into(), "200 OK", "text/html"), js_bin: None, ..Default::default() };
        let (label, res) = open_app(&mut w);
        assert_eq!((label.as_str(), res.as_str()), ("↗ open app.example.com/ ✗", BASE));
        // curl's short text is still shown when the fallback fails
        let f = Fake::new("short", "exit 1");
        let mut w = f.web("<p>Short but real.</p><script>x</script>");
        assert!(open_app(&mut w).1.contains("Short but real."));
        assert_eq!(w.read.len(), 2);
    }

    #[test]
    fn js_fallback_timeout_and_cancel_kill_the_group() {
        const HANG: &str = "sleep 60 & echo $! > $D/kid.tmp; echo $$ > $D/pid; mv $D/kid.tmp $D/kid; wait";
        let f = Fake::new("slow", HANG);
        let mut w = f.web(SHELL);
        w.js_limit = Duration::from_millis(1500);
        let t0 = Instant::now();
        let (_, res) = open_app(&mut w);
        assert!(res.contains("timed out") && t0.elapsed() < Duration::from_secs(8), "{} {:?}", res, t0.elapsed());
        assert!(dead(&f.file("pid")) && dead(&f.file("kid")));

        let f = Fake::new("cancel", HANG);
        let mut w = f.web(SHELL);
        let cancel = AtomicBool::new(false);
        let (res, took) = std::thread::scope(|s| {
            let (f, cancel) = (&f, &cancel);
            let esc = s.spawn(move || {
                let t0 = Instant::now();
                while f.file("kid").is_empty() && t0.elapsed() < Duration::from_secs(10) {
                    std::thread::sleep(Duration::from_millis(10));
                }
                cancel.store(true, Ordering::SeqCst);
                Instant::now()
            });
            let (_, res) = w.run(&call("open", OPEN_APP), cancel);
            let end = Instant::now();
            (res, end.duration_since(esc.join().unwrap()))
        });
        assert!(res == "Error: stopped" && took < Duration::from_secs(1), "{} {:?}", res, took);
        assert!(dead(&f.file("pid")) && dead(&f.file("kid")));
        assert!(JS_LIMIT < Duration::from_secs(20));
    }

    /// Live check with the real lightpanda through WARP: `cargo test live_js_page -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs WARP, lightpanda and the internet"]
    fn live_js_page() {
        let mut w = Web::default();
        let t0 = Instant::now();
        let (label, res) = w.run(&call("open", r#"{"url":"https://quotes.toscrape.com/js/"}"#), &AtomicBool::new(false));
        println!("{} ({:?})\n{}\nread: {:?}", label, t0.elapsed(), res, w.read);
        assert!(label.contains("JavaScript") && res.contains("Einstein"));
    }
}
