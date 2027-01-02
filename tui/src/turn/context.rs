//! Keeps a chat within the context of the engine: summaries, and leaving out old parts when no summary can be made.

use super::gui::running_defs;
use super::prompt::{chat_msgs, chat_tool_defs};
use super::{deep, old_output, stage, Config, StageState, ToolScope, TurnEvent, NO_MODEL};
use crate::clipboard::Clipboard;
use crate::handoff;
use crate::harness::Turn;
use crate::think::Think;
use crate::{compact, engine, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;

/// Tokens in use that start compacting.
pub fn compact_limit(cfg: &Config) -> usize {
    match cfg.compact_at {
        0 => compact::COMPACT_AT, // leaves room for the longest reply
        n => n,
    }
}

/// The line for the user when old output was left out of the chat.
pub fn dropped(results: usize, tokens: usize) -> String {
    let what = match results {
        0 => "older thinking of Qwen".to_string(),
        1 => "1 old tool result".to_string(),
        n => format!("{} old tool results", n),
    };
    format!("Context was getting full: {} left out, about {} tokens. Qwen can look again.", what, tokens / 100 * 100)
}

/// If compacting fails: above CTX_MAX chars, old tool output is dropped until
/// CTX_TARGET is reached (far below the limit, so the cached prefix does not change at every step).
const CTX_MAX: usize = 240_000;
const CTX_TARGET: usize = 120_000;
/// The context in tokens that they are for.
const CTX_TOKENS: usize = 131_072;
const REMOVED: &str = "[old tool output removed to save space; run the tool again if you need it]";

/// CTX_MAX and CTX_TARGET, less for a model with a smaller context.
pub(super) fn max_chars(cfg: &Config) -> (usize, usize) {
    let part = |n: usize| n / 1000 * (cfg.engine.ctx as usize).min(CTX_TOKENS) / CTX_TOKENS * 1000;
    (part(CTX_MAX), part(CTX_TARGET))
}

/// Shorten the oldest tool results and tool-call arguments. The last call and its result always stay.
pub(super) fn trim_msgs(msgs: &mut [json::Val], max: usize, target: usize) {
    let mut total: usize = msgs.iter().map(|m| m.to_json().len()).sum();
    if total <= max {
        return;
    }
    let end = msgs.len().saturating_sub(2);
    for m in &mut msgs[..end] {
        if total <= target {
            return;
        }
        let before = m.to_json().len();
        let json::Val::Obj(o) = m else { continue };
        if o.get("role").and_then(|r| r.as_str()) == Some("tool") {
            o.insert("content".into(), json::Val::Str(REMOVED.into()));
        } else if let Some(json::Val::Arr(calls)) = o.get_mut("tool_calls") {
            for c in calls {
                let json::Val::Obj(c) = c else { continue };
                let Some(json::Val::Obj(f)) = c.get_mut("function") else { continue };
                if f.get("arguments").and_then(|a| a.as_str()).map(|a| a.len() > 500).unwrap_or(false) {
                    f.insert("arguments".into(), json::Val::Str(r#"{"note":"old arguments removed to save space"}"#.into()));
                }
            }
        } else {
            continue;
        }
        total = (total + m.to_json().len()).saturating_sub(before);
    }
}

/// Last resort when no summary could be made: leave out the oldest turns until the rest fits. Returns where the
/// current prompt now is.
pub(super) fn drop_oldest(msgs: &mut Vec<json::Val>, mut turn_start: usize, max: usize) -> usize {
    let mut total: usize = msgs.iter().map(|m| m.to_json().len()).sum();
    while total > max && turn_start > 1 {
        total -= msgs.drain(1..3).map(|m| m.to_json().len()).sum::<usize>();
        turn_start -= 2;
    }
    turn_start
}

/// Let Qwen summarise what `p` removes, and tell the UI. The request starts like the last one, so the engine has
/// already read nearly all of it.
pub(super) fn summarise(cfg: &Config, think: Think, msgs: &[json::Val], mcp: &[json::Val], p: &compact::Plan, cancel: &AtomicBool, tx: &Sender<TurnEvent>) -> Result<String, String> {
    stage(tx, "compact", "Compacting the chat", StageState::Running);
    let ask = fitting(cfg, &msgs[..p.cut], 1 + 2 * p.turns, tx);
    let body = summary_request(cfg, think, &ask, mcp, ask.len());
    let res = written(cfg, &body, cancel);
    match &res {
        Ok(s) => {
            if let Some(m) = cfg.mem().filter(|_| cfg.tools == ToolScope::Full) {
                m.save_summary(s);
            }
            let _ = tx.send(TurnEvent::Compacted { turns: p.turns, summary: s.clone() });
            stage(tx, "compact", "Chat compacted", StageState::Done);
        }
        Err(e) => stage(tx, "compact", format!("Compacting failed ({}); oldest parts are left out instead", e), StageState::Failed),
    }
    res
}

/// Qwen's reply to a request for a summary.
fn written(cfg: &Config, body: &str, cancel: &AtomicBool) -> Result<String, String> {
    engine::chat_stream_full(cfg.port, body, cancel, &mut |_| {}).and_then(|(text, calls)| match text.trim() {
        t if calls.is_empty() && t.len() >= 40 => Ok(t.to_string()),
        _ => Err("Qwen wrote no summary".into()),
    })
}

/// What the model can read of the part to summarise: a chat can come from a model with a larger context. Such a chat is
/// not in the engine's cache, so leaving out its beginning costs nothing more.
fn fitting(cfg: &Config, old: &[json::Val], turn_start: usize, tx: &Sender<TurnEvent>) -> Vec<json::Val> {
    let mut v = old.to_vec();
    if (cfg.engine.ctx as usize) < CTX_TOKENS {
        let (max, target) = max_chars(cfg);
        trim_msgs(&mut v, max, target);
        let left_out = (turn_start - drop_oldest(&mut v, turn_start, max)) / 2;
        if left_out > 0 {
            let _ = tx.send(TurnEvent::Log(format!("the {} oldest turns do not fit the model {} and are not in the summary", left_out, cfg.engine.name)));
        }
    }
    v
}

/// Tokens for a summary: 900 words full of names and numbers need up to about 2,500, thinking included 4,000.
const SUMMARY_MAX: u64 = 6000;
/// Without a limit of its own the thinking may take most of SUMMARY_MAX. It is not part of the prompt, so the engine
/// still has the chat in its cache.
const SUMMARY_THINK: u64 = 1500;

pub(super) fn summary_request(cfg: &Config, think: Think, msgs: &[json::Val], mcp: &[json::Val], cut: usize) -> String {
    ask_request(cfg, think, &msgs[..cut], mcp, compact::ASK)
}

/// Qwen's note to itself before a fresh start, see `guard`.
pub(super) fn note_to_self(cfg: &Config, think: Think, msgs: &[json::Val], mcp: &[json::Val], ask: &str, cancel: &AtomicBool) -> Result<String, String> {
    written(cfg, &ask_request(cfg, think, msgs, mcp, ask), cancel)
}

/// Tokens for notes on old output, thinking included, and for the thinking.
const NOTES_MAX: (u64, u64) = (2000, 500);

/// Qwen notes what matters in the output that is left out next. The chat only gets a question more, so the engine has read
/// nearly all of it. None: there are none, and the output goes all the same.
pub(super) fn notes_on_old(cfg: &Config, think: Think, msgs: &[json::Val], mcp: &[json::Val], cancel: &AtomicBool, tx: &Sender<TurnEvent>) -> Option<String> {
    stage(tx, "notes", "Making room: Qwen notes what matters", StageState::Running);
    let notes = written(cfg, &request(cfg, think, msgs, mcp, old_output::ASK, NOTES_MAX), cancel);
    match &notes {
        Ok(_) => stage(tx, "notes", "Notes written", StageState::Done),
        Err(e) => stage(tx, "notes", format!("No notes ({})", e), StageState::Failed),
    }
    notes.ok()
}

fn ask_request(cfg: &Config, think: Think, msgs: &[json::Val], mcp: &[json::Val], ask_for: &str) -> String {
    request(cfg, think, msgs, mcp, ask_for, (SUMMARY_MAX, SUMMARY_THINK))
}

/// `most`: tokens in all, and for the thinking.
fn request(cfg: &Config, think: Think, msgs: &[json::Val], mcp: &[json::Val], ask_for: &str, most: (u64, u64)) -> String {
    let mut ask = msgs.to_vec();
    ask.push(engine::msg("user", ask_for));
    let defs = if cfg.chat { chat_tool_defs(cfg, mcp) } else { None };
    // laptop mode: the same tools and level as in the chat, or the engine would read everything again
    let effort = if cfg.chat { think.effort() } else { "" };
    let budget = (effort != "off").then_some(most.1);
    engine::chat_body_msgs(&cfg.model, &ask, defs.as_ref(), most.0, 0.3, effort, budget, false)
}

/// Everything but the last two turns becomes a summary.
pub(super) fn shorten(cfg: &Config, think: Think, history: &[Turn], mcp: &[json::Val], cancel: &AtomicBool, tx: &Sender<TurnEvent>) -> Result<Vec<Turn>, String> {
    let turns = history.len().saturating_sub(compact::KEEP_TURNS);
    let plan = compact::Plan { cut: 1 + 2 * turns, turns };
    let summary = summarise(cfg, think, &chat_msgs(cfg, history), mcp, &plan, cancel, tx)?;
    let mut h = history.to_vec();
    compact::apply(&mut h, turns, &summary);
    Ok(h)
}

/// `/compact`: summarise all but the last two turns now.
pub fn compact_now(cfg: &Config, history: &[Turn], cancel: &AtomicBool, tx: &Sender<TurnEvent>) {
    if cfg.no_model {
        let _ = tx.send(TurnEvent::Error(NO_MODEL.into()));
        return;
    }
    // "continue": the level this chat has now
    let think = cfg.think.resolve("continue", history, deep(cfg), cfg.abliterated && cfg.chat);
    // the tools of the last turn. Servers that do not run yet are not started: then the engine has not read this chat either
    let mcp = running_defs(cfg);
    let end = match shorten(cfg, think, history, &mcp, cancel, tx) {
        Err(_) if cancel.load(Ordering::SeqCst) => TurnEvent::Error("stopped".into()),
        _ => TurnEvent::Idle,
    };
    let _ = tx.send(end);
}

/// `/handoff` in a long chat: Qwen writes the context first. If it cannot, the newest turns go in instead. The chat stays
/// as it is.
pub fn handoff_now(cfg: &Config, history: &[Turn], draft: &handoff::Draft, clip: &Clipboard, cancel: &AtomicBool, tx: &Sender<TurnEvent>) {
    // checked by the command, too: nothing from the VM may get out this way
    if !cfg.chat || cfg.tools != ToolScope::Full {
        let _ = tx.send(TurnEvent::Error("/handoff works in laptop mode with all tools only".into()));
        return;
    }
    stage(tx, "handoff", "Writing the handoff", StageState::Running);
    let think = cfg.think.resolve("continue", history, deep(cfg), cfg.abliterated);
    let res = if cfg.no_model {
        Err(NO_MODEL.into())
    } else {
        let msgs = fitting(cfg, &chat_msgs(cfg, history), 1 + 2 * history.len(), tx);
        written(cfg, &ask_request(cfg, think, &msgs, &running_defs(cfg), handoff::HANDOFF_ASK), cancel)
    };
    if cancel.load(Ordering::SeqCst) {
        let _ = tx.send(TurnEvent::Error("stopped".into()));
        return;
    }
    match &res {
        Ok(_) => stage(tx, "handoff", "Handoff written", StageState::Done),
        Err(e) => stage(tx, "handoff", format!("No summary ({}); the newest turns are used instead", e), StageState::Failed),
    }
    let context = res.unwrap_or_else(|_| handoff::turns(history));
    match handoff::finish(&context, draft, cfg.mem(), clip) {
        Ok(s) => {
            let _ = tx.send(TurnEvent::Note(s));
            let _ = tx.send(TurnEvent::Idle);
        }
        Err(e) => {
            let _ = tx.send(TurnEvent::Error(e));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;
    use crate::engine::testutil::{mock_server, mock_server_log};
    use std::sync::mpsc;

    #[test]
    fn long_chats_are_trimmed() {
        let call = engine::ToolCall { id: "c".into(), name: "write".into(), arguments: format!(r#"{{"content":"{}"}}"#, "y".repeat(5000)) };
        let mut msgs = vec![engine::msg("system", "sys"), engine::msg("user", "the question")];
        for _ in 0..40 {
            msgs.push(crate::web::assistant_calls_msg("", std::slice::from_ref(&call)));
            msgs.push(crate::web::tool_result_msg(&call, &"z".repeat(30_000)));
        }
        let untouched = msgs[..6].to_vec();
        let mut short = untouched.clone();
        trim_msgs(&mut short, CTX_MAX, CTX_TARGET);
        assert_eq!(json::Val::Arr(short).to_json(), json::Val::Arr(untouched).to_json());
        trim_msgs(&mut msgs, CTX_MAX, CTX_TARGET);
        let total: usize = msgs.iter().map(|m| m.to_json().len()).sum();
        assert!(total <= CTX_TARGET, "{}", total);
        assert_eq!(msgs.len(), 82, "every call keeps its result message");
        assert_eq!(msgs[1].get_str("content"), Some("the question"));
        assert_eq!(msgs[81].get_str("content").unwrap().len(), 30_000);
        assert_eq!(msgs[3].get_str("content"), Some(REMOVED));
    }

    #[test]
    fn oldest_turns_go_when_trimming_is_not_enough() {
        let mut msgs = vec![engine::msg("system", "sys")];
        for t in long_history(100) {
            msgs.push(engine::msg("user", &t.user));
            msgs.push(engine::msg("assistant", &t.assistant));
        }
        msgs.push(engine::msg("user", "now"));
        let start = drop_oldest(&mut msgs, 201, CTX_MAX);
        assert_eq!(msgs[start].get_str("content"), Some("now"));
        assert_eq!(msgs[start - 2].get_str("content"), Some("q99"));
        assert!(msgs.iter().map(|m| m.to_json().len()).sum::<usize>() <= CTX_MAX);
    }

    #[test]
    fn a_compacted_chat_starts_the_same_in_the_next_turn() {
        // or the engine would read it again
        let cfg = Config { chat: true, ..Default::default() };
        let mut history = long_history(10);
        let mut now = chat_msgs(&cfg, &history);
        now.push(engine::msg("user", "now"));
        let plan = compact::Plan { cut: 17, turns: 8 };
        let now = compact::rebuild(&now, 21, &plan, SUMMARY);
        compact::apply(&mut history, 8, SUMMARY);
        let next = chat_msgs(&cfg, &history);
        let text = |m: &[json::Val]| m.iter().map(|v| v.to_json()).collect::<Vec<_>>();
        assert_eq!(text(&next), text(&now)[..next.len()]);
        assert_eq!((next[1].get_str("role"), next[2].get_str("role")), (Some("user"), Some("assistant")));
        assert!(next[1].get_str("content").unwrap().ends_with(SUMMARY) && !next[2].to_json().contains(SUMMARY));
    }

    #[test]
    fn a_summary_is_asked_for_at_the_level_of_the_chat() {
        // another level changes the start of the prompt, and the engine would read everything again
        let cfg = Config { chat: true, ..Default::default() };
        for name in ["off", "low", "high"] {
            let t = Think::parse(name).unwrap();
            let b = json::parse(&summary_request(&cfg, t, &chat_msgs(&cfg, &long_history(3)), &[], 3)).unwrap();
            assert_eq!(b.get_str("reasoning_effort"), Some(t.effort()));
        }
    }

    #[test]
    fn a_summary_has_room_next_to_the_thinking() {
        for (chat, name, budget) in [(true, "off", None), (true, "low", Some(1500)), (true, "high", Some(1500)), (false, "low", Some(1500))] {
            let cfg = Config { chat, ..Default::default() };
            let b = json::parse(&summary_request(&cfg, Think::parse(name).unwrap(), &chat_msgs(&cfg, &long_history(3)), &[], 3)).unwrap();
            assert_eq!(b.get("thinking_budget").and_then(|v| v.as_u64()), budget, "{} {}", chat, name);
            let max = b.get("max_tokens").and_then(|v| v.as_u64()).unwrap();
            assert!(max - budget.unwrap_or(0) >= 4000 && compact::COMPACT_AT as u64 + max < 131_072);
        }
    }

    #[test]
    fn long_chat_is_compacted_before_the_answer() {
        let port = mock_server(vec![done(SUMMARY, 0), done("Pin 17.", 0)]);
        let cfg = Config { port, model: "m".into(), chat: true, compact_at: 8000, ..Default::default() };
        let evs = events(&cfg, "which pin?", &long_history(10));
        assert!(matches!(&evs[1..3], [TurnEvent::Compacted { turns: 8, summary }, TurnEvent::Stage { state: StageState::Done, .. }] if summary == SUMMARY), "{:?}", evs);
        assert!(!evs.iter().any(|e| matches!(e, TurnEvent::Token(t) if t.contains("rover"))), "the summary is not shown as an answer");
        assert!(matches!(evs.last(), Some(TurnEvent::Finished { answer, .. }) if answer == "Pin 17."), "{:?}", evs);
    }

    #[test]
    fn a_chat_from_a_larger_model_is_cut_to_fit_the_summary() {
        let small = engine::Model { name: "small".into(), ctx: 32_768, compact_at: 22_000, ..Default::default() };
        let (port, asked) = mock_server_log(vec![done(SUMMARY, 0), done("ok", 0)]);
        let cfg = Config { port, model: "m".into(), chat: true, compact_at: small.compact_at, engine: small, ..Default::default() };
        assert_eq!((max_chars(&cfg), max_chars(&Config::default())), ((60_000, 30_000), (CTX_MAX, CTX_TARGET)));
        let evs = events(&cfg, "go", &long_history(40));
        assert!(evs.iter().any(|e| matches!(e, TurnEvent::Log(l) if l.contains("oldest turns do not fit the model small"))), "{:?}", evs);
        assert!(evs.iter().any(|e| matches!(e, TurnEvent::Compacted { turns: 38, .. })), "{:?}", evs);
        assert!(matches!(evs.last(), Some(TurnEvent::Finished { answer, .. }) if answer == "ok"), "{:?}", evs);
        let b = json::parse(&asked.lock().unwrap()[0]).unwrap();
        let msgs = b.get("messages").and_then(|m| m.as_arr()).unwrap();
        assert_eq!((msgs[0].get_str("role"), msgs[1].get_str("role")), (Some("system"), Some("user")));
        assert!(msgs.iter().map(|m| m.to_json().len()).sum::<usize>() < 65_000 && msgs.len() > 20, "{}", msgs.len());
    }

    #[test]
    fn the_engines_count_starts_compacting_inside_a_turn() {
        // first request: 20,000 tokens by the engine's count, although the text looks short
        let args = r#"{"command":"head -c 9000 /dev/zero | tr '\\0' x"}"#;
        let port = mock_server(vec![tool("bash", args, 100), tool("bash", args, 20_000), done(SUMMARY, 0), done("ok", 0)]);
        let cfg = Config { port, model: "m".into(), chat: true, compact_at: 9000, ..Default::default() };
        let evs = events(&cfg, "go", &long_history(1));
        assert!(evs.iter().any(|e| matches!(e, TurnEvent::Compacted { turns: 1, .. })), "{:?}", evs);
        assert!(matches!(evs.last(), Some(TurnEvent::Finished { answer, .. }) if answer == "ok"), "{:?}", evs);
    }

    #[test]
    fn failed_summary_does_not_stop_the_chat() {
        let port = mock_server(vec![done("", 0), done("still here", 0)]);
        let cfg = Config { port, model: "m".into(), chat: true, compact_at: 8000, ..Default::default() };
        let evs = events(&cfg, "go", &long_history(10));
        assert!(!evs.iter().any(|e| matches!(e, TurnEvent::Compacted { .. })));
        assert!(evs.iter().any(|e| matches!(e, TurnEvent::Stage { state: StageState::Failed, .. })), "{:?}", evs);
        assert!(matches!(evs.last(), Some(TurnEvent::Finished { answer, .. }) if answer == "still here"), "{:?}", evs);
    }

    #[test]
    fn a_text_reply_after_compacting_does_not_break_the_count() {
        // the compacted chat is shorter than the part the engine had counted
        let args = r#"{"command":"head -c 9000 /dev/zero | tr '\\0' x"}"#;
        let empty = || done("", 0);
        let port = mock_server(vec![tool("bash", args, 100), tool("bash", args, 20_000), done(SUMMARY, 0), empty(), done("ok", 0)]);
        let cfg = Config { port, model: "m".into(), chat: true, compact_at: 9000, ..Default::default() };
        let evs = events(&cfg, "go", &long_history(6));
        assert!(matches!(evs.last(), Some(TurnEvent::Finished { answer, .. }) if answer == "ok"), "{:?}", evs);
    }

    #[test]
    fn the_summary_is_kept_for_the_search() {
        for (tools, n) in [(ToolScope::Full, 1), (ToolScope::Web, 0)] {
            let mut cfg = Config { tools, ..mem_cfg("savedsummary", mock_server(vec![done(SUMMARY, 0)])) };
            cfg.memory.as_ref().unwrap().save_turn("hello there", "hi", &[]).unwrap();
            compact_now(&cfg, &long_history(5), &AtomicBool::new(false), &mpsc::channel().0);
            let m = cfg.memory.as_mut().unwrap();
            m.new_chat();
            assert_eq!(m.find_chats("motor pin").len(), n);
        }
    }

    #[test]
    fn compact_by_hand() {
        let port = mock_server(vec![done(SUMMARY, 0)]);
        let cfg = Config { port, model: "m".into(), chat: true, ..Default::default() };
        let (tx, rx) = mpsc::channel();
        compact_now(&cfg, &long_history(5), &AtomicBool::new(false), &tx);
        drop(tx);
        let evs: Vec<TurnEvent> = rx.into_iter().collect();
        assert!(evs.iter().any(|e| matches!(e, TurnEvent::Compacted { turns: 3, .. })), "{:?}", evs);
        assert!(matches!(evs.last(), Some(TurnEvent::Idle)), "{:?}", evs);
    }

    fn hand_over(cfg: &Config, h: &[Turn], clip: &Clipboard, cancel: bool) -> Vec<TurnEvent> {
        let (tx, rx) = mpsc::channel();
        let d = handoff::Draft::new("why?", "+new line".into(), h).unwrap();
        handoff_now(cfg, h, &d, clip, &AtomicBool::new(cancel), &tx);
        drop(tx);
        rx.into_iter().collect()
    }

    #[test]
    fn a_long_chat_is_handed_over_as_a_summary() {
        let f = crate::clipboard::testutil::FakeClip::working("longchat");
        let (port, asked) = mock_server_log(vec![done(&format!("{}\nwifi password: hunter2", SUMMARY), 0)]);
        let evs = hand_over(&mem_cfg("handoff", port), &long_history(10), &f.clipboard(), false);
        assert!(matches!(&evs[evs.len() - 2..], [TurnEvent::Note(n), TurnEvent::Idle] if n.contains(" 1 line removed") && n.contains("Copied")), "{:?}", evs);
        let t = f.got();
        assert!(t.contains(SUMMARY) && t.contains("+new line") && t.ends_with("why?") && !t.contains("aaaa") && !t.contains("hunter2"), "{}", t);
        let b = json::parse(&asked.lock().unwrap()[0]).unwrap();
        let msgs = b.get("messages").and_then(|m| m.as_arr()).unwrap();
        assert_eq!((msgs.len(), msgs[21].get_str("content")), (22, Some(handoff::HANDOFF_ASK)));
        assert!(!evs.iter().any(|e| matches!(e, TurnEvent::Compacted { .. })), "the chat stays as it is");
    }

    #[test]
    fn a_handoff_without_a_summary_has_the_newest_turns() {
        let f = crate::clipboard::testutil::FakeClip::working("nosummary");
        let failed = |evs: &[TurnEvent]| evs.iter().any(|e| matches!(e, TurnEvent::Stage { state: StageState::Failed, .. })) && matches!(evs.last(), Some(TurnEvent::Idle));
        assert!(failed(&hand_over(&mem_cfg("handoff2", mock_server(vec![tool("bash", "{}", 0)])), &long_history(10), &f.clipboard(), false)));
        assert!(f.got().contains("q9") && f.got().contains("older turns left out]") && f.got().chars().count() < 18_000);
        assert!(failed(&hand_over(&Config { no_model: true, ..mem_cfg("handoff3", 1) }, &long_history(10), &f.clipboard(), false)));
    }

    #[test]
    fn a_stopped_or_forbidden_handoff_leaves_nothing() {
        let f = crate::clipboard::testutil::FakeClip::working("stopped");
        let error = |evs: Vec<TurnEvent>| matches!(evs.last(), Some(TurnEvent::Error(_)));
        let cfg = mem_cfg("handoff4", mock_server(vec![done(SUMMARY, 0)]));
        assert!(error(hand_over(&cfg, &long_history(10), &f.clipboard(), true)));
        for c in [Config { chat: false, ..cfg.clone() }, Config { tools: ToolScope::Web, ..cfg.clone() }, Config { tools: ToolScope::Readonly, ..cfg.clone() }] {
            assert!(error(hand_over(&c, &long_history(10), &f.clipboard(), false)));
        }
        assert!(f.got().is_empty() && !cfg.memory.unwrap().folder().join("handoffs").exists());
    }
}
