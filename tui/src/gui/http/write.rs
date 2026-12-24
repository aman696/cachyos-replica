//! Writes answers, with the headers that every answer of a server has.

use super::Response;
use crate::json;
use std::io::{Error, ErrorKind, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

/// Headers that only this file writes.
const OWN: [&str; 4] = ["connection", "content-length", "content-type", "transfer-encoding"];
const CSP: &str = "content-security-policy";

/// What differs between the two servers.
pub struct Side {
    app: bool,
    pub host: String,
    pub origin: String,
    fixed: Vec<(&'static str, String)>,
}

impl Side {
    pub fn app(port: u16, preview: u16) -> Self {
        let preview = format!("http://127.0.0.1:{preview}");
        let csp = format!(
            "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self' blob: data: {preview}; \
             media-src {preview}; frame-src http://127.0.0.1:* http://localhost:*; frame-ancestors 'none'; base-uri 'none'; form-action 'none'"
        );
        Self::new(true, port, vec![("Content-Security-Policy", csp), ("Cross-Origin-Resource-Policy", "same-origin".into())])
    }

    /// The Content-Security-Policy comes from the handler: it depends on the file.
    pub fn preview(port: u16) -> Self {
        Self::new(false, port, vec![("Access-Control-Allow-Origin", "null".into())])
    }

    fn new(app: bool, port: u16, mut fixed: Vec<(&'static str, String)>) -> Self {
        // Browsers look up the host of every link on a page in advance: without a click, a name such as SECRET.evil.example
        // would tell a stranger's name server something.
        for (name, value) in [("X-Content-Type-Options", "nosniff"), ("Referrer-Policy", "no-referrer"), ("Cache-Control", "no-store"), ("X-DNS-Prefetch-Control", "off")] {
            fixed.push((name, value.to_string()));
        }
        let host = format!("127.0.0.1:{port}");
        Side { app, origin: format!("http://{host}"), host, fixed }
    }

    /// An error in the form that the page expects.
    pub fn refusal(&self, status: u16, text: &str) -> Response {
        let (kind, body) = if self.app {
            ("application/json", format!("{{\"error\":{}}}", json::escape_str(text)))
        } else {
            ("text/plain; charset=utf-8", text.to_string())
        };
        let mut headers = Vec::new();
        if status == 405 {
            headers.push(("Allow".to_string(), if self.app { "GET, POST" } else { "GET, HEAD" }.to_string()));
        }
        Response { status, kind: kind.into(), headers, body: body.into(), ..Response::default() }
    }

    pub fn answer(&self, stream: &TcpStream, r: &Response, head_only: bool, time: Duration) {
        let head = self.head(r, Some(r.body.len()));
        if send(stream, head.as_bytes(), time).is_ok() && !head_only && r.status != 204 && r.status != 304 {
            let _ = send(stream, &r.body, time);
        }
    }

    /// Up to the empty line. `length` is `None` for an event stream.
    pub fn head(&self, r: &Response, length: Option<usize>) -> String {
        let status = if (200..600).contains(&r.status) { r.status } else { 500 };
        let mut out = format!("HTTP/1.1 {status} {}\r\nConnection: close\r\n", reason(status));
        if status != 204 && status != 304 {
            let kind = if clean(&r.kind) && !r.kind.is_empty() { &r.kind } else { "application/octet-stream" };
            out += &format!("Content-Type: {kind}\r\n");
            if let Some(n) = length {
                out += &format!("Content-Length: {n}\r\n");
            }
        }
        for (name, value) in &self.fixed {
            out += &format!("{name}: {value}\r\n");
        }
        let mut csp = self.app;
        for (name, value) in &r.headers {
            let is = |n: &str| n.eq_ignore_ascii_case(name);
            // A line break in a value would start a new header.
            let token = !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
            if !token || !clean(value) || OWN.iter().any(|n| is(n)) || self.fixed.iter().any(|(n, _)| is(n)) {
                continue;
            }
            csp |= is(CSP);
            out += &format!("{name}: {value}\r\n");
        }
        if !csp {
            out += "Content-Security-Policy: default-src 'none'; sandbox\r\n";
        }
        out + "\r\n"
    }
}

fn clean(value: &str) -> bool {
    !value.chars().any(char::is_control)
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        204 => "No Content",
        206 => "Partial Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        409 => "Conflict",
        411 => "Length Required",
        413 => "Content Too Large",
        415 => "Unsupported Media Type",
        416 => "Range Not Satisfiable",
        421 => "Misdirected Request",
        422 => "Unprocessable Content",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        505 => "HTTP Version Not Supported",
        _ => "Status",
    }
}

/// Everything, with a time limit for each 64 KB: a reader that takes single bytes must not hold a thread for ever.
pub fn send(mut stream: &TcpStream, bytes: &[u8], time: Duration) -> std::io::Result<()> {
    for mut chunk in bytes.chunks(64 << 10) {
        let until = Instant::now() + time;
        while !chunk.is_empty() {
            let left = until.saturating_duration_since(Instant::now());
            if left < Duration::from_millis(1) {
                return Err(Error::from(ErrorKind::TimedOut));
            }
            stream.set_write_timeout(Some(left))?;
            match stream.write(chunk) {
                Ok(0) => return Err(Error::from(ErrorKind::WriteZero)),
                Ok(n) => chunk = &chunk[n..],
                Err(e) if matches!(e.kind(), ErrorKind::Interrupted | ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(e) => return Err(e),
            }
        }
    }
    Ok(())
}

/// Too many connections. Runs on the thread that accepts, so it must not wait: a new socket has room for this.
pub fn busy(mut stream: &TcpStream) {
    if stream.set_nonblocking(true).is_ok() {
        let _ = stream.write(b"HTTP/1.1 503 Service Unavailable\r\nConnection: close\r\nContent-Length: 0\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'; frame-ancestors 'none'\r\n\r\n");
    }
}

/// Audio and video in parts, so that the player can jump. Anything but one simple range gets the whole file.
pub fn part(mut r: Response, range: Option<&str>) -> Response {
    if r.status != 200 || !(r.kind.starts_with("audio/") || r.kind.starts_with("video/")) {
        return r;
    }
    r.headers.push(("Accept-Ranges".into(), "bytes".into()));
    let len = r.body.len();
    let Some((from, to)) = range.and_then(|v| v.strip_prefix("bytes=")).and_then(|v| v.split_once('-')) else { return r };
    if !from.bytes().chain(to.bytes()).all(|b| b.is_ascii_digit()) {
        return r;
    }
    let number = |s: &str| s.parse::<usize>().unwrap_or(usize::MAX);
    let (start, end) = match (from.is_empty(), to.is_empty()) {
        (true, true) => return r,
        // The last bytes.
        (true, false) => (len.saturating_sub(number(to)), len),
        (false, true) => (number(from), len),
        (false, false) if number(to) < number(from) => return r,
        (false, false) => (number(from), number(to).saturating_add(1).min(len)),
    };
    if start >= end {
        r.headers.push(("Content-Range".into(), format!("bytes */{len}")));
        r.status = 416;
        r.body.clear();
        return r;
    }
    r.headers.push(("Content-Range".into(), format!("bytes {start}-{}/{len}", end - 1)));
    r.status = 206;
    r.body.truncate(end);
    r.body.drain(..start);
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cut(range: &str) -> (u16, String, String) {
        let r = Response { status: 200, kind: "video/mp4".into(), body: b"0123456789".to_vec(), ..Response::default() };
        let r = part(r, Some(range));
        let place = r.headers.iter().find(|(n, _)| n == "Content-Range").map_or(String::new(), |(_, v)| v.clone());
        (r.status, String::from_utf8(r.body).unwrap(), place)
    }

    #[test]
    fn cuts_ranges() {
        let ok = |body: &str, place: &str| (206, body.to_string(), place.to_string());
        assert_eq!(cut("bytes=0-3"), ok("0123", "bytes 0-3/10"));
        assert_eq!(cut("bytes=8-"), ok("89", "bytes 8-9/10"));
        assert_eq!(cut("bytes=-2"), ok("89", "bytes 8-9/10"));
        assert_eq!(cut("bytes=-99"), ok("0123456789", "bytes 0-9/10"));
        assert_eq!(cut("bytes=9-99999999999999999999999"), ok("9", "bytes 9-9/10"));
        for none in ["bytes=10-", "bytes=99-100", "bytes=-0"] {
            assert_eq!(cut(none), (416, String::new(), "bytes */10".into()), "{none}");
        }
        for whole in ["bytes=-", "bytes=5-2", "bytes=0-1,3-4", "bytes=+1-2", "lines=1-2", "bytes=", ""] {
            assert_eq!(cut(whole).0, 200, "{whole}");
        }
        let text = Response { status: 200, kind: "text/html".into(), body: b"abc".to_vec(), ..Response::default() };
        assert_eq!(part(text, Some("bytes=0-0")).status, 200);
    }

    #[test]
    fn no_header_injection() {
        let headers = [("X-A", "ok"), ("X-B", "a\r\nX-Evil: 1"), ("X-C\r\nX-Evil", "1"), ("X-Bad", "a\nb"), ("Cache-Control", "public"), ("content-length", "1"), ("", "x")];
        let r = Response {
            status: 200,
            kind: "text/html\r\nX-Evil: 1".into(),
            headers: headers.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect(),
            ..Response::default()
        };
        for side in [Side::app(1, 2), Side::preview(2)] {
            let head = side.head(&r, Some(0));
            assert!(!head.contains("Evil") && !head.contains("public") && !head.contains("X-Bad"), "{head}");
            assert!(head.contains("X-A: ok\r\n") && head.contains("Content-Type: application/octet-stream\r\n"), "{head}");
            assert_eq!(head.to_lowercase().matches("content-length").count(), 1);
        }
    }
}
