//! A stand-in for the Qwen server, for the tests of all modules.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// One SSE `data:` line for a streamed chat delta.
pub fn sse_delta(reasoning: Option<&str>, content: Option<&str>) -> String {
    let mut d = Vec::new();
    if let Some(r) = reasoning {
        d.push(format!("\"reasoning_content\":{}", crate::json::escape_str(r)));
    }
    if let Some(c) = content {
        d.push(format!("\"content\":{}", crate::json::escape_str(c)));
    }
    format!("data: {{\"choices\":[{{\"delta\":{{{}}}}}]}}\n\n", d.join(","))
}

/// Serve each scripted response (list of (body_part, pause_ms)) to one connection, in order.
/// Responses are sent with chunked transfer encoding, one chunk per part.
pub fn mock_server(responses: Vec<Vec<(String, u64)>>) -> u16 {
    mock_server_log(responses).0
}

/// The same; the list gets the body of each request.
pub fn mock_server_log(responses: Vec<Vec<(String, u64)>>) -> (u16, Arc<Mutex<Vec<String>>>) {
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let log = bodies.clone();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    thread::spawn(move || {
        for parts in responses {
            let Ok((mut s, _)) = l.accept() else { return };
            log.lock().unwrap().extend(read_body(&mut s));
            let _ = s.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
            );
            for (part, pause) in parts {
                let _ = s.write_all(format!("{:x}\r\n{}\r\n", part.len(), part).as_bytes());
                let _ = s.flush();
                if pause > 0 {
                    thread::sleep(Duration::from_millis(pause));
                }
            }
            let _ = s.write_all(b"0\r\n\r\n");
        }
    });
    (port, bodies)
}

/// The body of one request, or None if it did not come whole.
fn read_body(s: &mut TcpStream) -> Option<String> {
    let mut req = Vec::new();
    let mut b = [0u8; 4096];
    loop {
        let n = s.read(&mut b).unwrap_or(0);
        if n == 0 {
            return None;
        }
        req.extend_from_slice(&b[..n]);
        if let Some(p) = req.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&req[..p]).to_ascii_lowercase();
            let cl = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0);
            if req.len() >= p + 4 + cl {
                return Some(String::from_utf8_lossy(&req[p + 4..]).into_owned());
            }
        }
    }
}

/// Like `mock_server_log`, but each reply is sent as it is, status line included; then the connection stays open for
/// the given ms.
pub(super) fn mock_raw(replies: Vec<(String, u64)>) -> (u16, Arc<Mutex<Vec<String>>>) {
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let log = bodies.clone();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    thread::spawn(move || {
        for (reply, pause) in replies {
            let Ok((mut s, _)) = l.accept() else { return };
            log.lock().unwrap().extend(read_body(&mut s));
            let _ = s.write_all(reply.as_bytes());
            thread::sleep(Duration::from_millis(pause));
        }
    });
    (port, bodies)
}

/// One SSE `data:` line for a streamed piece of a tool call.
pub(super) fn tc_chunk(index: u64, id: Option<&str>, name: Option<&str>, args: &str) -> String {
    let mut f = Vec::new();
    if let Some(n) = name {
        f.push(format!("\"name\":{}", crate::json::escape_str(n)));
    }
    f.push(format!("\"arguments\":{}", crate::json::escape_str(args)));
    let idp = id.map(|i| format!("\"id\":{},\"type\":\"function\",", crate::json::escape_str(i))).unwrap_or_default();
    format!("data: {{\"choices\":[{{\"delta\":{{\"tool_calls\":[{{\"index\":{},{}\"function\":{{{}}}}}]}}}}]}}\n\n", index, idp, f.join(","))
}

/// A free port for a server that a test starts a bit later. It is below the range from which the system picks ports by
/// itself, so that no other test gets it in the meantime.
pub fn free_port() -> u16 {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    loop {
        let n = std::process::id() * 61 + NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let port = 20_000 + (n % 12_000) as u16;
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}
