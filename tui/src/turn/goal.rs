//! What a turn has to do with the goal of the chat (`crate::goal`): the checklist at the end of the prompt, the tool that
//! changes it, and what the other tools did. A round goes through the same questions as every turn: this file answers none.

use super::gate::own_words;
use super::guard::{steady, LoopGuard};
use super::Config;
use crate::engine::ToolCall;
use crate::goal::{Outcome, Shared, COMMAND, GO_ON, TOOL};
use std::hash::{DefaultHasher, Hash, Hasher};

/// Both answers for "the user said no" begin like this (`laptop.rs`, `plan.rs`).
const SAID_NO: &str = "Error: the user declined";
const NOT_AGAIN: &str = "Error: not run. The user said no to exactly this before, and that still counts. Do not try it in another way either. \
    Go on without it, or call checklist with action need_user.";

/// The goal, if this turn is one of its rounds.
pub(super) fn round(cfg: &Config) -> Option<&Shared> {
    cfg.goal.as_ref().filter(|g| g.get().active())
}

pub(super) fn block(cfg: &Config) -> Option<String> {
    round(cfg).map(|g| g.get().block())
}

/// The words that say what is wanted in this turn: a round that kestrel starts has none of its own. The same words in every
/// such round also keep the level of thinking, which stands at the start of the prompt.
pub(super) fn wanted(cfg: &Config, prompt: &str) -> String {
    let own = own_words(cfg, prompt);
    match round(cfg) {
        Some(g) if own == GO_ON || own.starts_with(COMMAND) => g.get().objective().into(),
        Some(g) => format!("{}. {}", g.get().objective(), own),
        None => own.into(),
    }
}

/// Runs the tool: the line for the screen and the result for Qwen.
pub(super) fn run(cfg: &Config, c: &ToolCall) -> (String, String) {
    let res = cfg.goal.as_ref().map_or(Err("this chat has no goal; only the user can start one, with /goal".into()), |g| g.get().update(&c.arguments));
    res.unwrap_or_else(|e| ("◎ goal: not changed ✗".into(), format!("Error: {}.", e)))
}

