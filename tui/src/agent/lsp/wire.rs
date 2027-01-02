//! The outside of a message to and from a language server: a header with its length, an empty line, then JSON.

use crate::json::{self, Val};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::mpsc::SyncSender;

/// The largest message that is read; a larger one is skipped as it comes.
const BODY_CAP: usize = 8 << 20;
const HEADER_LINE: u64 = 1024;
/// Lines of one header. Whoever writes more is no language server.
const HEADER_LINES: usize = 50;

pub(super) fn framed(msg: &Val) -> Vec<u8> {
    let body = msg.to_json();
    format!("Content-Length: {}\r\n\r\n{}", body.len(), body).into_bytes()
}

/// Pass on what the server says until it ends or stops making sense. Then the sender is gone, which the receiver notices.
pub(super) fn read_all(out: impl Read, tx: SyncSender<Val>) {
    let mut r = BufReader::with_capacity(64 * 1024, out);
    while let Some(len) = header(&mut r) {
        if len > BODY_CAP {
            if std::io::copy(&mut r.by_ref().take(len as u64), &mut std::io::sink()).is_err() {
                return;
            }
            continue;
        }
        let mut body = vec![0; len];
        if r.read_exact(&mut body).is_err() {
            return;
        }
        // what is not JSON says nothing to us
        let Ok(msg) = json::parse(&String::from_utf8_lossy(&body)) else { continue };
        if tx.send(msg).is_err() {
            return;
        }
    }
}

/// The length that the next header names. Other lines before it (a log) are passed over. None: the end, or nonsense.
fn header(r: &mut impl BufRead) -> Option<usize> {
    let mut len = None;
    for _ in 0..HEADER_LINES {
        let mut line = Vec::new();
        r.by_ref().take(HEADER_LINE).read_until(b'\n', &mut line).ok()?;
        if line.last() != Some(&b'\n') {
            return None;
        }
        let line = String::from_utf8_lossy(&line);
        match line.trim_end().split_once(':') {
            Some((k, v)) if k.eq_ignore_ascii_case("content-length") => len = Some(v.trim().parse().ok()?),
            None if line.trim_end().is_empty() && len.is_some() => return len,
            _ => {}
        }
    }
    None
}

pub(super) fn uri(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut s = String::from("file://");
    for b in path.as_os_str().as_bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => s.push(*b as char),
            _ => s.push_str(&format!("%{:02X}", b)),
        }
    }
    s
}

/// The path of a `file://` address: servers write the same one with other escapes than we do.
pub(super) fn path_of(uri: &str) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let mut rest = uri.strip_prefix("file://")?.bytes();
    let mut out = Vec::new();
    while let Some(b) = rest.next() {
        if b != b'%' {
            out.push(b);
            continue;
        }
        let mut digit = || (rest.next()? as char).to_digit(16);
        out.push((digit()? * 16 + digit()?) as u8);
    }
    Some(std::ffi::OsString::from_vec(out).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    /// Gives one byte with each read.
    struct Drops(std::vec::IntoIter<u8>);
    impl Read for Drops {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            Ok(self.0.next().map_or(0, |b| {
                buf[0] = b;
                1
            }))
        }
    }

    fn read(data: Vec<u8>) -> Vec<Val> {
        let (tx, rx) = mpsc::sync_channel(100);
        read_all(Drops(data.into_iter()), tx);
        rx.into_iter().collect()
    }

    #[test]
    fn messages_in_pieces_and_with_garbage_between_them() {
        let msg = |n: f64| Val::Obj([("é".to_string(), Val::Num(n))].into());
        let mut all = framed(&msg(1.0));
        all.extend(b"some log line\r\n\r\ncontent-length: 8\r\nContent-Type: x\r\n\r\nnot JSON");
        all.extend(framed(&msg(2.0)));
        all.extend(format!("Content-Length: {}\r\n\r\n{}", BODY_CAP + 1, "x".repeat(BODY_CAP + 1)).into_bytes());
        all.extend(framed(&msg(3.0)));
        all.extend(b"Content-Length: 500\r\n\r\n{\"cut\":");
        assert_eq!(read(all), [msg(1.0), msg(2.0), msg(3.0)]);
    }

    #[test]
    fn nonsense_ends_the_reading() {
        for bad in ["Content-Length: many\r\n\r\n{}".to_string(), "x\n".repeat(HEADER_LINES + 1), "x".repeat(5000)] {
            assert!(read([bad.into_bytes(), framed(&Val::Null)].concat()).is_empty());
        }
        assert!(read(Vec::new()).is_empty());
    }

    #[test]
    fn addresses_of_files() {
        for p in ["/a/b-c.rs", "/a b/ü%/x+y.py"] {
            assert_eq!(path_of(&uri(Path::new(p))).unwrap(), Path::new(p));
        }
        assert_eq!(uri(Path::new("/a b/ü")), "file:///a%20b/%C3%BC");
        assert_eq!(path_of("file:///a%3ab/c+d"), Some("/a:b/c+d".into()));
        assert_eq!((path_of("http://x"), path_of("file:///%4")), (None, None));
    }
}
