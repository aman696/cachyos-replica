//! Automatic compacting: when a chat nears the end of the context, Qwen summarises the older part and goes on.
//! The messages are always [system, (user, assistant) per earlier turn, the current prompt, its tool steps...].

use crate::engine::msg;
use crate::harness::Turn;
use crate::json::Val;

/// Tokens in use (engine's count) that start compacting. Far below the 131,072 tokens of the context: a shorter chat is
/// read faster, and there is always room for a long answer with much thinking.
pub const COMPACT_AT: usize = 50_000;
pub const KEEP_TURNS: usize = 2;
pub const MARK: &str = "[Summary of the earlier part of this chat]";
/// What follows the summary in the messages, so that user and assistant still take turns.
const TAKEN: &str = "Understood. I go on from this summary.";
pub const ASK: &str = "Pause the task. The older part of this chat is about to be removed; write the summary that replaces it, for yourself. \
    Use these headings: Goal; Facts and exact details (names, numbers, paths, commands, including small ones mentioned only once); \
    User decisions & exclusions (do not override) (what the user decided, wished for, ruled out or said not to touch, close to their own words, \
    also if said only once; carry over every one from an earlier summary); \
    Decisions you made yourself; Files changed; Done; Still to do. Keep everything from an earlier summary that still matters. Only what is in the chat, no guesses. \
    At most 900 words. If you are reading a long document in parts, add the heading Document notes, with up to 600 words more: its path or URL, the offset to \
    read on from, and what every part so far says that matters for the task, with exact values and section names; carry over the notes on earlier parts. Do not call tools and do not answer the user now.";

/// What to replace: messages 1..cut, which hold the first `turns` earlier turns.
#[derive(Debug, PartialEq)]
pub struct Plan {
    pub cut: usize,
    pub turns: usize,
}

/// The two texts of a turn as Qwen gets them. A summary is kept as an answer to MARK, but is shown as something Qwen was
/// told, not as something it said. The same wherever a chat goes to the engine, so that it is read only once.
pub fn said(t: &Turn) -> (String, String) {
    if t.user == MARK { (format!("{}\n\n{}", MARK, t.assistant), TAKEN.into()) } else { (t.user.clone(), t.assistant.clone()) }
}

fn size(m: &[Val]) -> usize {
    m.iter().map(|v| v.to_json().len()).sum()
}

/// Rough count for messages the engine has not counted yet: 3.5 characters per token.
pub fn est_tokens(m: &[Val]) -> usize {
    size(m) * 2 / 7
}

/// Keep the last two turns and the current one; if that is still too much, keep less, down to the newest tool step.
/// None if a summary would free less than a quarter, or less than an eighth of the limit: when the system prompt, the
/// tools and the newest step alone are near the limit, there would be a summary at every step.
pub fn plan(m: &[Val], turn_start: usize, at: usize) -> Option<Plan> {
    let earlier = (turn_start - 1) / 2;
    let steps = (turn_start + 1..m.len()).filter(|i| m[*i].get_str("role") == Some("assistant"));
    let cuts: Vec<usize> = (earlier.saturating_sub(KEEP_TURNS)..=earlier).map(|t| 1 + 2 * t).chain(steps).filter(|c| *c > 1).collect();
    let keep = at * 7 / 5; // characters: 40% of the limit
    let cut = *cuts.iter().find(|c| size(&m[**c..]) <= keep).or(cuts.last())?;
    let p = Plan { cut, turns: earlier.min((cut - 1) / 2) };
    let gone = size(&m[1..cut]);
    (gone * 4 >= size(m) && gone * 2 / 7 >= at / 8).then_some(p)
}

pub fn rebuild(m: &[Val], turn_start: usize, p: &Plan, summary: &str) -> Vec<Val> {
    let (user, assistant) = said(&Turn { user: MARK.into(), assistant: summary.into() });
    let mut v = vec![m[0].clone(), msg("user", &user), msg("assistant", &assistant)];
    if p.cut > turn_start {
        v.push(m[turn_start].clone());
    }
    v.extend_from_slice(&m[p.cut..]);
    v
}

