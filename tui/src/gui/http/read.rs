//! Reads one request. Strict: whatever a browser does not send is an error.

use std::io::{ErrorKind, Read};
use std::net::TcpStream;
use std::time::{Duration, Instant};

const HEAD_MAX: usize = 16 << 10;
const CHUNK: usize = 8 << 10;
/// Two of these could mean different things to different readers.
const ONCE: [&str; 6] = ["host", "origin", "content-length", "content-type", "sec-fetch-site", "x-kestrel-key"];

pub enum Fail {
    /// The other side went away or never said anything: no answer.
    Gone,
    No(u16, &'static str),
}

const BAD: Fail = Fail::No(400, "bad request");

pub struct Head {
    pub method: String,
    /// Decoded, without `.`, `..` and empty segments.
    pub path: String,
    pub query: Vec<(String, String)>,
    /// Names in lower case.
    headers: Vec<(String, String)>,
    length: Option<usize>,
}

impl Head {
    pub fn one(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }
}

pub struct Wire<'a> {
    pub stream: &'a TcpStream,
    until: Instant,
    /// Read and not yet used. Grows with what arrives, never by what Content-Length promises.
    buf: Vec<u8>,
    begun: bool,
    /// The method is HEAD: the answer must have no body.
    pub head_only: bool,
    /// Something that was sent is perhaps still unread.
    unread: bool,
}

impl<'a> Wire<'a> {
    pub fn new(stream: &'a TcpStream, time: Duration) -> Self {
        Wire { stream, until: Instant::now() + time, buf: Vec::new(), begun: false, head_only: false, unread: true }
    }

    /// The next bytes, 0 at the end. The time limit is for the whole request, not for each read.
    fn next(&mut self, chunk: &mut [u8]) -> Result<usize, Fail> {
        loop {
            let left = self.until.saturating_duration_since(Instant::now());
            if left < Duration::from_millis(1) {
                // Browsers open connections in advance and leave them empty.
                return Err(if self.begun { Fail::No(408, "the request took too long") } else { Fail::Gone });
            }
            if self.stream.set_read_timeout(Some(left)).is_err() {
                return Err(Fail::Gone);
            }
            let mut from = self.stream;
            match from.read(chunk) {
                Ok(n) => return Ok(n),
                Err(e) if matches!(e.kind(), ErrorKind::Interrupted | ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(_) => return Err(Fail::Gone),
            }
        }
    }

    fn more(&mut self) -> Result<(), Fail> {
        let mut chunk = [0u8; CHUNK];
        match self.next(&mut chunk)? {
            0 if !self.begun => Err(Fail::Gone),
            0 => Err(Fail::No(400, "the request is not complete")),
            n => {
                self.begun = true;
                self.buf.extend_from_slice(&chunk[..n]);
                Ok(())
            }
        }
    }

    pub fn head(&mut self) -> Result<Head, Fail> {
        let mut seen = 0;
        let end = loop {
            self.more()?;
            let from = seen.max(3) - 3;
            let found = self.buf[from..].windows(4).position(|w| w == b"\r\n\r\n").map(|at| from + at);
            let end = found.unwrap_or(self.buf.len());
            // Garbage, such as TLS, does not have to wait for the time limit.
            let garbage = |at: usize| match self.buf[at] {
                b'\n' => at == 0 || self.buf[at - 1] != b'\r',
                b => b < 32 && b != b'\t' && b != b'\r' || b == 127,
            };
            if (seen.min(end)..end).any(garbage) {
                return Err(BAD);
            }
            if end > HEAD_MAX - 4 {
                return Err(Fail::No(431, "the header is too long"));
            }
            if found.is_some() {
                break end;
            }
            seen = self.buf.len();
        };
        let body = self.buf.split_off(end + 4);
        let head = std::mem::replace(&mut self.buf, body);
        self.head_only = head.starts_with(b"HEAD ");
        let head = parse(std::str::from_utf8(&head[..end]).map_err(|_| BAD)?)?;
        if head.method != "POST" {
            if head.length.unwrap_or(0) > 0 {
                return Err(Fail::No(400, "only POST can have a body"));
            }
            self.unread = !self.buf.is_empty();
        }
        Ok(head)
    }

    pub fn body(&mut self, head: &Head, max: usize) -> Result<Vec<u8>, Fail> {
        let length = head.length.ok_or(Fail::No(411, "Content-Length is missing"))?;
        if length > max {
            return Err(Fail::No(413, "that is too large"));
        }
        while self.buf.len() < length {
            self.more()?;
        }
        self.unread = self.buf.len() > length;
        self.buf.truncate(length);
        Ok(std::mem::take(&mut self.buf))
    }

    /// After an early answer: closing with unread bytes would reset the connection, and the browser would lose the answer.
    pub fn drain(&mut self) {
        if !self.unread || self.stream.shutdown(std::net::Shutdown::Write).is_err() {
            return;
        }
        self.buf = Vec::new();
        self.until = Instant::now() + Duration::from_secs(2);
        let mut chunk = [0u8; CHUNK];
        let mut left = 64usize << 20;
        while let Ok(n) = self.next(&mut chunk) {
            left = left.saturating_sub(n);
            if n == 0 || left == 0 {
                return;
            }
        }
    }
}

fn is_token(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

fn parse(text: &str) -> Result<Head, Fail> {
    let mut lines = text.split("\r\n");
    let mut words = lines.next().unwrap_or("").split(' ');
    let (Some(method), Some(target), Some(version), None) = (words.next(), words.next(), words.next(), words.next()) else {
        return Err(BAD);
    };
    if method.is_empty() || !method.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(BAD);
    }
    if version != "HTTP/1.1" {
        return Err(if version.starts_with("HTTP/") { Fail::No(505, "only HTTP/1.1") } else { BAD });
    }
    let mut headers: Vec<(String, String)> = Vec::new();
    for line in lines {
        let (name, value) = line.split_once(':').ok_or(BAD)?;
        // A folded line starts with a space and fails here too. A lone CR is no line end.
        if !is_token(name) || value.contains('\r') {
            return Err(BAD);
        }
        let name = name.to_ascii_lowercase();
        if ONCE.contains(&name.as_str()) && headers.iter().any(|(n, _)| *n == name) {
            return Err(Fail::No(400, "a header is there twice"));
        }
        if name == "transfer-encoding" {
            return Err(Fail::No(400, "Transfer-Encoding is not supported"));
        }
        headers.push((name, value.trim_matches([' ', '\t']).to_string()));
    }
    let length = match headers.iter().find(|(n, _)| n == "content-length") {
        None => None,
        // `parse` alone would also take a plus sign. Too many digits are simply too large.
        Some((_, v)) if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) => Some(v.parse().unwrap_or(usize::MAX)),
        Some(_) => return Err(BAD),
    };
    let (path, query) = split_target(target)?;
    Ok(Head { method: method.to_string(), path, query, headers, length })
}

