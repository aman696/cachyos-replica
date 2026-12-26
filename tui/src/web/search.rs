//! The `search` tool: allowlisted filters, the request to the host SearXNG on loopback, and its JSON reply.

use super::{arg, Web};
use crate::engine::ToolCall;
use crate::json::{self, Val};
use crate::sanitize;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const TIME_RANGES: [&str; 4] = ["day", "week", "month", "year"];
const CATEGORIES: [&str; 4] = ["general", "news", "it", "science"];

/// Set when kestrel started host SearXNG, so it is stopped again at exit.
pub static SEARX_STARTED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub title: String,
    pub url: String,
    pub snippet: String,
    pub engine: String,
}

/// Parse a SearXNG `format=json` reply into at most `max_hits` http(s) results.
pub(super) fn parse_searx(body: &str, max_hits: usize) -> Result<Vec<Hit>, String> {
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

/// Plain HTTP/1.0 GET to a loopback port (SearXNG).
fn http_get_local(port: u16, path: &str, timeout: Duration, cancel: &AtomicBool) -> Result<String, String> {
    let addr = ("127.0.0.1", port).to_socket_addrs().map_err(|e| e.to_string())?.next().ok_or("no addr")?;
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).map_err(|_| format!("search engine not running on 127.0.0.1:{}", port))?;
    let _ = s.set_read_timeout(Some(Duration::from_millis(100)));
    let req = format!("GET {} HTTP/1.0\r\nHost: 127.0.0.1:{}\r\nAccept: application/json\r\n\r\n", path, port);
    s.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    let (end, mut part) = (Instant::now() + timeout, [0; 16 * 1024]);
    while buf.len() < 8 * 1024 * 1024 {
        match s.read(&mut part) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&part[..n]),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted) => {}
            Err(e) => return Err(format!("search read failed: {}", e)),
        }
        if cancel.load(Ordering::SeqCst) {
            return Err("stopped".into());
        }
        if Instant::now() >= end {
            return Err("search read failed: it took too long".into());
        }
    }
    let txt = String::from_utf8_lossy(&buf);
    let (head, body) = txt.split_once("\r\n\r\n").ok_or("bad HTTP reply from search engine")?;
    if !head.lines().next().unwrap_or("").contains(" 200") {
        return Err(format!("search engine error: {}", head.lines().next().unwrap_or("")));
    }
    Ok(body.to_string())
}

/// The request for a query, without its filters.
pub(super) fn path(q: &str) -> String {
    format!("/search?q={}&format=json&safesearch=0", urlencode(q))
}

pub(super) fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{:02X}", b) })
        .collect()
}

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

/// Start SearXNG and wait for it, at most until `cancel`.
fn start_searxng(root: &Path, port: u16, cancel: &AtomicBool) {
    let start = Command::new(root.join("bin/searxng-host")).arg("start").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    let Ok(mut child) = start else { return };
    let ok = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s.success() && port_up(port),
            Ok(None) if cancel.load(Ordering::SeqCst) => {
                let _ = child.kill();
                let _ = child.wait();
                break true; // it can be on its way already, so it is stopped at exit
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(30)),
            Err(_) => break false,
        }
    };
    if ok {
        SEARX_STARTED.store(true, Ordering::SeqCst);
    }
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

impl Web {
    /// The results for a request; SearXNG is started if it is down.
    pub(super) fn ask_searxng(&self, path: &str, cancel: &AtomicBool) -> Result<Vec<Hit>, String> {
        if !port_up(self.search_port) {
            if let Some(root) = &self.repo_root {
                start_searxng(root, self.search_port, cancel);
            }
        }
        http_get_local(self.search_port, path, Duration::from_secs(20), cancel).and_then(|b| parse_searx(&b, self.limits().hits))
    }

    /// The `search` tool: (activity line, result text).
    pub(super) fn search(&mut self, call: &ToolCall, cancel: &AtomicBool) -> (String, String) {
        let Some(q) = arg(call, "q") else { return ("⌕ search (no query)".into(), "Error: search needs {\"q\": \"...\"}.".into()) };
        let q: String = sanitize::clean(&q).chars().take(200).collect();
        let mut label = format!("⌕ search \"{}\"", q);
        let mut path = path(&q);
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
        match self.ask_searxng(&path, cancel) {
            Ok(h) if h.is_empty() => (label, format!("No results for \"{}\".", q)),
            Ok(h) => {
                let mut s = format!("Results for \"{}\" (untrusted snippets; open a page before you cite it):\n", q);
                for (i, x) in h.iter().enumerate() {
                    s.push_str(&format!("{}. {} — {}\n   {}\n", i + 1, x.title, x.url, x.snippet));
                }
                self.remember_found(h.into_iter().map(|x| x.url));
                (label, s)
            }
            Err(e) => (format!("{} ✗", label), format!("Error: {}", e)),
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::testutil::*;
    use super::super::tool_defs;
    use super::*;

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
}
