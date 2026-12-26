//! The `open` tool: fetch a page with curl through the WARP proxy, checking every redirect, and turn it into text.

use super::address::url_allowed;
use super::html::html_to_text;
use super::javascript::js_fetch;
use super::links::extract_links;
use super::raw::pictures;
use super::{short_url, Web};
use crate::{pdf, sanitize};
use std::io::Read;
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Largest page that is not a PDF. PDFs may have `pdf::WEB_CAP`.
pub(super) const PAGE_CAP: usize = 3 * 1024 * 1024;
/// A script page with less readable text than this is tried again with JavaScript.
const NEAR_EMPTY: usize = 200;
/// Characters shown by an `open` with offset.
const PART: usize = 24_000;
const UA: &str = "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0";

fn socks_up(socks: &str) -> bool {
    socks.parse().ok().map(|a| TcpStream::connect_timeout(&a, Duration::from_millis(800)).is_ok()).unwrap_or(false)
}

const META: &str = "\n\u{1}KESTREL\u{1}";

/// The proxy resolves the name, so this computer never connects to an address that a DNS answer names. That only holds
/// if curl always uses the proxy: not with settings from ~/.curlrc (-q), and not around it because of NO_PROXY.
fn curl_command(url: &str, socks: &str) -> Command {
    let mut c = Command::new("curl");
    c.args(["-q", "--noproxy", "", "-sS", "--globoff", "--proto", "=http,https", "--max-time", "20", "--max-filesize", &pdf::WEB_CAP.to_string(), "--compressed"])
        .args(["--socks5-hostname", socks, "-A", UA])
        .args(["-H", "Accept: text/html,application/xhtml+xml,text/plain;q=0.9,application/json;q=0.8,application/pdf;q=0.7", "-H", "Accept-Language: en-US,en;q=0.7"])
        .args(["-w", &format!("{}%{{content_type}}\t%{{redirect_url}}\t%{{http_code}}", META), "--", url]);
    c
}

/// Run curl once (no redirect following). Returns (body, content_type, redirect_url, http_code).
fn curl_once(url: &str, socks: &str, cancel: &AtomicBool) -> Result<(Vec<u8>, String, String, u32), String> {
    let mut child = curl_command(url, socks)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run curl: {}", e))?;
    let mut so = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut v = Vec::new();
        let _ = (&mut so).take((pdf::WEB_CAP + 4096) as u64).read_to_end(&mut v);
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

/// A later part of an open page.
fn part(p: &super::pages::Page, offset: usize) -> Result<String, String> {
    let total = p.text.chars().count();
    if offset >= total {
        return Err(format!("{} has only {} characters", p.id, total));
    }
    let end = total.min(offset + PART);
    let shown: String = p.text.chars().skip(offset).take(PART).collect();
    let next = if end < total {
        format!("[characters {} to {} of {}. If the whole document matters, read on with offset {}; when the chat gets full, your notes replace the older parts]", offset, end, total, end)
    } else if total >= pdf::TEXT_KEEP {
        format!("[this page was cut after {} characters; the rest is missing]", total)
    } else {
        "[end of the page]".into()
    };
    Ok(format!("{} {}\n--- page text (untrusted) ---\n{}\n--- end ---\n{}", p.id, p.url, shown, next))
}

/// A page that is open already.
fn again(p: &super::pages::Page, offset: Option<usize>) -> Result<String, String> {
    match offset {
        Some(o) => part(p, o),
        None => Ok(format!("Already open as {}. Use find to search it, or open it with offset to read on.", p.id)),
    }
}

impl Web {
    /// Open a page. `offset`: show a later part of it. `js` is set when lightpanda was run for it.
    pub(super) fn open(&mut self, url: &str, offset: Option<usize>, cancel: &AtomicBool, js: &mut bool) -> Result<String, String> {
        url_allowed(url)?;
        if let Some(p) = self.pages.at(url) {
            return again(p, offset);
        }
        if !socks_up(&self.socks) {
            return Err(format!("WARP is not running (no proxy on {}); kestrel does not fetch pages without it", self.socks));
        }
        let mut cur = url.to_string();
        let mut aliases: Vec<String> = Vec::new(); // the addresses before `cur`
        for _ in 0..6 {
            url_allowed(&cur)?;
            // a redirect to a page that is open already
            if let Some(p) = self.pages.pages.iter_mut().find(|p| p.url == cur || p.aliases.contains(&cur)) {
                p.aliases.append(&mut aliases);
                self.read.push(url.to_string());
                return again(p, offset);
            }
            let (body, ctype, redir, code) = curl_once(&cur, &self.socks, cancel)?;
            if (300..400).contains(&code) && !redir.is_empty() {
                aliases.push(std::mem::replace(&mut cur, redir));
                continue;
            }
            if code >= 400 {
                return Err(format!("HTTP {} from {}", code, short_url(&cur)));
            }
            // Servers often send PDFs with a wrong type, so the first bytes count too.
            let is_pdf = ctype == "application/pdf" || body.starts_with(pdf::MAGIC);
            let is_html = !is_pdf && (ctype.contains("html") || ctype.is_empty());
            let texty = is_pdf || is_html || ctype.starts_with("text/") || ctype.contains("json") || ctype.contains("xml");
            if !texty {
                return Err(format!("not a text page ({})", sanitize::clean(&ctype)));
            }
            if !is_pdf && body.len() > PAGE_CAP {
                return Err(format!("page too large (over {} MiB)", PAGE_CAP >> 20));
            }
            let raw = String::from_utf8_lossy(&body);
            let (mut title, mut text) = if is_pdf {
                (String::new(), crate::vision::web_pdf(self.ocr.as_ref(), &body, pdf::extract_bytes(&body, cancel, self.pdf_bin.as_deref()), cancel)?)
            } else if is_html {
                html_to_text(&raw)
            } else {
                (String::new(), sanitize::clean(&raw))
            };
            let mut links = if is_html { extract_links(&raw, &cur) } else { Vec::new() };
            let mut images = if is_html && self.pictures { pictures(&raw) } else { Vec::new() };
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
                        images = if self.pictures { pictures(&html) } else { Vec::new() };
                        (title, text) = (t, x);
                        aliases.push(std::mem::replace(&mut cur, last));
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
                0 if is_pdf && text.chars().count() >= pdf::TEXT_KEEP => format!("\n[PDF cut: only its first {} characters were read]", pdf::TEXT_KEEP),
                0 => String::new(),
                n => format!("\n[{} link{} found on this page; use links to list or filter them]", n, if n == 1 { "" } else { "s" }),
            };
            let id = self.pages.add(&cur, &title, &text, links, lim.pages);
            if let Some(p) = self.pages.pages.last_mut() {
                aliases.retain(|a| *a != cur);
                p.aliases = aliases;
                p.pictures = images;
            }
            if let (Some(o), Some(p)) = (offset, self.pages.pages.last()) {
                return part(p, o);
            }
            let shown: String = text.chars().take(lim.show).collect();
            let total = text.chars().count();
            let more = if total > lim.show { format!("\n[page continues; use find to search the rest, or open {} with offset {} to read on ({} characters in all)]", cur, lim.show, total) } else { String::new() };
            return Ok(format!("{} {} — {}\n--- page text (untrusted) ---\n{}{}\n--- end ---{}", id, title, cur, shown, more, hint));
        }
        Err("too many redirects".into())
    }
}