type Query = Vec<(String, String)>;

fn split_target(target: &str) -> Result<(String, Query), Fail> {
    if !target.starts_with('/') || !target.bytes().all(|b| b.is_ascii_graphic() && b != b'#') {
        return Err(BAD);
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let path = decode(path, false)?;
    // After decoding, so that %2e%2e and %2F count too. An empty segment could turn into an absolute path.
    let mut segments = path[1..].split('/').peekable();
    while let Some(s) = segments.next() {
        if s == "." || s == ".." || (s.is_empty() && segments.peek().is_some()) {
            return Err(Fail::No(400, "bad path"));
        }
    }
    let query = query.split('&').filter(|p| !p.is_empty()).map(|pair| {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        Ok((decode(k, true)?, decode(v, true)?))
    });
    Ok((path, query.collect::<Result<_, Fail>>()?))
}

/// A `%` without two hex digits stays, as browsers send it for a file named `100%.png`.
fn decode(s: &str, plus: bool) -> Result<String, Fail> {
    let hex = |b: Option<&u8>| b.and_then(|b| (*b as char).to_digit(16)).map(|d| d as u8);
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while let Some(&c) = b.get(i) {
        i += 1;
        match (c, hex(b.get(i)), hex(b.get(i + 1))) {
            (b'%', Some(high), Some(low)) => {
                out.push(high << 4 | low);
                i += 2;
            }
            (b'+', ..) if plus => out.push(b' '),
            _ => out.push(c),
        }
    }
    match String::from_utf8(out) {
        Ok(s) if !s.chars().any(char::is_control) => Ok(s),
        _ => Err(Fail::No(400, "bad character in the address")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(target: &str) -> Option<String> {
        split_target(target).ok().map(|(p, _)| p)
    }

    #[test]
    fn decodes_paths_once() {
        assert_eq!(path("/a%20b/%C3%A9.png").as_deref(), Some("/a b/é.png"));
        assert_eq!(path("/id/1/").as_deref(), Some("/id/1/"));
        assert_eq!(path("/100%.png").as_deref(), Some("/100%.png"));
        assert_eq!(path("/a%252e%252e").as_deref(), Some("/a%2e%2e"));
        assert_eq!(path("/a+b..c/...").as_deref(), Some("/a+b..c/..."));
    }

    #[test]
    fn refuses_bad_paths() {
        for bad in [
            "", "x", "http://127.0.0.1/", "*", "/a#b", "/..", "/a/../b", "/a/%2e%2E", "/a/.%2e/b", "/a%2f..%2fb", "/./a", "//etc", "/id/1//etc",
            "/id/1/%2Fetc", "/a%00", "/a%0d%0a", "/a%7f", "/%ff", "/%c0%ae", "/a\u{e9}", "/%c2%85",
        ] {
            assert_eq!(path(bad), None, "{bad}");
        }
    }

    #[test]
    fn reads_queries() {
        let Ok((_, q)) = split_target("/a?q=a+b%26c&&x&y=1=2&q=z") else { panic!() };
        let q: Vec<_> = q.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        assert_eq!(q, [("q", "a b&c"), ("x", ""), ("y", "1=2"), ("q", "z")]);
        assert!(split_target("/a?q=%00").is_err());
        assert!(split_target("/a?q=%ff").is_err());
    }
}