fn hash(v: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

/// After a no to a plan for the desktop every other plan is refused, too.
fn mark(c: &ToolCall) -> u64 {
    hash(if c.name == super::plan::NAME { (c.name.clone(), String::new()) } else { LoopGuard::key(c) })
}

/// The answer to a call that the user has refused in this goal already: it does not run, and the user is not asked again.
pub(super) fn refused(cfg: &Config, c: &ToolCall) -> Option<(String, String)> {
    round(cfg)?.get().refuses(mark(c)).then(|| (format!("{}: you said no to this before ✗", crate::sanitize::clean(&c.name)), NOT_AGAIN.into()))
}

pub(super) fn note(cfg: &Config, c: &ToolCall, result: &str) {
    let Some(g) = round(cfg).filter(|_| c.name != TOOL) else { return };
    let what = hash(steady(result, c.name == "bash"));
    let end = if result.starts_with(SAID_NO) {
        Outcome::Refused
    } else if result.starts_with("Error") {
        Outcome::Failed(what)
    } else {
        Outcome::Worked(what)
    };
    g.get().note(mark(c), end);
}

#[cfg(test)]
mod tests {
    use super::super::prompt::{chat_tool_defs, tool_name};
    use super::super::testutil::*;
    use super::super::{ToolScope, TurnEvent};
    use super::*;
    use crate::engine::testutil::{mock_server, mock_server_log};
    use crate::goal::Goal;
    use crate::json::{self, Val};

    const PLAN: &str = r#"{"action":"plan","steps":[{"text":"write it","check":"cat it"},{"text":"test it","check":"run it"}]}"#;
    const DONE: &str = r#"{"action":"step","step":1,"state":"done","note":"saw 42"}"#;

    fn in_round(cfg: Config) -> Config {
        let mut g = Goal::new("make a calculator", 25).unwrap();
        g.begin_round(false);
        Config { goal: Some(Shared::new(g)), ..cfg }
    }

    /// The text of the messages of one role in a request.
    fn said(body: &str, role: &str) -> Vec<String> {
        let b = json::parse(body).unwrap();
        let msgs = b.get("messages").and_then(Val::as_arr).unwrap().iter().filter(|m| m.get_str("role") == Some(role));
        msgs.map(|m| m.get_str("content").unwrap_or("").to_string()).collect()
    }

    #[test]
    fn the_checklist_stands_only_at_the_end_of_the_newest_prompt() {
        let (port, log) = mock_server_log(vec![tool(TOOL, PLAN, 0), tool("bash", r#"{"command":"echo 42"}"#, 0), tool(TOOL, DONE, 0), done("One is done.", 0), done("ok", 0)]);
        let cfg = in_round(mem_cfg("goalblock", port));
        let evs = events(&cfg, "/goal make a calculator", &[]);
        assert!(evs.iter().any(|e| matches!(e, TurnEvent::Activity(a) if a.contains("step 1 of 2 done"))), "{:?}", evs);
        let g = cfg.goal.clone().unwrap();
        g.get().round_over(false);
        g.get().begin_round(false);
        events(&cfg, GO_ON, &past(&["/goal make a calculator"]));
        let log = log.lock().unwrap();
        let system = |i: usize| said(&log[i], "system").concat();
        assert!(!system(0).contains("make a calculator") && system(0) == system(4), "the start of the prompt stays");
        let users = said(&log[4], "user");
        assert_eq!(users[0], "/goal make a calculator");
        let last = users.last().unwrap();
        assert!(last.starts_with(GO_ON) && last.contains("1. [done] write it") && last.contains("2. [in_progress] test it") && last.ends_with(')'), "{}", last);
        assert_eq!(log[4].matches("you work on a goal of the user").count(), 1);
    }

    #[test]
    fn the_tool_comes_last_and_only_with_a_goal() {
        let names = |cfg: &Config| chat_tool_defs(cfg, &[]).unwrap().as_arr().unwrap().iter().map(|d| tool_name(d).to_string()).collect::<Vec<_>>();
        let cfg = mem_cfg("goaltools", 1);
        let without = names(&cfg);
        assert!(!without.iter().any(|n| n == TOOL));
        let with = in_round(cfg);
        assert_eq!(names(&with), [without, vec![TOOL.into()]].concat());
        assert!(!names(&Config { tools: ToolScope::Web, ..with }).iter().any(|n| n == TOOL));
        // without a goal, or in a paused one, a call changes nothing
        assert!(run(&Config::default(), &call(TOOL, PLAN)).1.starts_with("Error"));
        let paused = in_round(Config::default());
        paused.goal.as_ref().unwrap().get().pause("x");
        assert!(run(&paused, &call(TOOL, PLAN)).1.starts_with("Error") && block(&paused).is_none());
        assert!(paused.goal.unwrap().get().steps().is_empty());
    }

    #[test]
    fn after_compacting_inside_a_round_the_checklist_is_there_as_it_is_now() {
        let args = r#"{"command":"head -c 9000 /dev/zero | tr '\\0' x"}"#;
        let (port, log) = mock_server_log(vec![tool(TOOL, PLAN, 100), tool("bash", args, 100), tool(TOOL, DONE, 100), tool("bash", args, 30_000), done(SUMMARY, 0), done("ok", 0)]);
        let cfg = in_round(Config { port, model: "m".into(), chat: true, compact_at: 12_000, ..Default::default() });
        let evs = events(&cfg, GO_ON, &long_history(1));
        assert!(evs.iter().any(|e| matches!(e, TurnEvent::Compacted { .. })), "{:?}", evs);
        let log = log.lock().unwrap();
        assert!(!said(&log[0], "user").concat().contains("[done]"));
        let users = said(log.last().unwrap(), "user").concat();
        assert!(users.contains("words:\nmake a calculator") && users.contains("1. [done] write it (check: cat it; note: saw 42)"), "{}", users);
        assert_eq!(users.matches("you work on a goal of the user").count(), 1);
    }

    #[test]
    fn no_round_outside_laptop_mode_with_all_tools() {
        let full = || in_round(mem_cfg("goalscope", 1));
        let vm = Config { chat: false, ..full() };
        let dark = Config { chat: false, force_net: Some("tor".into()), ..full() };
        let plain = Config { plain: true, ..full() };
        for cfg in [vm, dark, plain, Config { tools: ToolScope::Web, ..full() }, Config { tools: ToolScope::Readonly, ..full() }, Config { tools: ToolScope::None, ..full() }] {
            let evs = events(&cfg, "go", &[]);
            assert!(matches!(&evs[..], [TurnEvent::Error(e)] if e == super::super::NO_GOAL), "{:?}", evs);
        }
    }

    #[test]
    fn a_no_is_not_asked_again_and_web_text_counts_in_all_rounds() {
        let Some(d) = isolated("goal", "a_no_is_not_asked_again_and_web_text_counts_in_all_rounds") else { return };
        let mark = d.join("ran");
        let bash = format!(r#"{{"command":"{{ echo touch {}; : curl; }} | bash"}}"#, mark.display());
        let port = mock_server(vec![
            tool("open", r#"{"url":"file:///x"}"#, 0), tool(TOOL, PLAN, 0), done("a", 0),
            tool("bash", &bash, 0), done("b", 0),
            tool("bash", &bash, 0), done("c", 0),
        ]);
        let cfg = in_round(mem_cfg("goalno", port));
        let g = cfg.goal.clone().unwrap();
        let next = |history: usize| {
            g.get().round_over(false);
            assert!(g.get().active(), "{}", g.get().status());
            g.get().begin_round(false);
            talk(&cfg, GO_ON, &past(&["one", "two"][..history]), Some(false))
        };
        assert!(talk(&cfg, "/goal make a calculator", &[], Some(false)).1.is_empty());
        assert_eq!(next(1).1.len(), 1, "the page of an earlier round still makes it ask");
        let (evs, asked) = next(2);
        assert!(asked.is_empty() && format!("{:?}", evs).contains("you said no to this before") && !mark.exists(), "{:?}", evs);
        g.get().round_over(false);
        assert!(!g.get().active() && g.get().status().contains("refused"));
    }
}
