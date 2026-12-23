//! Making sense of what the model streams: server-sent events, tool-call fragments and inline `<think>` tags.

use crate::json::{self, Val};

#[derive(Clone, Debug, PartialEq)]
pub enum StreamEvent {
    Thinking(String),
    Token(String),
    Done {
        prompt_tokens: u64,
        completion_tokens: u64,
        /// Time spent writing the reply (the engine's own clock), not reading the prompt.
        secs: f64,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum SseItem {
    Delta {
        reasoning: Option<String>,
        content: Option<String>,
    },
    Usage {
        prompt: u64,
        completion: u64,
    },
    /// Writing time in ms; Strata sends it in a chunk of its own, before the usage chunk.
    WriteMs(f64),
    ToolCall {
        index: u64,
        id: Option<String>,
        name: Option<String>,
        args: String,
    },
    /// Answer tokens with their log probability (no thinking).
    Logprobs(Vec<(String, f64)>),
    End,
}

/// Writing time in ms from the engine's `timings`.
pub(super) fn decode_ms(v: &Val) -> Option<f64> {
    v.get("timings").and_then(|t| t.get("predicted_ms")).and_then(|x| x.as_f64()).filter(|ms| *ms > 0.0)
}

/// The answer tokens and their log probabilities in one entry of `choices`; broken entries are left out.
pub(super) fn logprobs(choice: Option<&Val>) -> Vec<(String, f64)> {
    let list = choice.and_then(|c| c.get("logprobs")).and_then(|l| l.get("content")).and_then(|c| c.as_arr()).unwrap_or(&[]);
    list.iter()
        .filter_map(|e| {
            let lp = e.get("logprob")?.as_f64().filter(|lp| lp.is_finite() && *lp <= 0.0)?;
            Some((e.get_str("token").unwrap_or("").to_string(), lp))
        })
        .collect()
}

/// JSON from the server. Some servers write a log probability as a bare NaN or -Infinity, which is no JSON; it is read
/// as null, so that the text next to it is not lost.
pub(super) fn server_json(text: &str) -> Result<Val, String> {
    json::parse(text).or_else(|e| {
        let mut out = String::with_capacity(text.len());
        let (mut rest, mut quoted) = (text, false);
        while let Some(c) = rest.chars().next() {
            let bare = ["NaN", "-Infinity", "Infinity"].iter().find(|w| !quoted && rest.starts_with(**w));
            if let Some(w) = bare {
                out.push_str("null");
                rest = &rest[w.len()..];
                continue;
            }
            let mut len = c.len_utf8();
            match c {
                '"' => quoted = !quoted,
                '\\' => len += rest[len..].chars().next().map_or(0, char::len_utf8),
                _ => {}
            }
            out.push_str(&rest[..len]);
            rest = &rest[len..];
        }
        json::parse(&out).map_err(|_| e)
    })
}

/// Incremental parser for `text/event-stream` bodies (already de-chunked).
#[derive(Default)]
pub(super) struct SseParser {
    buf: Vec<u8>,
}

impl SseParser {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<SseItem> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        while let Some(nl) = self.buf.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=nl).collect();
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end_matches(['\r', '\n']);
            let Some(payload) = line.strip_prefix("data:") else { continue };
            let payload = payload.trim();
            if payload == "[DONE]" {
                out.push(SseItem::End);
                continue;
            }
            let Ok(v) = server_json(payload) else { continue };
            if let Some(d) = v
                .get("choices")
                .and_then(|c| c.as_arr())
                .and_then(|a| a.first())
                .and_then(|c| c.get("delta"))
            {
                let pick = |k: &str| d.get_str(k).filter(|s| !s.is_empty()).map(str::to_string);
                let reasoning = pick("reasoning_content").or_else(|| pick("reasoning"));
                let content = pick("content");
                if reasoning.is_some() || content.is_some() {
                    out.push(SseItem::Delta { reasoning, content });
                }
            }
            if let Some(tcs) = v
                .get("choices")
                .and_then(|c| c.as_arr())
                .and_then(|a| a.first())
                .and_then(|c| c.get("delta"))
                .and_then(|d| d.get("tool_calls"))
                .and_then(|t| t.as_arr())
            {
                for (i, tc) in tcs.iter().enumerate() {
                    let f = tc.get("function");
                    out.push(SseItem::ToolCall {
                        index: tc.get("index").and_then(|x| x.as_u64()).unwrap_or(i as u64),
                        id: tc.get_str("id").map(str::to_string),
                        name: f.and_then(|f| f.get_str("name")).map(str::to_string),
                        args: f.and_then(|f| f.get_str("arguments")).unwrap_or("").to_string(),
                    });
                }
            }
            let tokens = logprobs(v.get("choices").and_then(|c| c.as_arr()).and_then(|a| a.first()));
            if !tokens.is_empty() {
                out.push(SseItem::Logprobs(tokens));
            }
            if let Some(u) = v.get("usage").filter(|u| u.as_obj().is_some()) {
                out.push(SseItem::Usage {
                    prompt: u.get("prompt_tokens").and_then(|x| x.as_u64()).unwrap_or(0),
                    completion: u.get("completion_tokens").and_then(|x| x.as_u64()).unwrap_or(0),
                });
            }
            out.extend(decode_ms(&v).map(SseItem::WriteMs));
        }
        out
    }
}

