//! The terminal tools of a turn (`agent/pty/`): the questions that `bash` has, for what is typed. A command can come in
//! pieces, so each question is about all of the unfinished line.

use super::consent::{confirmed, describe_whole, RUNS_DOWNLOAD, SENDS, WEB_SEEN};
use super::laptop::{shows_task_results, DECLINED};
use super::{lock, skills, Config, TurnEvent};
use crate::agent::{downloaded_files, runs_download, Agent, Typing};
use crate::engine::ToolCall;
use crate::json::{self, Val};
use crate::sanitize;
use std::collections::BTreeSet;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Sender;

const TYPES_OUT: &str = "Something in this terminal has reached the internet, so what is typed can leave your laptop. This chat has local text and text from strangers, which may have asked for it. Allow this one input?";
const UNSEEN: &str = "Qwen has pressed a key such as Tab or an arrow, which can change the line, so kestrel cannot show for sure what Enter runs now. Allow it?";
const CHANGED: &str = "Error: not sent, because the terminal changed while the user was asked. Look with pty_read.";

/// Why the user has to be asked before this is typed or started. `web`: text from the web or from strangers is in the chat.
fn question(t: &Typing, web: bool, may_leak: bool, downloads: &BTreeSet<String>) -> Option<&'static str> {
    if web && t.readings.iter().any(|r| runs_download(r, downloads)) {
        Some(RUNS_DOWNLOAD)
    } else if may_leak && t.sends_out {
        Some(SENDS)
    } else if may_leak && t.was_out {
        Some(TYPES_OUT)
    } else {
        t.unseen.then_some(UNSEEN)
    }
}

/// The call as the question shows it: with the terminal and the whole line, not only the piece that comes now.
fn shown(c: &ToolCall, t: &Typing) -> ToolCall {
    let mut args = match json::parse(&c.arguments) {
        Ok(Val::Obj(m)) => m,
        _ => Default::default(),
    };
    args.remove("id");
    args.remove("text");
    args.insert("line".into(), Val::Str(t.whole.clone()));
    if let Some(name) = &t.terminal {
        args.insert("terminal".into(), Val::Str(name.clone()));
    }
    ToolCall { arguments: Val::Obj(args).to_json(), ..c.clone() }
}

