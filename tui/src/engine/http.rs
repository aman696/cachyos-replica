//! The HTTP side of a chat request to Qwen on loopback: JSON bodies, sending, response head, chunked decoding.

use crate::json::Val;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::Duration;

/// A chat message as JSON (role + content).
pub fn msg(role: &str, content: &str) -> Val {
    let mut m = BTreeMap::new();
    m.insert("role".to_string(), Val::Str(role.to_string()));
    m.insert("content".to_string(), Val::Str(content.to_string()));
    Val::Obj(m)
}

/// Streaming request body with full JSON messages and optional tools. `thinking`: most tokens for thinking (None: the
/// engine decides).
pub fn chat_body_msgs(model: &str, messages: &[Val], tools: Option<&Val>, max_tokens: u64, temperature: f64, reasoning_effort: &str, thinking: Option<u64>) -> String {
    let mut ctk = BTreeMap::new();
    ctk.insert("enable_thinking".to_string(), Val::Bool(reasoning_effort != "off"));
    let mut b = BTreeMap::new();
    b.insert("model".to_string(), Val::Str(model.to_string()));
    b.insert("messages".to_string(), Val::Arr(messages.to_vec()));
    b.insert("max_tokens".to_string(), Val::Num(max_tokens as f64));
    b.insert("temperature".to_string(), Val::Num(temperature));
    if let Some(n) = thinking {
        b.insert("thinking_budget".to_string(), Val::Num(n as f64));
    }
    if !reasoning_effort.is_empty() {
        b.insert("reasoning_effort".to_string(), Val::Str(reasoning_effort.to_string()));
    }
    b.insert("chat_template_kwargs".to_string(), Val::Obj(ctk));
    if let Some(t) = tools {
        b.insert("tools".to_string(), t.clone());
        b.insert("tool_choice".to_string(), Val::Str("auto".into()));
        b.insert("parallel_tool_calls".to_string(), Val::Bool(false));
    }
    b.insert("stream".to_string(), Val::Bool(true));
    let mut so = BTreeMap::new();
    so.insert("include_usage".to_string(), Val::Bool(true));
    b.insert("stream_options".to_string(), Val::Obj(so));
    Val::Obj(b).to_json()
}

pub(super) fn chat_body(model: &str, messages: &[(String, String)], max_tokens: u64, temperature: f64, reasoning_effort: &str, stream: bool) -> String {
    let mut msg_vals = Vec::with_capacity(messages.len());
    for (role, content) in messages {
        let mut m = BTreeMap::new();
        m.insert("role".to_string(), Val::Str(role.clone()));
        m.insert("content".to_string(), Val::Str(content.clone()));
        msg_vals.push(Val::Obj(m));
    }
    let mut ctk = BTreeMap::new();
    ctk.insert("enable_thinking".to_string(), Val::Bool(reasoning_effort != "off"));
    let mut b = BTreeMap::new();
    b.insert("model".to_string(), Val::Str(model.to_string()));
    b.insert("messages".to_string(), Val::Arr(msg_vals));
    b.insert("max_tokens".to_string(), Val::Num(max_tokens as f64));
    b.insert("temperature".to_string(), Val::Num(temperature));
    b.insert("reasoning_effort".to_string(), Val::Str(reasoning_effort.to_string()));
    b.insert("chat_template_kwargs".to_string(), Val::Obj(ctk));
    if stream {
        b.insert("stream".to_string(), Val::Bool(true));
        let mut so = BTreeMap::new();
        so.insert("include_usage".to_string(), Val::Bool(true));
        b.insert("stream_options".to_string(), Val::Obj(so));
    }
    Val::Obj(b).to_json()
}

/// Connect and send one streaming chat request.
pub(super) fn send_request(port: u16, body: &str) -> Result<TcpStream, String> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).map_err(|e| format!("connect 127.0.0.1:{} failed: {}", port, e))?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    let req = format!(
        "POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\nAccept: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        port,
        body.len(),
        body
    );
    stream.write_all(req.as_bytes()).map_err(|e| format!("write failed: {}", e))?;
    Ok(stream)
}

/// Does a GET of `path` give 200 OK soon?
pub(super) fn answers_ok(port: u16, path: &str) -> bool {
    let ask = || -> std::io::Result<Vec<u8>> {
        let mut s = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), Duration::from_secs(1))?;
        s.set_read_timeout(Some(Duration::from_secs(1)))?;
        s.set_write_timeout(Some(Duration::from_secs(1)))?;
        s.write_all(format!("GET {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n", path, port).as_bytes())?;
        let mut head = Vec::new();
        let mut buf = [0u8; 256];
        while head.len() < 16 {
            match s.read(&mut buf)? {
                0 => break,
                n => head.extend_from_slice(&buf[..n]),
            }
        }
        Ok(head)
    };
    ask().is_ok_and(|head| Head::parse(&head).is_ok())
}

/// What matters of a response head.
#[derive(Clone)]
pub(super) struct Head {
    /// The status line.
    pub(super) status: String,
    pub(super) chunked: bool,
    pub(super) is_sse: bool,
}

impl Head {
    /// `head`: the bytes before the empty line.
    pub(super) fn parse(head: &[u8]) -> Self {
        let h = String::from_utf8_lossy(head).to_ascii_lowercase();
        let status = String::from_utf8_lossy(head).lines().next().unwrap_or("").to_string();
        let chunked = h.lines().any(|l| l.starts_with("transfer-encoding:") && l.contains("chunked"));
        let is_sse = h.lines().any(|l| l.starts_with("content-type:") && l.contains("text/event-stream"));
        Head { status, chunked, is_sse }
    }
    pub(super) fn is_ok(&self) -> bool {
        self.status.split_whitespace().nth(1) == Some("200")
    }
}

/// Incremental HTTP chunked-transfer decoder.
#[derive(Default)]
pub(super) struct ChunkDec {
    buf: Vec<u8>,
    need: Option<usize>,
    pub(super) done: bool,
}

impl ChunkDec {
    pub(super) fn feed(&mut self, bytes: &[u8]) -> Result<Vec<u8>, String> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        loop {
            if self.done {
                return Ok(out);
            }
            match self.need {
                None => {
                    let Some(p) = self.buf.windows(2).position(|w| w == b"\r\n") else { return Ok(out) };
                    let line = String::from_utf8_lossy(&self.buf[..p]).to_string();
                    let hex = line.split(';').next().unwrap_or("").trim();
                    let n = usize::from_str_radix(hex, 16).map_err(|_| format!("bad chunk size '{}'", hex))?;
                    self.buf.drain(..p + 2);
                    if n == 0 {
                        self.done = true;
                    } else {
                        self.need = Some(n);
                    }
                }
                Some(n) => {
                    if self.buf.len() < n + 2 {
                        return Ok(out);
                    }
                    out.extend_from_slice(&self.buf[..n]);
                    self.buf.drain(..n + 2);
                    self.need = None;
                }
            }
        }
    }
}

#[cfg(test)]
pub fn decode_chunked_bytes(input: &[u8]) -> Result<Vec<u8>, String> {
    ChunkDec::default().feed(input)
}

#[cfg(test)]
pub fn decode_chunked(input: &str) -> String {
    let mut d = ChunkDec::default();
    let b = d.feed(input.as_bytes()).unwrap_or_default();
    String::from_utf8_lossy(&b).into_owned()
}
