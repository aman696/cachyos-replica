//! One chat request to Qwen, streamed: reads the reply, passes thinking and text on as they arrive, and returns the
//! answer and the tool calls.

use super::confidence::{Confidence, Meter};
use super::http::{chat_body, send_request, try_again, ChunkDec, Fail, Head, Until};
use super::sampling::note_refusal;
use super::parse::{decode_ms, logprobs, server_json, SseItem, SseParser, StreamEvent, ThinkSplitter, ToolAcc, ToolCall};
use std::collections::BTreeSet;
use std::io::Read;
use std::sync::atomic::AtomicBool;
use std::sync::{Mutex, MutexGuard};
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
    meter: Meter,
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
            SseItem::Logprobs(tokens) => self.measure(tokens),
            SseItem::End => self.ended = true,
        }
    }

    fn measure(&mut self, tokens: Vec<(String, f64)>) {
        tokens.iter().for_each(|(text, lp)| self.meter.token(text, *lp));
    }

    /// The server ignored "stream": parse one JSON reply.
    fn whole(&mut self, txt: &str, on_event: &mut dyn FnMut(StreamEvent)) -> Result<(), String> {
        let v = server_json(txt).map_err(|e| format!("invalid JSON from Qwen: {}", e))?;
        let choice = v.get("choices").and_then(|c| c.as_arr()).and_then(|a| a.first());
        self.measure(logprobs(choice));
        let msg = choice.and_then(|c| c.get("message"));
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

/// A finished reply.
#[derive(Clone, Debug, PartialEq)]
pub struct Streamed {
    pub answer: String,
    pub calls: Vec<ToolCall>,
    /// None if the server sent no log probabilities of the answer.
    pub confidence: Option<Confidence>,
}

/// Ports whose server refuses log probabilities; they are not asked again.
static NO_LOGPROBS: Mutex<BTreeSet<u16>> = Mutex::new(BTreeSet::new());

fn no_logprobs() -> MutexGuard<'static, BTreeSet<u16>> {
    NO_LOGPROBS.lock().unwrap_or_else(|e| e.into_inner())
}

fn refusal(status: &str, body: &str) -> String {
    let snippet: String = body.chars().take(200).collect();
    format!("Qwen HTTP error: {} ({})", status, snippet)
}

/// Send one streaming chat request; returns the answer text and any tool calls.
pub fn chat_stream_full(port: u16, body: &str, cancel: &AtomicBool, on_event: &mut dyn FnMut(StreamEvent)) -> Result<(String, Vec<ToolCall>), String> {
    let until = Until { end: Instant::now() + Duration::from_secs(STREAM_MAX_SECS), cancel };
    match one_request(port, body, &until, on_event) {
        Ok(s) => Ok((s.answer, s.calls)),
        Err(Fail::Stopped) => Err("stopped".into()),
        Err(Fail::TimedOut) => Err(format!("Qwen reply timed out after {}s", STREAM_MAX_SECS)),
        Err(Fail::Refused(status, text)) => Err(refusal(&status, &text)),
        Err(Fail::Other(e)) => Err(e),
    }
}

/// The same with a time limit for all of it, and with the confidence of the answer if `logprobs` is set and the server
/// can tell it. `body` gives the request with or without log probabilities: a server that refuses them, or the fields of
/// `chat_sampling`, is asked again without. Err("stopped") when `cancel` is set, Err("timed out") at the limit; both close the connection, which ends
/// the writing.
pub fn chat_stream_within(
    port: u16,
    body: &dyn Fn(bool) -> String,
    logprobs: bool,
    limit: Duration,
    cancel: &AtomicBool,
    on_event: &mut dyn FnMut(StreamEvent),
) -> Result<Streamed, String> {
    let until = Until { end: Instant::now() + limit, cancel };
    let mut ask = logprobs && !no_logprobs().contains(&port);
    let out = loop {
        let sent = body(ask);
        let out = until.step().and_then(|_| one_request(port, &sent, &until, on_event));
        let Err(Fail::Refused(_, text)) = &out else { break out };
        if ask && text.to_ascii_lowercase().contains("logprobs") {
            no_logprobs().insert(port);
            ask = false;
        } else if !note_refusal(port, &sent, text) {
            break out;
        }
    };
    out.map_err(|e| match e {
        Fail::Stopped => "stopped".into(),
        Fail::TimedOut => "timed out".into(),
        Fail::Refused(status, text) => refusal(&status, &text),
        Fail::Other(e) => e,
    })
}