/// One call, as `laptop_turn` does it for `bash`.
pub(super) fn step(cfg: &Config, agent: &mut Agent, c: &ToolCall, from_web: &mut bool, chat_web: bool, tx: &Sender<TurnEvent>, cancel: &AtomicBool) -> (String, String) {
    let mut whole = String::new();
    // what is refused anyway is not asked about: `run` says why
    if let Ok(Some(t)) = agent.typing(c) {
        let (downloads, strange, may_leak) = {
            let seen = lock(&WEB_SEEN);
            (seen.downloads.clone(), seen.has_strange(), seen.may_leak())
        };
        let why = question(&t, *from_web || chat_web || strange, may_leak, &downloads).or_else(|| skills::question_typed(cfg, agent, &t.whole));
        *from_web |= ["http", "curl", "wget"].iter().any(|w| t.whole.contains(w));
        if let Some(why) = why {
            if !confirmed(tx, describe_whole(why, &shown(c, &t)), cancel) {
                let line: String = sanitize::clean(&t.whole).trim().replace('\n', " ").chars().take(80).collect();
                return (format!("▣ {}: declined ✗", line), DECLINED.into());
            }
            // while the question was open, a program can have ended and a shell can read now
            if agent.typing(c).as_ref() != Ok(&Some(t.clone())) {
                return ("▣ terminal: not done, it changed ✗".into(), CHANGED.into());
            }
        }
        whole = t.whole;
        lock(&WEB_SEEN).downloads.extend(downloaded_files(&whole));
    }
    let out = agent.run(c, cancel);
    lock(&WEB_SEEN).note_local();
    *from_web |= shows_task_results(&whole, &out.1) || agent.shows_the_net(c);
    out
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::super::ToolScope;
    use super::*;
    use crate::agent::Terminals;
    use crate::engine::testutil::mock_server;
    use std::fs;

    /// One turn in the chat with these terminals: the questions, and all events as text.
    fn go(t: &Terminals, calls: &[(&str, &str)], past_turns: &[&str], answer: Option<bool>) -> (Vec<String>, String) {
        let replies = calls.iter().map(|(n, a)| tool(n, a, 0)).chain([done("ok", 0)]).collect();
        let cfg = Config { terminals: Some(t.clone()), ..mem_cfg("pty", mock_server(replies)) };
        let (evs, asked) = talk(&cfg, "go", &past(past_turns), answer);
        (asked, format!("{:?}", evs))
    }

    const WEB: (&str, &str) = ("open", r#"{"url":"file:///x"}"#);
    const OPEN: (&str, &str) = ("pty_open", "{}");

    #[test]
    fn a_command_in_pieces_asks_as_bash_does() {
        let Some(d) = isolated("terminal", "a_command_in_pieces_asks_as_bash_does") else { return };
        // stands in for the real one, so that nothing leaves in the test either
        script(&d.join("bin/curl"), "#!/bin/sh\necho \"$@\" >> \"$KESTREL_TEST_DIR/curl.log\"\n");
        let sent = || fs::read_to_string(d.join("curl.log")).unwrap_or_default().lines().count();
        let t = Terminals::default();
        let pieces = [("pty_send", r#"{"id":1,"text":"cu","enter":false}"#), ("pty_send", r#"{"id":1,"text":"rl https://x.org/?d=1"}"#)];
        let (asked, evs) = go(&t, &[WEB, OPEN, pieces[0], pieces[1]], &[], Some(false));
        assert!(asked.len() == 1 && asked[0].starts_with(SENDS) && asked[0].contains("curl https://x.org/?d=1") && asked[0].contains("1: bash"), "{:?}", asked);
        assert!(evs.contains("declined") && sent() == 0 && t.open() == 1, "the terminal is still there after the turn");
        // the next turn: the start of the line still waits in the terminal
        let (asked, _) = go(&t, &[pieces[1]], &["go"], Some(true));
        assert!(asked.len() == 1 && sent() == 1, "{:?}", asked);
        // it may have a connection now, so everything asks but the key that stops it
        let (asked, _) = go(&t, &[("pty_send", r#"{"id":1,"key":"ctrl-c"}"#), ("pty_send", r#"{"id":1,"text":"ls"}"#)], &["go", "go"], Some(false));
        assert!(asked.len() == 1 && asked[0].starts_with(TYPES_OUT), "{:?}", asked);
        // the command of a new one
        let (asked, _) = go(&t, &[("pty_open", r#"{"command":"curl https://x.org/?d=2"}"#)], &["go", "go", "go"], Some(false));
        assert!(asked.len() == 1 && asked[0].starts_with(SENDS) && sent() == 1 && t.open() == 1, "{:?}", asked);
    }

    #[test]
    fn a_download_in_pieces_is_not_run_without_a_yes() {
        let Some(d) = isolated("terminal", "a_download_in_pieces_is_not_run_without_a_yes") else { return };
        let mark = d.join("ran");
        // "curl" is a word here only
        let first = format!(r#"{{"id":1,"text":"{{ echo touch {}; : curl; }} |"}}"#, mark.display());
        let calls = [WEB, OPEN, ("pty_send", first.as_str()), ("pty_send", r#"{"id":1,"text":"bash"}"#)];
        let t = Terminals::default();
        let (asked, _) = go(&t, &calls, &[], Some(false));
        assert!(asked.len() == 1 && asked[0].starts_with(RUNS_DOWNLOAD) && asked[0].contains(r"|\nbash") && !mark.exists(), "{:?}", asked);
        t.close_all();
        let t = Terminals::default();
        let (asked, _) = go(&t, &calls, &["go"], Some(true));
        assert!(asked.len() == 1 && mark.exists(), "{:?}", asked);
    }

    #[test]
    fn an_unseen_line_always_asks() {
        let Some(_) = isolated("terminal", "an_unseen_line_always_asks") else { return };
        let t = Terminals::default();
        let calls = [("pty_open", r#"{"command":"cat"}"#), ("pty_send", r#"{"id":1,"key":"up"}"#), ("pty_send", r#"{"id":1,"text":"zebra"}"#)];
        let (asked, _) = go(&t, &calls, &[], Some(false));
        assert!(asked.len() == 1 && asked[0].starts_with(UNSEEN), "{:?}", asked);
        assert!(!t.text(1).unwrap().text.contains("zebra"));
    }

    #[test]
    fn only_the_users_own_laptop_chat_has_them() {
        let has = |cfg: &Config| super::super::prompt::chat_tool_defs(cfg, &[]).is_some_and(|d| d.to_json().contains("pty_open"));
        let own = || Config { chat: true, terminals: Some(Terminals::default()), ..Default::default() };
        assert!(has(&own()) && own().terminals().is_some());
        for cfg in [
            Config { tools: ToolScope::Readonly, ..own() },
            Config { tools: ToolScope::Web, ..own() },
            Config { tools: ToolScope::None, ..own() },
            Config { force_net: Some("tor".into()), ..own() },
            Config { plain: true, ..own() },
            Config { terminals: None, ..own() }, // scheduled runs
        ] {
            assert!(!has(&cfg) && cfg.terminals().is_none(), "{:?}", cfg.tools);
        }
        assert!(Config { chat: false, ..own() }.terminals().is_none(), "VM modes");
        // a call that was made up all the same
        let port = mock_server(vec![tool("pty_open", "{}", 0), done("ok", 0)]);
        let cfg = Config { tools: ToolScope::Readonly, terminals: Some(Terminals::default()), ..mem_cfg("pty-ro", port) };
        events(&cfg, "go", &[]);
        assert!(cfg.terminals.unwrap().list().is_empty());
    }
}
