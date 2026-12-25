//! Changed code that nobody ran: Qwen is told once per turn to run a check before it ends with an answer.

use super::TurnEvent;
use crate::engine::ToolCall;
use crate::json;
use std::path::Path;
use std::sync::mpsc::Sender;
use std::sync::OnceLock;

const CODE: &[&str] = &["rs", "py", "c", "h", "cpp", "hpp", "go", "ts", "tsx", "js", "jsx", "mjs", "java", "sh"];

pub(super) const RUN_A_CHECK: &str = "(kestrel: You edited code without running a check. Run the fastest relevant check or test with bash now, or say why it \
    cannot be run, then give your complete final answer. Do not mention this remark.)";
/// Stands under the first answer if steps followed it but no other answer.
const OLDER: &str = "\n\n(This answer was written before the last steps of this turn; their results are not in it.)";

/// Does kestrel check answers by itself? KESTREL_AUTO_VERIFY=off turns it off.
pub(super) fn auto_verify() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| wanted(std::env::var("KESTREL_AUTO_VERIFY").ok().as_deref()))
}

/// For variables that are on unless they say no.
pub(crate) fn wanted(v: Option<&str>) -> bool {
    !v.is_some_and(|v| ["off", "0", "no", "false"].contains(&v.trim().to_lowercase().as_str()))
}

/// Do the user's words forbid running things? "The tests do not run" is no ban, "do not run the tests" is one.
fn forbids_running(own: &str) -> bool {
    let low = own.to_lowercase().replace('’', "'").replace("do not ", "don't ").replace("dont ", "don't ");
    let words: Vec<&str> = low.split_whitespace().collect();
    let bare = |w: &str| w.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'').to_string();
    let starts_order = |i: usize| {
        i == 0 || words[i - 1].ends_with(['.', ',', ';', ':', '!', '?', ')', '-', '–', '—']) || ["please", "but", "and", "so", "just", "also", "then", "still", "you"].contains(&bare(words[i - 1]).as_str())
    };
    words.windows(2).enumerate().any(|(i, w)| {
        let (first, second) = (bare(w[0]), bare(w[1]));
        let next = words.get(i + 2).map(|w| bare(w)).unwrap_or_default();
        match first.as_str() {
            "don't" | "never" => {
                let run = ["run", "execute", "test", "compile", "build"].contains(&second.as_str());
                let shell = second == "use" && (next == "bash" || next == "commands" || next == "the" && words.get(i + 3).is_some_and(|w| ["shell", "terminal"].contains(&bare(w).as_str())));
                (run || shell) && starts_order(i)
            }
            "without" => ["running", "executing", "testing", "compiling", "building"].contains(&second.as_str()),
            "no" => ["commands", "bash"].contains(&second.as_str()),
            _ => false,
        }
    })
}

pub(super) fn is_code(c: &ToolCall) -> bool {
    let path = json::parse(&c.arguments).ok().and_then(|a| a.get_str("path").map(|p| p.trim().to_string()));
    let ext = path.as_deref().and_then(|p| Path::new(p).extension()).map(|e| e.to_string_lossy().to_lowercase());
    ext.is_some_and(|e| CODE.contains(&e.as_str()))
}

/// Did this command run? One that ran and failed ends with a line like "[exit code 2]"; one that was declined, refused or
/// blocked does not.
pub(super) fn ran(result: &str) -> bool {
    let end = result.trim_end().lines().last().unwrap_or_default();
    !result.starts_with("Error") || end.starts_with('[') && end.ends_with(']') && !end.starts_with("[cannot start bash")
}

/// What one turn did to code files, and the answer that was taken back for a check.
pub(super) struct Edits {
    /// May Qwen still be told?
    may_ask: bool,
    unchecked: bool,
    first: Option<String>,
    /// Were tools called after `first`?
    went_on: bool,
}

impl Edits {
    pub(super) fn new(own_words: &str) -> Edits {
        Edits { may_ask: auto_verify() && !forbids_running(own_words), unchecked: false, first: None, went_on: false }
    }

    pub(super) fn note(&mut self, c: &ToolCall, result: &str) {
        self.went_on |= self.first.is_some();
        match c.name.as_str() {
            "write" | "edit" if !result.starts_with("Error") => self.unchecked |= is_code(c),
            "bash" | "pty_open" | "pty_send" if ran(result) => self.unchecked = false,
            _ => {}
        }
    }

    /// Qwen wants to end with `answer`: must it run a check first? True at most once; the answer is kept.
    pub(super) fn ask(&mut self, answer: &str) -> bool {
        let ask = self.may_ask && self.unchecked;
        if ask {
            self.may_ask = false;
            self.first = Some(answer.to_string());
        }
        ask
    }

    /// The check was asked for and nothing came of it: no step and no text.
    pub(super) fn gave_nothing(&self) -> bool {
        self.first.is_some() && !self.went_on
    }