/// The same change in the saved list of turns: the summary becomes the first turn.
pub fn apply(history: &mut Vec<Turn>, turns: usize, summary: &str) {
    history.drain(..turns.min(history.len()));
    history.insert(0, Turn { user: MARK.into(), assistant: summary.into() });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{msg, ToolCall};

    fn chat(turns: usize, size: usize) -> Vec<Val> {
        let mut m = vec![msg("system", "sys")];
        for i in 0..turns {
            m.push(msg("user", &format!("q{}", i)));
            m.push(msg("assistant", &"a".repeat(size)));
        }
        m.push(msg("user", "now"));
        m
    }
    fn text(v: &Val) -> &str {
        v.get_str("content").unwrap()
    }

    #[test]
    fn the_summary_keeps_what_the_user_decided() {
        assert_eq!(ASK.matches("; User decisions & exclusions (do not override) (").count(), 1);
        assert!(ASK.contains("; Decisions you made yourself;"), "its own heading");
        assert!(ASK.contains("At most 900 words.") && ASK.contains("the offset to read on from"));
        assert_eq!(COMPACT_AT, 50_000);
    }

    #[test]
    fn older_turns_go_and_the_last_two_stay() {
        let m = chat(10, 3000);
        let p = plan(&m, 21, 8000).unwrap();
        assert_eq!((p.cut, p.turns), (17, 8));
        let r = rebuild(&m, 21, &p, "SUM");
        let got: Vec<&str> = r.iter().map(text).collect();
        assert_eq!(&got[..4], ["sys", "[Summary of the earlier part of this chat]\n\nSUM", TAKEN, "q8"]);
        assert_eq!((r.len(), *got.last().unwrap()), (8, "now"));

        let mut h: Vec<Turn> = (0..10).map(|i| Turn { user: format!("q{}", i), assistant: "a".into() }).collect();
        apply(&mut h, p.turns, "SUM");
        let users: Vec<&str> = h.iter().map(|t| t.user.as_str()).collect();
        assert_eq!(users, [MARK, "q8", "q9"]);
        assert_eq!(h[0].assistant, "SUM");
    }

    #[test]
    fn a_long_tool_run_keeps_the_question_and_the_newest_step() {
        let mut m = chat(1, 100);
        for i in 0..10 {
            let c = ToolCall { id: format!("c{}", i), name: "bash".into(), arguments: "{}".into() };
            m.push(crate::web::assistant_calls_msg("", std::slice::from_ref(&c)));
            m.push(crate::web::tool_result_msg(&c, &format!("{}{}", i, "z".repeat(5000))));
        }
        let p = plan(&m, 3, 10_000).unwrap();
        assert_eq!(p.turns, 1);
        assert_eq!(m[p.cut].get_str("role"), Some("assistant"), "never starts with a tool result");
        let r = rebuild(&m, 3, &p, "SUM");
        assert_eq!([text(&r[1]), text(&r[2]), text(&r[3])], ["[Summary of the earlier part of this chat]\n\nSUM", TAKEN, "now"]);
        assert!(text(r.last().unwrap()).starts_with('9'));
        assert!(est_tokens(&r) < est_tokens(&m) / 2);
    }

    #[test]
    fn a_nearly_full_start_does_not_give_a_summary_at_every_step() {
        // after a compacting: the summary, the question, and steps that are small next to the limit
        let mut m = rebuild(&chat(1, 10), 3, &Plan { cut: 3, turns: 1 }, &"s".repeat(3000));
        let mut summaries = 0;
        for _ in 0..40 {
            let c = ToolCall { id: "c".into(), name: "bash".into(), arguments: "{}".into() };
            m.push(crate::web::assistant_calls_msg("", std::slice::from_ref(&c)));
            m.push(crate::web::tool_result_msg(&c, &"z".repeat(3500))); // 1,000 tokens
            // system prompt and tools take all of the limit: it is asked every time
            if let Some(p) = plan(&m, 3, COMPACT_AT) {
                m = rebuild(&m, 3, &p, &"s".repeat(3000));
                summaries += 1;
            }
        }
        assert!((1..=8).contains(&summaries), "{}", summaries);
    }

    #[test]
    fn nothing_worth_compacting() {
        assert!(plan(&chat(0, 0), 1, 1000).is_none());
        // the newest step alone is the big part: a summary would not help
        let mut m = chat(1, 10);
        let c = ToolCall { id: "c".into(), name: "bash".into(), arguments: "{}".into() };
        m.push(crate::web::assistant_calls_msg("", std::slice::from_ref(&c)));
        m.push(crate::web::tool_result_msg(&c, &"z".repeat(50_000)));
        assert!(plan(&m, 3, 1000).is_none());
    }
}
