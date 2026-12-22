//! The `open` tool: fetch a page with curl through the WARP proxy, checking every redirect, and turn it into text.

use super::address::url_allowed;
use super::html::html_to_text;
use super::javascript::js_fetch;
use super::links::extract_links;
use super::{short_url, Web};
use crate::sanitize;
use std::io::Read;
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub(super) const PAGE_CAP: usize = 3 * 1024 * 1024;
/// A script page with less readable text than this is tried again with JavaScript.
const NEAR_EMPTY: usize = 200;
const UA: &str = "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0";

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

impl Web {
    /// Open a page. `js` is set when lightpanda was run for it.
    pub(super) fn open(&mut self, url: &str, cancel: &AtomicBool, js: &mut bool) -> Result<String, String> {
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
            let mut links = if is_html { extract_links(&raw, &cur) } else { Vec::new() };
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
                match got.map(|(html, last)| (html_to_text(&html), html, last)) {
                    Ok(((t, x), html, last)) if !x.trim().is_empty() => {
                        links = extract_links(&html, &last);
                        (title, text, cur) = (t, x, last);
                    }
                    Ok(_) => why = "; no text with JavaScript either".into(),
                    Err(e) => why = format!("; JavaScript try failed: {}", e),
                }
            }
            if text.trim().is_empty() {
                return Err(format!("page has no readable text (it may need JavaScript){}", why));
            }
            self.read.extend([url.to_string(), cur.clone()]);
            let lim = self.limits();
            let hint = match links.len() {
                0 => String::new(),
                n => format!("\n[{} link{} found on this page; use links to list or filter them]", n, if n == 1 { "" } else { "s" }),
            };
            let id = self.pages.add(&cur, &title, &text, links, lim.pages);
            let shown: String = text.chars().take(lim.show).collect();
            let more = if text.chars().count() > lim.show { "\n[page continues; use find to search the rest]" } else { "" };
            return Ok(format!("{} {} — {}\n--- page text (untrusted) ---\n{}{}\n--- end ---{}", id, title, cur, shown, more, hint));
        }
        Err("too many redirects".into())
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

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
    fn open_counts_links_of_the_last_address() {
        let page = "<title>N</title><p>News of today</p><a href=item?id=1>One</a> <a href='//127.0.0.1/'>no</a> <a href='https://b.org/2'>Two</a>";
        let socks = fake_site(move |req| match req.starts_with("GET /start ") {
            true => ("302 Found\r\nLocation: /news/list".into(), String::new()),
            false => ("200 OK\r\nContent-Type: text/html".into(), page.to_string()),
        });
        let mut w = Web { socks, js_bin: None, ..Default::default() };
        let no = AtomicBool::new(false);
        let (_, res) = w.run(&call("open", r#"{"url":"http://app.example.com/start"}"#), &no);
        assert!(res.ends_with("\n--- end ---\n[2 links found on this page; use links to list or filter them]"), "{}", res);
        let read = w.read.clone();
        assert_eq!(read, ["http://app.example.com/start", "http://app.example.com/news/list"]);
        let (label, res) = w.run(&call("links", r#"{"page":"P1","find":"one"}"#), &no);
        assert_eq!(label, "⌕ links P1 \"one\"");
        assert!(res.contains("\n1. [One](http://app.example.com/news/item?id=1)\n--- end ---"), "{}", res);
        assert_eq!(w.run(&call("links", "{}"), &no).0, "⌕ links");
        // Listed is not read, so an answer may not cite it yet.
        assert_eq!(w.read, read);
        assert_eq!(crate::cite::unread("https://b.org/2", &w.read, ""), ["https://b.org/2"]);
        for u in ["http://app.example.com/start", "http://app.example.com/news/list", "http://app.example.com/news/item?id=1", "https://b.org/2"] {
            assert!(w.knows_url(u), "{}", u);
        }
        for u in ["", "https://b.org/", "https://b.org/2?k=secret", "https://b.org/2#x", "http://127.0.0.1/", "http://app.example.com/"] {
            assert!(!w.knows_url(u), "{}", u);
        }
    }

    #[test]
    fn plain_text_pages_have_no_link_hint() {
        let socks = fake_warp("see <a href=/x>x</a>".into(), "200 OK", "text/plain");
        let mut w = Web { socks, js_bin: None, ..Default::default() };
        let (_, res) = w.run(&call("open", OPEN_APP), &AtomicBool::new(false));
        assert!(res.ends_with("--- end ---"), "{}", res);
    }
}