fn one_request(port: u16, body: &str, until: &Until, on_event: &mut dyn FnMut(StreamEvent)) -> Result<Streamed, Fail> {
    let t0 = Instant::now();
    let mut stream = send_request(port, body, until)?;

    let mut head: Vec<u8> = Vec::new();
    let mut header: Option<Head> = None;
    let mut dec = ChunkDec::default();
    let mut sse = SseParser::new();
    let mut plain_body: Vec<u8> = Vec::new();
    let mut reply = Reply::default();
    let mut total = 0usize;
    let mut buf = [0u8; 8192];
    while !reply.ended {
        let _ = stream.set_read_timeout(Some(until.step()?));
        let n = match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if try_again(&e) => continue,
            Err(e) => return Err(Fail::Other(format!("read failed: {}", e))),
        };
        total += n;
        if total > STREAM_MAX_BYTES {
            return Err(Fail::Other("Qwen reply over 16 MiB".into()));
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
        let bytes = if h.chunked { dec.feed(&data).map_err(Fail::Other)? } else { data };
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
    let Some(h) = header else { return Err(Fail::Other("malformed HTTP response".into())) };
    if !h.is_ok() {
        return Err(Fail::Refused(h.status, String::from_utf8_lossy(&plain_body).into_owned()));
    }
    if !h.is_sse {
        let txt = String::from_utf8(plain_body).map_err(|e| Fail::Other(format!("invalid UTF-8 from Qwen: {}", e)))?;
        reply.whole(&txt, on_event).map_err(Fail::Other)?;
    }
    let secs = reply.write_ms.map_or_else(|| t0.elapsed().as_secs_f64(), |ms| ms / 1000.0);
    on_event(StreamEvent::Done { prompt_tokens: reply.prompt_tokens, completion_tokens: reply.completion_tokens, secs });
    Ok(Streamed { answer: reply.answer, calls: reply.tools.finish(), confidence: reply.meter.finish() })
}

#[cfg(test)]
mod tests {
    use super::super::http::{chat_body_msgs, msg};
    use super::super::testutil::{mock_raw, mock_server, sse_delta, tc_chunk};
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
        let body = chat_body_msgs("m", &[msg("user", "hi")], Some(&tool_defs_for_test()), 100, 0.3, "low", None, false);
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

    /// An answer delta with the log probability of each token.
    fn lp_delta(tokens: &[(&str, f64)]) -> String {
        let text: String = tokens.iter().map(|t| t.0).collect();
        let list: Vec<String> = tokens.iter().map(|(t, lp)| format!("{{\"token\":{},\"logprob\":{}}}", crate::json::escape_str(t), lp)).collect();
        format!("data: {{\"choices\":[{{\"delta\":{{\"content\":{}}},\"logprobs\":{{\"content\":[{}]}}}}]}}\n\n", crate::json::escape_str(&text), list.join(","))
    }

    fn within(port: u16, logprobs: bool, limit_ms: u64) -> Result<Streamed, String> {
        let body = |lp: bool| format!("{{\"lp\":{}}}", lp);
        chat_stream_within(port, &body, logprobs, Duration::from_millis(limit_ms), &AtomicBool::new(false), &mut |_| {})
    }

    fn http(status: &str, kind: &str, body: &str) -> String {
        format!("HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\n\r\n{}", status, kind, body.len(), body)
    }

    const REFUSED: &str = r#"{"error":{"message":"logprobs: not supported by the Qwen4-35B-A3B engine yet"}}"#;

    #[test]
    fn within_gives_answer_and_confidence() {
        let port = mock_server(vec![
            vec![(sse_delta(Some("hm"), None), 0), (lp_delta(&[("4", -0.5), ("2", -0.1)]), 0), ("data: [DONE]\n\n".into(), 0)],
            vec![(sse_delta(None, Some("42")), 0), ("data: [DONE]\n\n".into(), 0)],
        ]);
        let got = within(port, true, 5000).unwrap();
        assert_eq!((got.answer.as_str(), got.calls.len()), ("42", 0));
        let c = got.confidence.unwrap();
        assert!((c.tail + 0.3).abs() < 1e-9 && (c.min_window + 0.3).abs() < 1e-9, "{:?}", c);
        assert_eq!(within(port, true, 5000).unwrap(), Streamed { answer: "42".into(), calls: vec![], confidence: None });
    }

    #[test]
    fn a_whole_reply_has_confidence_too() {
        let body = r#"{"choices":[{"message":{"content":"4"},"logprobs":{"content":[{"token":"4","logprob":-0.5}]}}]}"#;
        let (port, _) = mock_raw(vec![(http("200 OK", "application/json", body), 0)]);
        assert_eq!(within(port, true, 5000).unwrap().confidence, Some(Confidence { min_window: -0.5, tail: -0.5 }));
    }

    #[test]
    fn a_server_without_logprobs_is_asked_again_once() {
        let ok = || (http("200 OK", "text/event-stream", &(sse_delta(None, Some("hi")) + "data: [DONE]\n\n")), 0);
        let (port, log) = mock_raw(vec![(http("400 Bad Request", "application/json", REFUSED), 0), ok(), ok()]);
        for _ in 0..2 {
            assert_eq!(within(port, true, 5000).unwrap(), Streamed { answer: "hi".into(), calls: vec![], confidence: None });
        }
        assert_eq!(*log.lock().unwrap(), [r#"{"lp":true}"#, r#"{"lp":false}"#, r#"{"lp":false}"#]);
    }

    #[test]
    fn a_server_that_refuses_a_sampling_field_is_asked_again_once() {
        let ok = || (http("200 OK", "text/event-stream", &(sse_delta(None, Some("hi")) + "data: [DONE]\n\n")), 0);
        let no = || (http("400 Bad Request", "application/json", "min_p: not supported by this engine"), 0);
        let (port, log) = mock_raw(vec![no(), ok(), no()]);
        let ask = || chat_stream_within(port, &|_| r#"{"min_p":0}"#.into(), false, Duration::from_secs(5), &AtomicBool::new(false), &mut |_| {});
        assert_eq!(ask().unwrap().answer, "hi");
        assert!(ask().unwrap_err().contains("not supported"), "never in a circle");
        assert_eq!(log.lock().unwrap().len(), 3);
    }

    #[test]
    fn other_refusals_are_not_repeated() {
        let (port, log) = mock_raw(vec![
            (http("400 Bad Request", "application/json", "context too long"), 0),
            (http("400 Bad Request", "application/json", REFUSED), 0),
        ]);
        let e = within(port, true, 5000).unwrap_err();
        assert!(e.contains("400") && e.contains("context too long"), "{}", e);
        assert!(within(port, false, 5000).unwrap_err().contains("not supported"));
        assert_eq!(log.lock().unwrap().len(), 2);
    }

    /// The server sends `first`, then nothing: the error comes right at the limit.
    fn ends_at(first: &str, limit_ms: u64) {
        let (port, _) = mock_raw(vec![(first.to_string(), 5000)]);
        let t0 = Instant::now();
        assert_eq!(within(port, true, limit_ms), Err("timed out".into()));
        let ms = t0.elapsed().as_millis() as u64;
        assert!(ms >= limit_ms && ms < limit_ms + 200, "{} ms for {}", ms, limit_ms);
    }

    #[test]
    fn the_limit_holds_while_the_prompt_is_read_and_while_writing() {
        ends_at("", 330);
        ends_at("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"A\"}}]}\n\n", 330);
        assert_eq!(within(1, true, 0), Err("timed out".into()), "no time: nothing is sent");
    }

    #[test]
    fn both_tries_share_the_limit() {
        let (port, log) = mock_raw(vec![(http("400 Bad Request", "application/json", REFUSED), 0), (String::new(), 5000)]);
        let t0 = Instant::now();
        assert_eq!(within(port, true, 400), Err("timed out".into()));
        assert!(t0.elapsed() < Duration::from_millis(700), "{:?}", t0.elapsed());
        assert_eq!(log.lock().unwrap().len(), 2);
    }

    #[test]
    fn a_server_that_takes_no_request_does_not_hold_us() {
        // accepted by the system only: nobody reads
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let big = "x".repeat(32 * 1024 * 1024);
        let t0 = Instant::now();
        let out = chat_stream_within(port, &|_| big.clone(), false, Duration::from_millis(500), &AtomicBool::new(false), &mut |_| {});
        assert_eq!(out, Err("timed out".into()));
        assert!(t0.elapsed() < Duration::from_millis(1500), "{:?}", t0.elapsed());
    }

    #[test]
    fn the_connection_is_closed_at_the_limit_and_on_stop() {
        use std::io::Write;
        for stop in [false, true] {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = l.local_addr().unwrap().port();
            let server = std::thread::spawn(move || {
                let (mut s, _) = l.accept().unwrap();
                s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n").unwrap();
                // goes on writing until the other side is gone
                let t0 = Instant::now();
                while t0.elapsed() < Duration::from_secs(10) {
                    if s.write_all(sse_delta(None, Some("A")).as_bytes()).is_err() {
                        return true;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                false
            });
            let cancel = AtomicBool::new(false);
            let limit = Duration::from_millis(if stop { 60_000 } else { 300 });
            let out = chat_stream_within(port, &|_| "{}".into(), false, limit, &cancel, &mut |_| {
                cancel.store(stop, std::sync::atomic::Ordering::SeqCst);
            });
            assert_eq!(out, Err(if stop { "stopped" } else { "timed out" }.into()));
            assert!(server.join().unwrap(), "the server can stop writing");
        }
    }
}
