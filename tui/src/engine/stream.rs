//! One chat request to Qwen, streamed: reads the reply, passes thinking and text on as they arrive, and returns the
//! answer and the tool calls.

use super::http::{chat_body, send_request, ChunkDec, Head};
use super::parse::{decode_ms, SseItem, SseParser, StreamEvent, ThinkSplitter, ToolAcc, ToolCall};
use crate::json;
use std::io::Read;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

const STREAM_MAX_BYTES: usize = 16 * 1024 * 1024;
pub const STREAM_MAX_SECS: u64 = 600;

/// Streamed `/v1/chat/completions` on loopback. Emits Thinking/Token as they arrive and Done at the end.
/// Returns the answer text (thinking excluded), or Err("stopped") when `cancel` is set.
#[allow(clippy::too_many_arguments)]
pub fn chat_stream(
    port: u16,
    model: &str,
    messages: &[(String, String)],
    max_tokens: u64,
    temperature: f64,
    reasoning_effort: &str,
    cancel: &AtomicBool,
    on_event: &mut dyn FnMut(StreamEvent),
) -> Result<String, String> {
    let body = chat_body(model, messages, max_tokens, temperature, reasoning_effort, true);
    chat_stream_full(port, &body, cancel, on_event).map(|(a, _)| a)
}

/// Non-streamed convenience wrapper (router and other non-UI callers): collects the streamed answer.
pub fn chat_completions(
    port: u16,
    model: &str,
    messages: &[(String, String)],
    max_tokens: u64,
    temperature: f64,
    reasoning_effort: &str,
) -> Result<String, String> {
    let never = AtomicBool::new(false);
    chat_stream(port, model, messages, max_tokens, temperature, reasoning_effort, &never, &mut |_| {}).map(|s| s.trim().to_string())
}

/// The reply so far.
#[derive(Default)]
struct Reply {
    think: ThinkSplitter,
    tools: ToolAcc,
    answer: String,
    prompt_tokens: u64,
    completion_tokens: u64,
    write_ms: Option<f64>,
    ended: bool,
}

impl Reply {
    fn content(&mut self, text: &str, on_event: &mut dyn FnMut(StreamEvent)) {
        for ev in self.think.push(text) {
            if let StreamEvent::Token(t) = &ev {
                self.answer.push_str(t);
            }
            on_event(ev);
        }
    }

    fn item(&mut self, item: SseItem, on_event: &mut dyn FnMut(StreamEvent)) {
        match item {
            SseItem::Delta { reasoning, content } => {
                if let Some(r) = reasoning {
                    on_event(StreamEvent::Thinking(r));
                }
                if let Some(c) = content {
                    self.content(&c, on_event);
                }
            }
            SseItem::Usage { prompt, completion } => {
                self.prompt_tokens = prompt;
                self.completion_tokens = completion;
            }
            SseItem::WriteMs(ms) => self.write_ms = Some(ms),
            SseItem::ToolCall { index, id, name, args } => self.tools.push(index, id, name, args),
            SseItem::End => self.ended = true,
        }
    }

    /// The server ignored "stream": parse one JSON reply.
    fn whole(&mut self, txt: &str, on_event: &mut dyn FnMut(StreamEvent)) -> Result<(), String> {
        let v = json::parse(txt).map_err(|e| format!("invalid JSON from Qwen: {}", e))?;
        let msg = v.get("choices").and_then(|c| c.as_arr()).and_then(|a| a.first()).and_then(|c| c.get("message"));
        if let Some(r) = msg.and_then(|m| m.get_str("reasoning_content")).filter(|s| !s.is_empty()) {
            on_event(StreamEvent::Thinking(r.to_string()));
        }
        let content = msg.and_then(|m| m.get_str("content")).unwrap_or("");
        self.content(content, on_event);
        if let Some(tcs) = msg.and_then(|m| m.get("tool_calls")).and_then(|t| t.as_arr()) {
            for (i, tc) in tcs.iter().enumerate() {
                let f = tc.get("function");
                self.tools.push(
                    i as u64,
                    tc.get_str("id").map(str::to_string),
                    f.and_then(|f| f.get_str("name")).map(str::to_string),
                    f.and_then(|f| f.get_str("arguments")).unwrap_or("").to_string(),
                );
            }
        }
        if let Some(u) = v.get("usage") {
            self.prompt_tokens = u.get("prompt_tokens").and_then(|x| x.as_u64()).unwrap_or(0);
            self.completion_tokens = u.get("completion_tokens").and_then(|x| x.as_u64()).unwrap_or(0);
        }
        self.write_ms = decode_ms(&v);
        Ok(())
    }
}

