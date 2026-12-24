//! Fakes for the web tests: a one-shot SearXNG and a WARP proxy, both on loopback.

use crate::engine::ToolCall;
use std::io::{Read, Write};
use std::net::TcpStream;

/// Nothing listens here. (A port that was bound and freed again can be taken by a test running in parallel.)
pub(super) const DEAD_PORT: u16 = 1;

pub(super) const OPEN_APP: &str = r#"{"url":"http://app.example.com/"}"#;

pub(super) fn call(name: &str, args: &str) -> ToolCall {
    ToolCall { id: "c1".into(), name: name.into(), arguments: args.into() }
}

/// One-shot local HTTP server: answers the first real request with `body`, returns its request line.
pub(super) fn searx_once(body: String) -> (u16, std::thread::JoinHandle<String>) {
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
    // a TLS hello never gets an answer: https fails at once
    while !req.contains("\r\n\r\n") && !req.starts_with('\x16') {
        match s.read(&mut b) {
            Ok(n) if n > 0 => req.push_str(&String::from_utf8_lossy(&b[..n])),
            _ => break,
        }
    }
    req
}

/// SOCKS5 proxy that answers every request itself with one fixed page. Returns its address.
pub(super) fn fake_warp(body: String, status: &'static str, ctype: &'static str) -> String {
    fake_site(move |_| (format!("{}\r\nContent-Type: {}", status, ctype), body.clone()))
}

/// The same, but `answer` gets the request and gives status, header lines and body.
pub(crate) fn fake_site(answer: impl Fn(&str) -> (String, String) + Send + 'static) -> String {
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
            let (head, body) = answer(&read_head(&mut s));
            let _ = write!(s, "HTTP/1.1 {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", head, body.len(), body);
        }
    });
    addr
}

/// A SearXNG for many searches: `results` gets the query and gives the list as JSON. Also returns the queries.
pub(crate) fn fake_searx(results: impl Fn(&str) -> String + Send + 'static) -> (u16, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let (port, asked) = (l.local_addr().unwrap().port(), std::sync::Arc::new(std::sync::Mutex::new(Vec::new())));
    let log = asked.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let mut s = s.unwrap();
            let req = read_head(&mut s);
            let Some(q) = req.strip_prefix("GET /search?q=").and_then(|r| r.split('&').next()) else { continue }; // liveness probe
            let mut bytes = Vec::new();
            let mut left = q.bytes();
            while let Some(b) = left.next() {
                let hex: String = if b == b'%' { left.by_ref().take(2).map(char::from).collect() } else { String::new() };
                bytes.push(u8::from_str_radix(&hex, 16).unwrap_or(b));
            }
            let q = String::from_utf8(bytes).unwrap();
            log.lock().unwrap().push(q.clone());
            let _ = write!(s, "HTTP/1.0 200 OK\r\n\r\n{{\"results\":{}}}", results(&q));
        }
    });
    (port, asked)
}