/// One tool call requested by the model.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

/// Joins streamed tool-call fragments by index.
#[derive(Default)]
pub struct ToolAcc {
    calls: Vec<(u64, ToolCall)>,
}

impl ToolAcc {
    pub fn push(&mut self, index: u64, id: Option<String>, name: Option<String>, args: String) {
        let pos = match self.calls.iter().position(|(i, _)| *i == index) {
            Some(p) => p,
            None => {
                self.calls.push((index, ToolCall { id: String::new(), name: String::new(), arguments: String::new() }));
                self.calls.len() - 1
            }
        };
        let c = &mut self.calls[pos].1;
        if let Some(i) = id {
            c.id = i;
        }
        if let Some(n) = name {
            c.name.push_str(&n);
        }
        if c.arguments.len() < 1024 * 1024 {
            c.arguments.push_str(&args);
        }
    }
    pub fn finish(self) -> Vec<ToolCall> {
        self.calls
            .into_iter()
            .enumerate()
            .map(|(k, (_, mut c))| {
                if c.id.is_empty() {
                    c.id = format!("call_{}", k);
                }
                c
            })
            .filter(|c| !c.name.is_empty())
            .collect()
    }
}

/// Splits inline `<think>...</think>` text into Thinking/Token events, buffering partial tags.
#[derive(Default)]
pub(super) struct ThinkSplitter {
    pending: String,
    pub(super) in_think: bool,
    /// Tags seen so far.
    pub(super) tags: usize,
    /// Closing tags without an opening one.
    pub(super) stray: usize,
}

