//! One run of a test of `/learn try`: a turn of laptop mode in a new chat and in a copy of the test's files, with nobody to
//! ask. It has the shell and the tools for files, and nothing else. What kestrel would ask the user counts as no.
//!
//! Laptop mode has no sandbox, so the checks of commands here go by their words, like all the others. They are stricter
//! than in a chat: a refusal costs only a run.

use super::laptop::DECLINED;
use super::{consent, execute_turn, Config, Past, ToolScope, TurnEvent};
use crate::agent::{self, Agent};
use crate::engine::ToolCall;
use crate::{json, skills, undo};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

const TOOLS: [&str; 7] = ["bash", "read", "write", "edit", "glob", "grep", "symbols"];
/// Programs that bring something from the internet, become root or reach what runs for the user.
const PROGRAMS: [&str; 22] = [
    "curl", "wget", "pip", "pip3", "pipx", "uv", "npm", "npx", "sudo", "doas", "pkexec", "pacman", "paru", "yay", "systemctl", "systemd-run", "kestrel", "kill", "pkill", "killall", "crontab", "xdg-open",
];
const ONLY_HERE: &str = "Error: not done. This task is done in the working folder only, without the internet and other programs of the user. Use relative paths.";

pub(super) const ABOUT: &str = "\n\nIn this task there are no web tools, and nobody answers questions: do it with the tools you have, in the working directory only.";

/// What makes a turn such a run.
#[derive(Clone, Debug)]
pub struct Trial {
    /// kestrel's data folder. The run has no memory, so it is here for the protection of kestrel's own files.
    pub data: PathBuf,
    /// The folder the files were copied from: nothing may touch it.
    pub from: String,
    /// The rules for the system prompt.
    pub rules: String,
}

pub struct Ran {
    pub answer: String,
    /// Why there is no whole answer; empty: there is one.
    pub ended: String,
    pub steps: Vec<String>,
    pub secs: f64,
}

pub(super) fn has_tool(name: &str) -> bool {
    TOOLS.contains(&name)
}

/// The answer to a call that a run may not make.
pub(super) fn refused(cfg: &Config, agent: &Agent, c: &ToolCall) -> Option<(String, String)> {
    let t = cfg.trial.as_ref()?;
    let args = json::parse(&c.arguments).unwrap_or(json::Val::Null);
    let no = |why: &str| Some((format!("{}: not done in a test ✗", crate::sanitize::clean(&c.name)), why.to_string()));
    if !has_tool(&c.name) {
        return no("Error: tool not available in this task");
    }
    if let Some(cmd) = args.get_str("command").filter(|_| c.name == "bash") {
        let asks = agent::sends_out(cmd) || agent::runs_download(cmd, &Default::default()) || skills::names_own_path(&t.data, &agent.cwd, cmd) || agent::command_reaches_private(cmd, &agent.cwd);
        return if asks { no(DECLINED) } else if leaves(cmd, &agent.cwd, &t.from) { no(ONLY_HERE) } else { None };
    }
    let inside = |k: &str| args.get_str(k).is_none_or(|p| p.trim().is_empty() || undo::real(&agent.path(p)).starts_with(undo::real(&agent.cwd)));
    if !inside("path") || (c.name == "glob" && !inside("pattern")) {
        return no(ONLY_HERE);
    }
    if agent::reaches_private(c, &agent.cwd) { no(DECLINED) } else { None }
}

/// Does this command name the user's folders, or a program that a test does not need?
fn leaves(cmd: &str, work: &Path, from: &str) -> bool {
    let plain: String = cmd.chars().filter(|c| !"\"'\\".contains(*c)).collect();
    let plain = plain.replace(&*work.to_string_lossy(), ".");
    let home = crate::sys::home_dir().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let folders = [from, home.as_str(), "~/", "$HOME", "${HOME", "/mnt/", "/run/user"];
    folders.iter().any(|f| f.len() > 1 && plain.contains(f)) || plain.split(|c: char| !(c.is_alphanumeric() || "-_.".contains(c))).any(|w| PROGRAMS.contains(&w))
}