/// Send one streaming chat request; returns the answer text and any tool calls.
pub fn chat_stream_full(port: u16, body: &str, cancel: &AtomicBool, on_event: &mut dyn FnMut(StreamEvent)) -> Result<(String, Vec<ToolCall>), String> {
    use std::sync::atomic::Ordering;
    let t0 = Instant::now();
    let mut stream = send_request(port, body)?;

    let mut head: Vec<u8> = Vec::new();
    let mut header: Option<Head> = None;
    let mut dec = ChunkDec::default();
    let mut sse = SseParser::new();
    let mut plain_body: Vec<u8> = Vec::new();
    let mut reply = Reply::default();
    let mut total = 0usize;
    let mut buf = [0u8; 8192];
    while !reply.ended {
        if cancel.load(Ordering::SeqCst) {
            return Err("stopped".into());
        }
        if t0.elapsed() > Duration::from_secs(STREAM_MAX_SECS) {
            return Err(format!("Qwen reply timed out after {}s", STREAM_MAX_SECS));
        }
        let n = match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted) => continue,
            Err(e) => return Err(format!("read failed: {}", e)),
        };
        total += n;
        if total > STREAM_MAX_BYTES {
            return Err("Qwen reply over 16 MiB".into());
        }
        let data: Vec<u8> = if header.is_none() {
            head.extend_from_slice(&buf[..n]);
            let Some(sep) = head.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
            header = Some(Head::parse(&head[..sep]));
            head.split_off(sep + 4)
        } else {
            buf[..n].to_vec()
        };
        let h = header.clone().unwrap();
        let bytes = if h.chunked { dec.feed(&data)? } else { data };
        if !h.is_ok() || !h.is_sse {
            plain_body.extend_from_slice(&bytes);
        } else {
            for it in sse.feed(&bytes) {
                reply.item(it, on_event);
            }
        }
        if h.chunked && dec.done {
            break;
        }
    }
    let Some(h) = header else { return Err("malformed HTTP response".into()) };
    if !h.is_ok() {
        let snippet = String::from_utf8_lossy(&plain_body[..plain_body.len().min(200)]);
        return Err(format!("Qwen HTTP error: {} ({})", h.status, snippet));
    }
    if !h.is_sse {
        let txt = String::from_utf8(plain_body).map_err(|e| format!("invalid UTF-8 from Qwen: {}", e))?;
        reply.whole(&txt, on_event)?;
    }
    let secs = reply.write_ms.map_or_else(|| t0.elapsed().as_secs_f64(), |ms| ms / 1000.0);
    on_event(StreamEvent::Done { prompt_tokens: reply.prompt_tokens, completion_tokens: reply.completion_tokens, secs });
    Ok((reply.answer, reply.tools.finish()))
}

#[cfg(test)]
mod tests {
    use super::super::http::{chat_body_msgs, msg};
    use super::super::testutil::{mock_server, sse_delta, tc_chunk};
    use super::super::{DEFAULT_MODEL, DEFAULT_PORT};
    use super::*;
    use crate::json::Val;

    #[test]
    fn stream_returns_tool_calls() {
        let port = mock_server(vec![vec![
            (sse_delta(Some("need web"), None), 0),
            (tc_chunk(0, Some("c9"), Some("open"), "{\"url\":\"https://a.org\"}"), 0),
            ("data: [DONE]\n\n".into(), 0),
        ]]);
        let body = chat_body_msgs("m", &[msg("user", "hi")], Some(&tool_defs_for_test()), 100, 0.3, "low", None);
        assert!(body.contains("\"tools\""), "{}", body);
        let cancel = AtomicBool::new(false);
        let mut evs = Vec::new();
        let (text, calls) = chat_stream_full(port, &body, &cancel, &mut |e| evs.push(e)).unwrap();
        assert_eq!(text, "");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "open");
        assert!(matches!(evs.first(), Some(StreamEvent::Thinking(_))));
    }

    fn tool_defs_for_test() -> Val {
        crate::json::parse(r#"[{"type":"function","function":{"name":"open","parameters":{"type":"object"}}}]"#).unwrap()
    }

    /// By hand, with Qwen running: cargo test live_speed -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_speed() {
        let t0 = Instant::now();
        let mut done = None;
        let msgs = [("user".to_string(), "Count from 1 to 40.".to_string())];
        chat_stream(DEFAULT_PORT, DEFAULT_MODEL, &msgs, 120, 0.0, "off", &AtomicBool::new(false), &mut |e| done = Some(e)).unwrap();
        let Some(StreamEvent::Done { completion_tokens, secs, .. }) = done else { panic!("no usage") };
        println!("{:.0} tok/s writing, {:.0} tok/s over the whole wait", completion_tokens as f64 / secs, completion_tokens as f64 / t0.elapsed().as_secs_f64());
        assert!(secs < t0.elapsed().as_secs_f64() - 0.05);
    }

    #[test]
    fn stream_against_mock_collects_answer() {
        let port = mock_server(vec![vec![
            (sse_delta(Some("r"), None), 0),
            (sse_delta(None, Some("A")), 0),
            (sse_delta(None, Some("B")), 0),
            ("data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"timings\":{\"prompt_ms\":2125.0,\"predicted_ms\":3299.5}}\n\n".into(), 0),
            ("data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\n".into(), 0),
            ("data: [DONE]\n\n".into(), 0),
        ]]);
        let cancel = AtomicBool::new(false);
        let mut seen = Vec::new();
        let out = chat_stream(port, "m", &[("user".into(), "q".into())], 50, 0.0, "low", &cancel, &mut |e| seen.push(e));
        assert_eq!(out, Ok("AB".to_string()));
        assert_eq!(seen[0], StreamEvent::Thinking("r".into()));
        assert!(seen.contains(&StreamEvent::Token("A".into())));
        assert!(seen.contains(&StreamEvent::Token("B".into())));
        assert!(matches!(seen.last(), Some(StreamEvent::Done { prompt_tokens: 3, completion_tokens: 2, secs }) if *secs == 3.2995), "speed uses the engine's writing time");
    }

    #[test]
    fn stream_cancel_returns_stopped() {
        let port = mock_server(vec![vec![
            (sse_delta(None, Some("A")), 2000),
            (sse_delta(None, Some("B")), 0),
        ]]);
        let cancel = AtomicBool::new(false);
        let t0 = Instant::now();
        let out = chat_stream(port, "m", &[("user".into(), "q".into())], 50, 0.0, "off", &cancel, &mut |e| {
            if matches!(e, StreamEvent::Token(_)) {
                cancel.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        });
        assert_eq!(out, Err("stopped".to_string()));
        assert!(t0.elapsed() < Duration::from_secs(1));
    }
}