    /// No other answer came after the check (empty, failed or stopped): show the first one again and return it.
    pub(super) fn first_answer(&mut self, tx: &Sender<TurnEvent>) -> Option<String> {
        let mut text = self.first.take()?;
        if self.went_on {
            text.push_str(OLDER);
        }
        let _ = tx.send(TurnEvent::Retract); // half of another answer
        let _ = tx.send(TurnEvent::Activity("no other answer after that; the first one stays".into()));
        let _ = tx.send(TurnEvent::Token(text.clone()));
        Some(text)
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::super::{execute_turn, Config};
    use super::*;
    use crate::engine::testutil::{mock_server, mock_server_log, sse_delta};
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;

    type Reply = Vec<(String, u64)>;
    const BASH: &str = r#"{"command":"true"}"#;

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("kestrel-edits-{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn write(d: &Path, name: &str) -> Reply {
        tool("write", &format!(r#"{{"path":"{}","content":"x = 1\n"}}"#, d.join(name).display()), 0)
    }

    struct Run {
        answer: String,
        /// Times Qwen was told, as the user sees it.
        told: usize,
        retracts: usize,
        requests: Vec<String>,
        events: Vec<TurnEvent>,
    }

    fn run(prompt: &str, replies: Vec<Reply>) -> Run {
        let (port, log) = mock_server_log(replies);
        let events = events(&Config { port, model: "m".into(), chat: true, ..Default::default() }, prompt, &[]);
        let answer = match events.last() {
            Some(TurnEvent::Finished { answer, .. }) => answer.clone(),
            other => panic!("{:?}", other),
        };
        let told = events.iter().filter(|e| matches!(e, TurnEvent::Activity(a) if a.starts_with("code changed without a check"))).count();
        let retracts = events.iter().filter(|e| matches!(e, TurnEvent::Retract)).count();
        let requests = log.lock().unwrap().clone();
        Run { answer, told, retracts, requests, events }
    }

    #[test]
    fn changed_code_is_asked_about_once() {
        let d = dir("once");
        let r = run("add x", vec![write(&d, "a.py"), done("Added.", 0), done("Cannot run it here.", 0)]);
        assert_eq!((r.answer.as_str(), r.told, r.retracts), ("Cannot run it here.", 1, 1));
        assert!(!r.requests[1].contains("without running a check") && r.requests[2].contains("You edited code without running a check"), "{:?}", r.requests);
        // it runs the check, edits again and does not check that: not told twice
        let r = run("add x", vec![write(&d, "a.py"), done("Added.", 0), tool("bash", BASH, 0), write(&d, "b.py"), done("Final.", 0)]);
        assert_eq!((r.answer.as_str(), r.told), ("Final.", 1));
    }

    #[test]
    fn a_command_after_the_edit_is_enough_and_one_before_is_not() {
        let d = dir("order");
        assert_eq!(run("go", vec![write(&d, "a.rs"), tool("bash", BASH, 0), done("ok", 0)]).told, 0);
        assert_eq!(run("go", vec![write(&d, "a.rs"), tool("bash", r#"{"command":"exit 3"}"#, 0), done("It fails.", 0)]).told, 0, "it ran");
        assert_eq!(run("go", vec![tool("bash", BASH, 0), write(&d, "a.rs"), done("ok", 0), done("ok", 0)]).told, 1);
        assert_eq!(run("go", vec![write(&d, "a.rs"), tool("bash", BASH, 0), write(&d, "b.rs"), done("ok", 0), done("ok", 0)]).told, 1);
        // refused, so nothing ran
        assert_eq!(run("go", vec![write(&d, "a.rs"), tool("bash", r#"{"command":"python3 -m http.server"}"#, 0), done("ok", 0), done("ok", 0)]).told, 1);
    }

    #[test]
    fn only_code_that_was_really_changed_counts() {
        let d = dir("kind");
        for name in ["a.md", "a.txt", "Makefile", "c"] {
            assert_eq!(run("go", vec![write(&d, name), done("ok", 0)]).told, 0, "{}", name);
        }
        let failed = tool("edit", &format!(r#"{{"path":"{}","old_string":"none","new_string":"y"}}"#, d.join("no.py").display()), 0);
        assert_eq!(run("go", vec![failed, done("No such file.", 0)]).told, 0);
        assert_eq!(run("go", vec![write(&d, "A.PY"), done("ok", 0), done("ok", 0)]).told, 1);
        // KESTREL_EDIT_FORMAT=hashline: the same tool with other arguments
        let mut e = Edits::new("go");
        e.note(&call("edit", r#"{"path":"/w/a.cpp","edits":[{"at":"3:ab","text":"x"}]}"#), "edited");
        assert!(e.ask("ok") && !e.ask("ok"));
    }

    #[test]
    fn a_command_that_did_not_run_is_no_check() {
        for (result, did) in [
            ("(no output)", true),
            ("Error: 1 failed\n[exit code 101]", true),
            ("Error: \n[timed out after 120 s]", true),
            ("Error: \n[cannot start bash: no such file]", false),
            ("Error: the user declined this action, so it was not done.", false),
            (super::super::guard::REPEATED, false),
        ] {
            assert_eq!(ran(result), did, "{}", result);
        }
    }

    #[test]
    fn the_user_can_forbid_it() {
        for yes in ["Fix a.py, do not run it", "Don’t run anything.", "fix it but dont execute it", "Fix it without running it", "edit only, no commands", "please never run the tests", "Fix it. Don't use the shell"] {
            assert!(forbids_running(yes), "{}", yes);
        }
        for no in ["the tests do not run, fix them", "they don't run", "why does it never build?", "run it", "there are no tests", ""] {
            assert!(!forbids_running(no), "{}", no);
        }
        let d = dir("forbid");
        assert_eq!(run("add x, but do not run it", vec![write(&d, "a.py"), done("Added.", 0)]).told, 0);
    }

    #[test]
    fn the_switch_turns_it_off() {
        assert!(wanted(None) && wanted(Some("")) && wanted(Some("on")) && !wanted(Some("off")) && !wanted(Some(" OFF ")));
        if !auto_verify() {
            let d = dir("off");
            assert_eq!(run("add x", vec![write(&d, "a.py"), done("Added.", 0)]).told, 0);
            return;
        }
        // read once per process, so in another one
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["turn::edits::tests::the_switch_turns_it_off", "--exact"])
            .env("KESTREL_AUTO_VERIFY", "off")
            .output()
            .unwrap();
        assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"), "{:?}", out);
    }

    #[test]
    fn the_first_answer_is_not_lost() {
        let d = dir("lost");
        let shown_last = |r: &Run| r.events.iter().rev().find_map(|e| if let TurnEvent::Token(t) = e { Some(t.clone()) } else { None }).unwrap();
        // an empty reply; and the engine is gone
        for replies in [vec![write(&d, "a.py"), done("Added.", 0), done(" ", 0)], vec![write(&d, "a.py"), done("Added.", 0)]] {
            let r = run("add x", replies);
            assert_eq!((r.answer.as_str(), r.told, shown_last(&r).as_str()), ("Added.", 1, "Added."));
        }
        // after a step it says that it is older
        let r = run("add x", vec![write(&d, "a.py"), done("Added.", 0), tool("bash", "{\"command\":\"exit 1\"}", 0)]);
        assert!(r.answer.starts_with("Added.\n") && r.answer.ends_with(OLDER) && shown_last(&r) == r.answer, "{}", r.answer);
    }

    #[test]
    fn at_the_step_limit_there_is_no_check() {
        let d = dir("limit");
        let mut replies: Vec<Reply> = (0..super::super::chat::CHAT_MAX_STEPS).map(|i| write(&d, &format!("{}.py", i))).collect();
        replies.push(done("Out of steps.", 0));
        let r = run("go", replies);
        assert_eq!((r.answer.as_str(), r.told), ("Out of steps.", 0));
    }

    #[test]
    fn only_the_final_answer_is_saved() {
        let d = dir("saved");
        let cfg = mem_cfg("edits", mock_server(vec![write(&d, "a.py"), done("DRAFT", 0), tool("bash", BASH, 0), done("Added and run.", 0)]));
        events(&cfg, "add x", &[]);
        let chats = cfg.memory.as_ref().unwrap().folder().join("chats");
        let saved: String = fs::read_dir(chats).unwrap().map(|f| fs::read_to_string(f.unwrap().path()).unwrap()).collect();
        assert!(saved.contains("Added and run.") && !saved.contains("DRAFT") && !saved.contains("without running a check"), "{}", saved);
    }

    #[test]
    fn esc_during_the_check_ends_at_once_with_the_first_answer() {
        let d = dir("esc");
        let mut slow = done("half", 0);
        slow.insert(1, (sse_delta(None, Some("rest")), 5000));
        let (port, log) = mock_server_log(vec![write(&d, "a.py"), done("Added.", 0), slow]);
        let cfg = Config { port, model: "m".into(), chat: true, ..Default::default() };
        let (cancel, (tx, rx)) = (AtomicBool::new(false), mpsc::channel());
        let t = std::time::Instant::now();
        let mut end = None;
        std::thread::scope(|sc| {
            sc.spawn(|| {
                execute_turn(&cfg, "add x", &[], &cancel, &tx);
                drop(tx);
            });
            for e in rx {
                match e {
                    TurnEvent::Token(t) if t == "half" => cancel.store(true, Ordering::SeqCst),
                    TurnEvent::Finished { answer, .. } => end = Some(answer),
                    _ => {}
                }
            }
        });
        assert_eq!(end.as_deref(), Some("Added."));
        assert!(t.elapsed().as_secs() < 4 && log.lock().unwrap().len() == 3);
    }
}