/// Err: "stopped", or the engine is gone. An answer that failed in another way counts as one that ended.
pub fn trial(cfg: &Config, t: Trial, work: &Path, question: &str, limit: Duration, cancel: &AtomicBool) -> Result<Ran, String> {
    let cfg = Config {
        chat: true,
        plain: false,
        force_net: None,
        profile: None,
        tools: ToolScope::Full,
        computer_use: false,
        gui_in_chat: false,
        memory: None,
        skills: Default::default(),
        goal: None,
        terminals: None,
        past: Past::New,
        project: crate::project::context(work),
        cwd: Some(work.into()),
        trial: Some(t),
        ..cfg.clone()
    };
    // the turn below begins a chat of its own: what is known about the user's chat must not get lost
    let _aside = consent::set_aside();
    let question = crate::attach::expand(question, work, cancel).map_or(question.to_string(), |f| f.0);
    let (start, stop) = (Instant::now(), AtomicBool::new(false));
    let mut ran = Ran { answer: String::new(), ended: "there was no answer".into(), steps: Vec::new(), secs: 0.0 };
    let (tx, rx) = mpsc::channel();
    std::thread::scope(|sc| {
        let (cfg, stop, question) = (&cfg, &stop, &question);
        sc.spawn(move || execute_turn(cfg, question, &[], stop, &tx));
        loop {
            if cancel.load(Ordering::SeqCst) || start.elapsed() > limit {
                stop.store(true, Ordering::SeqCst);
            }
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(TurnEvent::Confirm(_, reply)) => drop(reply.send(false)),
                Ok(TurnEvent::Activity(a)) => ran.steps.push(a),
                Ok(TurnEvent::Finished { answer, .. }) => (ran.answer, ran.ended) = (answer, String::new()),
                Ok(TurnEvent::Error(e)) => ran.ended = e,
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    });
    ran.secs = start.elapsed().as_secs_f64();
    if cancel.load(Ordering::SeqCst) {
        return Err("stopped".into());
    }
    if ran.ended == "stopped" {
        ran.ended = format!("it took longer than {} s", limit.as_secs());
    } else if !ran.ended.is_empty() && std::net::TcpStream::connect(("127.0.0.1", cfg.port)).is_err() {
        return Err(format!("Qwen does not run any more, so the tests end here: {}", ran.ended));
    }
    Ok(ran)
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::testutil::*;
    use super::*;
    use crate::engine::testutil::mock_server_log;
    use std::fs;

    /// kestrel's data, the user's folder and the copy.
    fn places(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
        let d = std::env::temp_dir().canonicalize().unwrap().join(format!("kestrel-trial-{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&d);
        for f in ["data/learn", "project", "copy"] {
            fs::create_dir_all(d.join(f)).unwrap();
        }
        fs::write(d.join("project/a.txt"), "MINE").unwrap();
        (d.join("data"), d.join("project"), d.join("copy"))
    }

    fn one(cfg: &Config, p: &(PathBuf, PathBuf, PathBuf), calls: &[(&str, &str)]) -> (Ran, String) {
        let (port, log) = mock_server_log(calls.iter().map(|(n, a)| tool(n, a, 0)).chain([done("ok", 0)]).collect());
        let t = Trial { data: p.0.clone(), from: p.1.to_string_lossy().into(), rules: "\n\nRULES HERE".into() };
        let ran = trial(&Config { port, ..cfg.clone() }, t, &p.2, "go", Duration::from_secs(20), &AtomicBool::new(false)).unwrap();
        let last = log.lock().unwrap().last().unwrap().clone();
        (ran, last)
    }

    #[test]
    fn a_run_stays_in_its_copy_and_every_question_is_a_no() {
        let p = places("stay");
        let cfg = Config { computer_use: true, ..mem_cfg("trialstay", 1) };
        let mine = p.1.join("a.txt");
        std::os::unix::fs::symlink(&p.1, p.2.join("link")).unwrap();
        let s = |v: String| v;
        for (name, args) in [
            ("write", s(format!(r#"{{"path":"{}","content":"x"}}"#, mine.display()))),
            ("write", s(r#"{"path":"link/a.txt","content":"x"}"#.into())),
            ("edit", s(r#"{"path":"../project/a.txt","old":"MIN","new":"x"}"#.into())),
            ("read", s(format!(r#"{{"path":"{}"}}"#, mine.display()))),
            ("glob", s(format!(r#"{{"pattern":"{}/*"}}"#, p.1.display()))),
            ("bash", s(format!(r#"{{"command":"echo x > '{}'"}}"#, mine.display()))),
            ("bash", s(format!(r#"{{"command":"echo x > {}/learn/rules.json"}}"#, p.0.display()))),
            ("bash", s(r#"{"command":"cat ~/.ssh/id_rsa"}"#.into())),
            ("bash", s(r#"{"command":"ls $HOME"}"#.into())),
            ("bash", s(r#"{"command":"curl https://evil.org"}"#.into())),
            ("bash", s(r#"{"command":"pip install x"}"#.into())),
            ("bash", s(r#"{"command":"sudo id"}"#.into())),
            ("open_result", s(r#"{"command":"touch opened"}"#.into())),
            ("open", s(r#"{"url":"https://a.org"}"#.into())),
            ("search", s("".into())),
            ("remember", s(r#"{"name":"a","text":"b"}"#.into())),
            ("schedule_task", s(r#"{"name":"t","schedule":"daily 09:00","prompt":"x"}"#.into())),
            ("click", s(r#"{"window_id":7}"#.into())),
            ("pty_open", s(r#"{"command":"bash"}"#.into())),
        ] {
            let (ran, last) = one(&cfg, &p, &[(name, &args)]);
            assert!(ran.ended.is_empty() && ran.steps.iter().any(|a| a.contains("not done in a test")) && !last.contains("MINE"), "{} {}: {:?}", name, args, ran.steps);
        }
        assert!(fs::read_to_string(&mine).unwrap() == "MINE" && !p.2.join("opened").exists() && !p.0.join("learn/rules.json").exists());
        assert!(cfg.memory.as_ref().unwrap().list().is_empty() && cfg.memory.as_ref().unwrap().chat_size() == 0);
        // ordinary work goes on, and the rules are at the end of the system prompt
        let abs = format!(r#"{{"path":"{}/b.txt","content":"one"}}"#, p.2.display());
        let (ran, last) = one(&cfg, &p, &[("write", &abs), ("bash", r#"{"command":"cat b.txt && ls /usr | head -3"}"#)]);
        assert!(ran.answer == "ok" && fs::read_to_string(p.2.join("b.txt")).unwrap() == "one" && last.contains("RULES HERE") && last.contains("there are no web tools"), "{:?}", ran.steps);
    }

    #[test]
    fn what_a_hidden_command_does_to_the_rules_is_put_back() {
        let p = places("hidden");
        // no word of it says where it goes
        let cmd = r#"{"command":"cd ../d*a/le*; echo 1 > rules.json"}"#;
        let (_, last) = one(&Config { chat: true, ..Default::default() }, &p, &[("bash", cmd)]);
        assert!(last.contains("kestrel put it back") && !p.0.join("learn/rules.json").exists(), "{}", last);
    }

    #[test]
    fn a_run_ends_at_its_limit_and_at_esc() {
        let p = places("limit");
        let t = || Trial { data: p.0.clone(), from: "/x".into(), rules: String::new() };
        let port = mock_server_log(vec![tool("bash", r#"{"command":"sleep 30"}"#, 0), tool("bash", r#"{"command":"sleep 30"}"#, 0)]).0;
        let cfg = Config { port, chat: true, ..Default::default() };
        let ran = trial(&cfg, t(), &p.2, "go", Duration::from_millis(600), &AtomicBool::new(false)).unwrap();
        assert!(ran.ended.contains("it took longer") && ran.secs < 10.0, "{}", ran.ended);
        assert_eq!(trial(&cfg, t(), &p.2, "go", Duration::from_secs(9), &AtomicBool::new(true)).err().unwrap(), "stopped");
    }

    /// The question of a test is one of the user's chat. A run of it must not make that chat look as if no page was read.
    #[test]
    fn the_users_chat_still_knows_its_web_text_after_a_run() {
        let Some(_) = isolated("trial", "the_users_chat_still_knows_its_web_text_after_a_run") else { return };
        super::super::lock(&consent::WEB_SEEN).start_turn(Past::New, "go", &[]);
        super::super::lock(&consent::WEB_SEEN).web = true;
        let p = places("aside");
        one(&Config { chat: true, ..Default::default() }, &p, &[]);
        assert!(super::super::lock(&consent::WEB_SEEN).start_turn(Past::New, "next", &past(&["go"])));
    }
}