impl ThinkSplitter {
    /// Is there text that may be the start of a tag?
    pub fn is_waiting(&self) -> bool {
        !self.pending.is_empty()
    }
    pub fn push(&mut self, content: &str) -> Vec<StreamEvent> {
        self.pending.push_str(content);
        let mut out = Vec::new();
        loop {
            let tag = if self.in_think { "</think>" } else { "<think>" };
            let emit = |t: String, think: bool| if think { StreamEvent::Thinking(t) } else { StreamEvent::Token(t) };
            // Some templates put <think> in the prompt, so only "</think>" arrives: never show that tag.
            if !self.in_think {
                if let Some(j) = self.pending.find("</think>") {
                    if self.pending.find("<think>").map(|i| j < i).unwrap_or(true) {
                        let before: String = self.pending[..j].to_string();
                        if !before.is_empty() {
                            out.push(emit(before, false));
                        }
                        self.pending.drain(..j + "</think>".len());
                        self.stray += 1;
                        continue;
                    }
                }
            }
            if let Some(i) = self.pending.find(tag) {
                let before: String = self.pending[..i].to_string();
                if !before.is_empty() {
                    out.push(emit(before, self.in_think));
                }
                self.pending.drain(..i + tag.len());
                self.in_think = !self.in_think;
                self.tags += 1;
                continue;
            }
            // keep the longest suffix that could start the tag
            let keep = (1..8)
                .rev()
                .find(|&n| {
                    self.pending.len() >= n
                        && self.pending.is_char_boundary(self.pending.len() - n)
                        && (tag.starts_with(&self.pending[self.pending.len() - n..])
                            || (!self.in_think && "</think>".starts_with(&self.pending[self.pending.len() - n..])))
                })
                .unwrap_or(0);
            let cut = self.pending.len() - keep;
            if cut > 0 {
                let t: String = self.pending.drain(..cut).collect();
                out.push(emit(t, self.in_think));
            }
            return out;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::tc_chunk;
    use super::*;

    fn merged(evs: Vec<StreamEvent>) -> Vec<StreamEvent> {
        let mut out: Vec<StreamEvent> = Vec::new();
        for e in evs {
            match (out.last_mut(), &e) {
                (Some(StreamEvent::Thinking(a)), StreamEvent::Thinking(b)) => a.push_str(b),
                (Some(StreamEvent::Token(a)), StreamEvent::Token(b)) => a.push_str(b),
                _ => out.push(e),
            }
        }
        out
    }

    #[test]
    fn sse_tool_call_fragments_join() {
        let mut p = SseParser::new();
        let mut items = p.feed(tc_chunk(0, Some("c1"), Some("search"), "{\"q\":").as_bytes());
        items.extend(p.feed(tc_chunk(0, None, None, "\"rbi rate\"}").as_bytes()));
        let mut acc = ToolAcc::default();
        for it in items {
            if let SseItem::ToolCall { index, id, name, args } = it {
                acc.push(index, id, name, args);
            }
        }
        let calls = acc.finish();
        assert_eq!(calls, vec![ToolCall { id: "c1".into(), name: "search".into(), arguments: "{\"q\":\"rbi rate\"}".into() }]);
    }

    #[test]
    fn sse_split_across_reads() {
        let mut p = SseParser::new();
        let mut items = p.feed(b"data: {\"choices\":[{\"delta\":{\"content\":\"He");
        items.extend(p.feed(b"llo\"}}]}\n\ndata: [DONE]\n\n"));
        assert_eq!(
            items,
            vec![
                SseItem::Delta { reasoning: None, content: Some("Hello".into()) },
                SseItem::End
            ]
        );
    }

    #[test]
    fn sse_reasoning_field() {
        let mut p = SseParser::new();
        let items = p.feed(b"data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"plan\"}}]}\r\n\r\n");
        assert_eq!(items, vec![SseItem::Delta { reasoning: Some("plan".into()), content: None }]);
    }

    #[test]
    fn sse_usage_chunk() {
        let mut p = SseParser::new();
        let items = p.feed(b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":7}}\n\n");
        assert_eq!(items, vec![SseItem::Usage { prompt: 5, completion: 7 }]);
    }

    #[test]
    fn sse_logprobs_of_the_answer_only() {
        let mut p = SseParser::new();
        let items = p.feed(
            concat!(
                r#"data: {"choices":[{"delta":{"content":"42"},"logprobs":{"content":[{"token":"4","logprob":-0.5,"bytes":[52],"top_logprobs":[]},{"token":"2","logprob":0}],"reasoning_content":null}}]}"#,
                "\n\n",
                r#"data: {"choices":[{"delta":{"reasoning_content":"hm"},"logprobs":{"content":null,"reasoning_content":[{"token":"hm","logprob":-3}]}}]}"#,
                "\n\n",
                r#"data: {"choices":[{"delta":{},"logprobs":{"content":[{"token":"!","logprob":-1}]}}]}"#,
                "\n\n",
            )
            .as_bytes(),
        );
        assert_eq!(
            items,
            vec![
                SseItem::Delta { reasoning: None, content: Some("42".into()) },
                SseItem::Logprobs(vec![("4".into(), -0.5), ("2".into(), 0.0)]),
                SseItem::Delta { reasoning: Some("hm".into()), content: None },
                SseItem::Logprobs(vec![("!".into(), -1.0)]),
            ]
        );
    }

    #[test]
    fn broken_logprobs_are_left_out_and_keep_the_text() {
        let mut p = SseParser::new();
        let items = p.feed(
            concat!(
                r#"data: {"choices":[{"delta":{"content":"\"NaN"},"logprobs":{"content":[{"token":"a"},{"token":"b","logprob":null},{"token":"c","logprob":NaN},{"token":"d","logprob":-Infinity},{"token":"e","logprob":0.5},{"token":"f","logprob":"x"},7,{"token":"g","logprob":-0.25}]}}]}"#,
                "\n\n",
            )
            .as_bytes(),
        );
        assert_eq!(items, vec![SseItem::Delta { reasoning: None, content: Some("\"NaN".into()) }, SseItem::Logprobs(vec![("g".into(), -0.25)])]);
        for odd in [r#"{"logprobs":null}"#, r#"{"logprobs":[]}"#, r#"{"logprobs":{"content":{}}}"#, "{}"] {
            assert!(logprobs(json::parse(odd).ok().as_ref()).is_empty(), "{}", odd);
        }
        assert!(server_json("{NaN").is_err());
    }

    #[test]
    fn think_tags_split() {
        let mut t = ThinkSplitter::default();
        let mut evs = t.push("<thi");
        evs.extend(t.push("nk>idea</th"));
        evs.extend(t.push("ink>Answer"));
        assert_eq!(
            merged(evs),
            vec![StreamEvent::Thinking("idea".into()), StreamEvent::Token("Answer".into())]
        );
    }

    #[test]
    fn stray_close_think_is_not_shown() {
        let mut t = ThinkSplitter::default();
        let mut evs = t.push("plan it</th");
        evs.extend(t.push("ink>Answer"));
        let shown: String = evs.iter().filter_map(|e| if let StreamEvent::Token(x) = e { Some(x.as_str()) } else { None }).collect();
        assert!(!shown.contains("</think>") && shown.ends_with("Answer"), "{:?}", evs);
    }

    #[test]
    fn no_reasoning_plain_tokens() {
        let mut t = ThinkSplitter::default();
        let mut evs = t.push("Hi ");
        evs.extend(t.push("there"));
        assert_eq!(merged(evs), vec![StreamEvent::Token("Hi there".into())]);
    }
}
