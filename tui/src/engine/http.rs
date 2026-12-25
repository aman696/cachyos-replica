//! The HTTP side of a chat request to Qwen on loopback: JSON bodies, sending, response head, chunked decoding.

use super::sampling::Sampling;
use crate::json::Val;
use std::collections::BTreeMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// A chat message as JSON (role + content).
pub fn msg(role: &str, content: &str) -> Val {
    let mut m = BTreeMap::new();
    m.insert("role".to_string(), Val::Str(role.to_string()));
    m.insert("content".to_string(), Val::Str(content.to_string()));
    Val::Obj(m)
}

/// Streaming request body with full JSON messages and optional tools. `thinking`: most tokens for thinking (None: the
/// engine decides). `sampling`: a temperature alone, or with more fields. `logprobs`: ask for the log probability of each token (about 9% slower).
#[allow(clippy::too_many_arguments)]
pub fn chat_body_msgs(model: &str, messages: &[Val], tools: Option<&Val>, max_tokens: u64, sampling: impl Into<Sampling>, reasoning_effort: &str, thinking: Option<u64>, logprobs: bool) -> String {
    let mut ctk = BTreeMap::new();
    ctk.insert("enable_thinking".to_string(), Val::Bool(reasoning_effort != "off"));
    let mut b = BTreeMap::new();
    b.insert("model".to_string(), Val::Str(model.to_string()));
    b.insert("messages".to_string(), Val::Arr(messages.to_vec()));
    b.insert("max_tokens".to_string(), Val::Num(max_tokens as f64));
    let s = sampling.into();
    b.insert("temperature".to_string(), Val::Num(s.temperature));
    for (field, value) in [("top_p", s.top_p), ("top_k", s.top_k.map(|k| k as f64)), ("min_p", s.min_p)] {
        if let Some(v) = value {
            b.insert(field.to_string(), Val::Num(v));
        }
    }
    if let Some(n) = thinking {
        b.insert("thinking_budget".to_string(), Val::Num(n as f64));
    }
    if !reasoning_effort.is_empty() {
        b.insert("reasoning_effort".to_string(), Val::Str(reasoning_effort.to_string()));
    }
    b.insert("chat_template_kwargs".to_string(), Val::Obj(ctk));
    if logprobs {
        b.insert("logprobs".to_string(), Val::Bool(true));
        b.insert("top_logprobs".to_string(), Val::Num(1.0));
    }
    if let Some(t) = tools {
        b.insert("tools".to_string(), t.clone());
        b.insert("tool_choice".to_string(), Val::Str("auto".into()));
        // they still run one after another. Strata does not read this, llama-server does
        b.insert("parallel_tool_calls".to_string(), Val::Bool(true));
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

/// Why a request gave no reply.
#[derive(Debug)]
pub(super) enum Fail {
    Stopped,
    TimedOut,
    /// The server refused: status line and body.
    Refused(String, String),
    Other(String),
}

/// How long one wait on the socket may take, so that a stop is noticed.
const STEP: Duration = Duration::from_millis(250);
/// The server took nothing of the request for this long.
const WRITE_STUCK: Duration = Duration::from_secs(30);

/// Until when a request may run, and what stops it.
pub(super) struct Until<'a> {
    pub(super) end: Instant,
    pub(super) cancel: &'a AtomicBool,
}

impl Until<'_> {
    /// The longest wait on the socket now.
    pub(super) fn step(&self) -> Result<Duration, Fail> {
        if self.cancel.load(Ordering::SeqCst) {
            return Err(Fail::Stopped);
        }
        let left = self.end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(Fail::TimedOut);
        }
        // the system reads 0 as no limit
        Ok(left.clamp(Duration::from_millis(1), STEP))
    }
}

/// Did the socket only have nothing to do yet?
pub(super) fn try_again(e: &std::io::Error) -> bool {
    matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted)
}

/// Connect and send one streaming chat request.
pub(super) fn send_request(port: u16, body: &str, until: &Until) -> Result<TcpStream, Fail> {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = loop {
        match TcpStream::connect_timeout(&addr, until.step()?) {
            Ok(s) => break s,
            Err(e) if try_again(&e) => {}
            Err(e) => return Err(Fail::Other(format!("connect 127.0.0.1:{} failed: {}", port, e))),
        }
    };
    let req = format!(
        "POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\nAccept: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        port,
        body.len(),
        body
    );
    let mut rest = req.as_bytes();
    let mut moved = Instant::now();
    while !rest.is_empty() {
        let _ = stream.set_write_timeout(Some(until.step()?));
        match stream.write(rest) {
            Ok(0) => return Err(Fail::Other("write failed: connection closed".into())),
            Ok(n) => {
                rest = &rest[n..];
                moved = Instant::now();
            }
            Err(e) if try_again(&e) && moved.elapsed() < WRITE_STUCK => {}
            Err(e) => return Err(Fail::Other(format!("write failed: {}", e))),
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logprobs_are_asked_for_only_on_request() {
        let body = |lp| chat_body_msgs("m", &[msg("user", "hi")], None, 100, 0.5, "low", Some(7), lp);
        // the text of the request before there were log probabilities
        let plain = r#"{"chat_template_kwargs":{"enable_thinking":true},"max_tokens":100,"messages":[{"content":"hi","role":"user"}],"model":"m","reasoning_effort":"low","stream":true,"stream_options":{"include_usage":true},"temperature":0.5,"thinking_budget":7}"#;
        assert_eq!(body(false), plain);
        assert_eq!(body(true), plain.replace(r#""max_tokens""#, r#""logprobs":true,"max_tokens""#).replace("7}", r#"7,"top_logprobs":1}"#));
    }

    #[test]
    fn sampling_fields_are_sent_only_when_set() {
        let body = |s: Sampling| chat_body_msgs("m", &[msg("user", "hi")], None, 100, s, "low", None, false);
        let plain = r#"{"chat_template_kwargs":{"enable_thinking":true},"max_tokens":100,"messages":[{"content":"hi","role":"user"}],"model":"m","reasoning_effort":"low","stream":true,"stream_options":{"include_usage":true},"temperature":0.6}"#;
        assert_eq!(body(0.6.into()), plain);
        let all = Sampling { temperature: 0.7, top_p: Some(0.8), top_k: Some(20), min_p: Some(0.0) };
        // top_k as a whole number: Strata refuses 20.0
        let want = plain.replace(r#""model":"m""#, r#""min_p":0,"model":"m""#).replace(r#""temperature":0.6}"#, r#""temperature":0.7,"top_k":20,"top_p":0.8}"#);
        assert_eq!(body(all), want);
    }
}