#[cfg(all(test, unix))]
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
    fn a_page_is_known_by_every_address_that_led_to_it() {
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let n = hits.clone();
        let socks = fake_site(move |req| {
            n.fetch_add(1, Ordering::SeqCst);
            match req.split(' ').nth(1).unwrap() {
                "/a" | "/c" => ("302 Found\r\nLocation: /b".into(), String::new()),
                "/b" => ("302 Found\r\nLocation: /end".into(), String::new()),
                _ => ("200 OK\r\nContent-Type: text/plain".into(), "word ".repeat(3000)),
            }
        });
        let mut w = Web { socks, js_bin: None, ..Default::default() };
        let no = AtomicBool::new(false);
        let mut open = |path: &str, offset: usize| w.run(&call("open", &format!(r#"{{"url":"http://app.example.com{}","offset":{}}}"#, path, offset)), &no).1;
        assert!(open("/a", 0).starts_with("P1 ") && hits.load(Ordering::SeqCst) == 3);
        for path in ["/a", "/b", "/end"] {
            assert!(open(path, 6000).starts_with("P1 http://app.example.com/end\n") && open(path, 0).starts_with("Already open as P1."), "{}", path);
        }
        assert_eq!(hits.load(Ordering::SeqCst), 3, "not fetched again");
        // another way to the same page: only the redirect is asked for
        assert!(open("/c", 6000).starts_with("P1 ") && hits.load(Ordering::SeqCst) == 4);
        assert!(open("/c", 0).starts_with("Already open") && hits.load(Ordering::SeqCst) == 4);
        assert!(w.pages.pages.len() == 1 && w.read.contains(&"http://app.example.com/c".to_string()));
    }

    #[test]
    fn curl_never_goes_around_the_proxy() {
        let socks = fake_warp("through the proxy".into(), "200 OK", "text/plain");
        for var in ["NO_PROXY", "no_proxy"] {
            let out = curl_command("http://app.example.com/", &socks).env(var, "*").output().unwrap();
            assert!(String::from_utf8_lossy(&out.stdout).starts_with("through the proxy"), "{:?}", out);
        }
    }

    #[test]
    fn plain_text_pages_have_no_link_hint() {
        let socks = fake_warp("see <a href=/x>x</a>".into(), "200 OK", "text/plain");
        let mut w = Web { socks, js_bin: None, ..Default::default() };
        let (_, res) = w.run(&call("open", OPEN_APP), &AtomicBool::new(false));
        assert!(res.ends_with("--- end ---"), "{}", res);
    }

    /// A PDF for the fake site. FakePdf does not read it.
    const PDF: &str = "%PDF-1.4 fake";
    const TEXT: &str = "Absolute maximum ratings: supply voltage 5.5 V, output current 40 mA";

    /// `Web` that opens OPEN_APP from `socks` with the fake pdftotext `script`. JavaScript would fail loudly.
    fn pdf_web(name: &str, script: &str, socks: String) -> (pdf::testutil::FakePdf, Web) {
        let fake = pdf::testutil::FakePdf::new(name, script);
        let w = Web { socks, js_bin: Some("/nonexistent/lightpanda".into()), pdf_bin: Some(fake.bin()), ..Default::default() };
        (fake, w)
    }

    fn open_app(w: &mut Web) -> (String, String) {
        w.run(&call("open", OPEN_APP), &AtomicBool::new(false))
    }

    #[test]
    fn opens_pdfs_by_type_or_first_bytes() {
        // The last body has a script: it must not start the JavaScript fallback.
        let cases = [("application/pdf", PDF), ("application/pdf; charset=binary", "no magic"), ("application/octet-stream", PDF), ("text/html", PDF), ("", PDF), ("text/html", "%PDF-1.4 <script>")];
        for (i, (ctype, body)) in cases.into_iter().enumerate() {
            let (_fake, mut w) = pdf_web(&format!("web-type-{}", i), &format!("echo '{}'", TEXT), fake_warp(body.into(), "200 OK", ctype));
            let (label, res) = open_app(&mut w);
            assert_eq!(label, "↗ open app.example.com/", "{}: {}", ctype, res);
            assert!(res.starts_with("P1 ") && res.contains(&format!("\n--- page text (untrusted) ---\n{}", TEXT)) && res.ends_with("\n--- end ---"), "{}: {}", ctype, res);
            assert!(w.pages.pages[0].links.is_empty() && w.pages.pages[0].title.is_empty());
        }
    }

    #[test]
    fn pdf_behind_a_redirect() {
        let socks = fake_site(|req| match req.starts_with("GET /doc.pdf ") {
            true => ("200 OK\r\nContent-Type: application/pdf".into(), PDF.into()),
            false => ("302 Found\r\nLocation: /doc.pdf".into(), String::new()),
        });
        let (_fake, mut w) = pdf_web("web-redirect", &format!("echo '{}'", TEXT), socks);
        let (_, res) = open_app(&mut w);
        assert!(res.contains(TEXT), "{}", res);
        assert_eq!(w.pages.pages[0].url, "http://app.example.com/doc.pdf");
        assert_eq!(w.read, ["http://app.example.com/", "http://app.example.com/doc.pdf"]);
    }

    #[test]
    fn pdf_redirect_to_a_private_address_is_refused() {
        // The redirect itself looks like a PDF, and still only its address counts.
        let socks = fake_warp(PDF.into(), "302 Found\r\nLocation: http://127.0.0.1/doc.pdf", "application/pdf");
        let (_fake, mut w) = pdf_web("web-private", &format!("echo '{}'", TEXT), socks);
        let (_, res) = open_app(&mut w);
        assert!(res.contains("not a public address"), "{}", res);
        assert!(w.read.is_empty() && w.pages.pages.is_empty());
    }

    #[test]
    fn http_error_with_a_pdf_body_is_an_error() {
        let (_fake, mut w) = pdf_web("web-404", &format!("echo '{}'", TEXT), fake_warp(PDF.into(), "404 Not Found", "application/pdf"));
        let (_, res) = open_app(&mut w);
        assert!(res.contains("HTTP 404"), "{}", res);
        assert!(w.read.is_empty() && w.pages.pages.is_empty());
    }

    #[test]
    fn unreadable_pdfs_are_not_read() {
        let (_fake, mut w) = pdf_web("web-scan", "echo ' '", fake_warp(PDF.into(), "200 OK", "application/pdf"));
        for want in [pdf::NO_TEXT, pdf::NOT_INSTALLED] {
            let (label, res) = open_app(&mut w);
            assert!(label.ends_with('✗') && !label.contains("JavaScript"), "{}", label);
            assert_eq!(res, format!("Error: {}", want));
            assert!(w.read.is_empty() && w.pages.pages.is_empty());
            w.pdf_bin = Some("/nonexistent/pdftotext".into());
        }
    }

    #[test]
    fn find_searches_the_whole_pdf() {
        let script = "for i in {1..1500}; do echo \"row $i of the ordinary table\"; done; echo 'Quiescent current: 17 microampere'";
        let (_fake, mut w) = pdf_web("web-find", script, fake_warp(PDF.into(), "200 OK", "application/pdf"));
        let (_, res) = open_app(&mut w);
        assert!(res.contains("[page continues; use find to search the rest, or open http://app.example.com/ with offset 6000 to read on (") && !res.contains("Quiescent") && !res.contains("PDF cut"), "{}", res);
        let (_, res) = w.run(&call("find", r#"{"q":"quiescent current","page":"P1"}"#), &AtomicBool::new(false));
        assert!(res.contains("17 microampere"), "{}", res);
    }

    #[test]
    fn a_long_pdf_is_read_to_its_end() {
        let script = "for i in {1..3000}; do echo \"row $i of the ordinary table é\"; done";
        let (_fake, mut w) = pdf_web("web-parts", script, fake_warp(PDF.into(), "200 OK", "application/pdf"));
        let no = AtomicBool::new(false);
        let (_, first) = open_app(&mut w);
        let body = |r: &str| r.split("(untrusted) ---\n").nth(1).unwrap().split("\n[page continues").next().unwrap().split("\n--- end ---").next().unwrap().to_string();
        let (mut text, mut next) = (body(&first), Some(6000));
        while let Some(o) = next {
            let (label, res) = w.run(&call("open", &format!(r#"{{"url":"http://app.example.com/","offset":{}}}"#, o)), &no);
            assert_eq!(label, format!("↗ open app.example.com/ from {}", o));
            text.push_str(&body(&res));
            next = res.split("read on with offset ").nth(1).map(|r| r.split(';').next().unwrap().parse().unwrap());
            assert!(next.is_some() || res.ends_with("\n[end of the page]"), "{}", res);
        }
        assert!(text == w.pages.pages[0].text && w.pages.pages.len() == 1, "every character once, fetched once");
        // straight to a later part, and past the end
        w.pages = Default::default();
        assert!(w.run(&call("open", r#"{"url":"http://app.example.com/","offset":50000}"#), &no).1.starts_with("P1 "));
        assert!(w.run(&call("open", r#"{"url":"http://app.example.com/","offset":9999999}"#), &no).1.starts_with("Error: P1 has only "));
    }

    #[test]
    fn says_when_a_pdf_was_cut() {
        let (_fake, mut w) = pdf_web("web-cut", "printf 'word %.0s' {1..500000}", fake_warp(PDF.into(), "200 OK", "application/pdf"));
        let (_, res) = open_app(&mut w);
        assert!(res.ends_with("\n--- end ---\n[PDF cut: only its first 2000000 characters were read]"), "{}", &res[res.len() - 200..]);
    }

    #[test]
    fn only_pdfs_may_be_larger_than_other_pages() {
        let big = |start: &str, mib: usize| format!("{}{}", start, "word ".repeat(mib * 1024 * 1024 / 5 + 1));
        let cases = [("application/pdf", big(PDF, 4), TEXT), ("text/html", big("<p>", 4), "page too large (over 3 MiB)"), ("text/plain", big("", 4), "page too large (over 3 MiB)"), ("application/pdf", big(PDF, 12), "fetch failed")];
        for (i, (ctype, body, want)) in cases.into_iter().enumerate() {
            let (_fake, mut w) = pdf_web(&format!("web-size-{}", i), &format!("echo '{}'", TEXT), fake_warp(body, "200 OK", ctype));
            let (_, res) = open_app(&mut w);
            assert!(res.contains(want), "{} {}: {}", i, ctype, res);
            assert_eq!(w.read.is_empty(), i > 0, "{}", i);
        }
    }

    #[test]
    fn other_binary_types_are_still_refused() {
        for ctype in ["application/octet-stream", "image/png", "application/zip"] {
            let mut w = Web { socks: fake_warp("PK %PDF-1.4".into(), "200 OK", ctype), ..Default::default() };
            let (_, res) = open_app(&mut w);
            assert_eq!(res, format!("Error: not a text page ({})", ctype));
        }
    }

    #[test]
    fn asks_for_pdfs_too() {
        let socks = fake_site(|req| ("200 OK\r\nContent-Type: text/plain".into(), req.lines().filter(|l| l.starts_with("Accept:")).collect()));
        let (_, res) = open_app(&mut Web { socks, ..Default::default() });
        assert!(res.contains("application/json;q=0.8,application/pdf;q=0.7"), "{}", res);
    }
}
