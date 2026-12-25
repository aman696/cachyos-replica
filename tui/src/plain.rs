//! Plain and pipe mode: one prompt or a line loop without the full screen, with approvals on the terminal.
// Write with `let _ = writeln!(…)`, not println!/eprintln!: those panic when the terminal is closed, and the release
// build then aborts before the clean-up of Qwen and the VMs.

use crate::engine::{self, Model};
use crate::harness::{RouteDecision, Turn};
use crate::model::{self, Switcher};
use crate::turn::{self, Config, ToolScope, TurnEvent};
use crate::ui::app::rules;
use crate::{compact, opener, sanitize};
use std::io::{self, IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Mutex};
use std::thread;

/// `kestrel PROMPT`: one answer. Returns the exit code.
pub fn run_prompt(cfg: &Config, stop: &'static AtomicBool) -> i32 {
    let p = cfg.prompt.join(" ");
    if let Err(e) = not_here(cfg, &p) {
        let _ = writeln!(io::stderr(), "kestrel: {}", e);
        return 1;
    }
    match plain_turn(cfg, &p, &mut Vec::new(), stop) {
        Ok(_) => {
            if !restricted(cfg) && io::stdin().is_terminal() && opener::OPENER.lock().unwrap().is_running() {
                let _ = write!(io::stderr(), "kestrel: what I opened is still running. Press Enter to stop it. ");
                let _ = read_line_or_stop(stop);
            }
            0
        }
        Err(e) => {
            let _ = writeln!(io::stderr(), "kestrel: {}", sanitize::clean(&e));
            1
        }
    }
}

/// With --tools other than full there may be nobody watching, and a program reads the answer.
fn restricted(cfg: &Config) -> bool {
    cfg.tools != ToolScope::Full
}

/// Prompts line by line from stdin, and `/model`. Returns the exit code.
pub fn run_lines<S: Switcher>(mut cfg: Config, engine: &Mutex<S>, stop: &'static AtomicBool) -> i32 {
    let _ = writeln!(io::stdout(), "kestrel plain mode (empty line or Ctrl-D to exit, /model to list or switch models).");
    let mut history = Vec::new();
    loop {
        let _ = write!(io::stdout(), "\nask> ");
        let _ = io::stdout().flush();
        let Some(line) = read_line_or_stop(stop) else { break };
        let trimmed = line.trim().to_string();
        if trimmed.is_empty() {
            break;
        }
        if let Some(name) = model_command(&trimmed) {
            let _ = match switch_model(&mut cfg, engine, name, &engine::find_model, &history, stop) {
                Ok(t) => writeln!(io::stdout(), "{}", sanitize::clean(&t)),
                Err(e) => writeln!(io::stderr(), "kestrel: {}", sanitize::clean(&e)),
            };
            continue;
        }
        if let Err(e) = not_here(&cfg, &trimmed) {
            let _ = writeln!(io::stderr(), "kestrel: {}", e);
            continue;
        }
        match plain_turn(&cfg, &trimmed, &mut history, stop) {
            Ok((_d, ans)) => {
                history.push(Turn {
                    user: trimmed,
                    assistant: ans,
                });
            }
            Err(e) => {
                let _ = writeln!(io::stderr(), "kestrel: {}", sanitize::clean(&e));
            }
        }
    }
    0
}

/// `/footprint` and `/learn` need a user who reads their questions. As a question to Qwen the line would be kept in the chat.
fn not_here(cfg: &Config, line: &str) -> Result<(), String> {
    match crate::footprint::command(line) {
        Some(_) => rules::footprint(&Config { plain: true, ..cfg.clone() }, false).map(drop),
        None if crate::learn::command(line).is_some() => rules::learn(&Config { plain: true, ..cfg.clone() }).map(drop),
        None => Ok(()),
    }
}

/// `/model` or `/model NAME`: the name, or nothing.
fn model_command(line: &str) -> Option<&str> {
    line.strip_prefix("/model").filter(|r| r.is_empty() || r.starts_with(char::is_whitespace)).map(str::trim)
}

/// Without a name: the list. `stop` ends kestrel, so it ends the switch and also the way back to the old model.
fn switch_model<S: Switcher>(
    cfg: &mut Config,
    engine: &Mutex<S>,
    name: &str,
    find: &dyn Fn(&str) -> Result<Model, String>,
    history: &[Turn],
    stop: &AtomicBool,
) -> Result<String, String> {
    if name.is_empty() {
        let running = (!cfg.no_model).then_some(&cfg.engine);
        return Ok(format!("{}\nSwitch: /model NAME", model::list(&engine::models(), &engine::skipped_models(), running)));
    }
    let want = find(name)?;
    model::check_mode(cfg, &want)?;
    let _ = writeln!(io::stderr(), "● Switching to {}", sanitize::clean(&want.name));
    let (t0, cancel, low_ram) = (std::time::Instant::now(), AtomicBool::new(false), cfg.low_ram);
    let done = thread::scope(|sc| {
        let worker = sc.spawn(|| {
            model::switch(engine, want, low_ram, &cancel, &mut |s| {
                let _ = writeln!(io::stderr(), "  ⎿ {}", sanitize::clean(s));
            })
        });
        while !worker.is_finished() {
            if stop.load(Ordering::SeqCst) {
                cancel.store(true, Ordering::SeqCst); // again and again: the engine sets it back
            }
            thread::sleep(std::time::Duration::from_millis(50));
        }
        worker.join().unwrap_or_else(|e| std::panic::resume_unwind(e))
    });
    model::take_over(cfg, history, &done).map(|t| format!("{} ({}s)", t, t0.elapsed().as_secs()))
}

/// Plain/pipe mode: stages and thinking to `err`, answer tokens to `out` as they arrive. `final_only`: `out` gets nothing
/// but the finished answer, because tokens can also be a draft that is taken back or remarks between tool calls.
fn print_events(
    rx: mpsc::Receiver<TurnEvent>,
    out: &mut dyn Write,
    err: &mut dyn Write,
    confirm: &mut dyn FnMut(&str) -> bool,
    history: &mut Vec<Turn>,
    final_only: bool,
) -> Result<(RouteDecision, String), String> {
    use turn::StageState;
    let mut think_t0: Option<std::time::Instant> = None;
    let mut last_label = String::new();
    let mut wrote_tokens = false;
    let end_thinking = |err: &mut dyn Write, t0: &mut Option<std::time::Instant>| {
        if let Some(t) = t0.take() {
            let _ = writeln!(err, "✻ Thinking… done ({:.0}s)", t.elapsed().as_secs_f64());
        }
    };
    for ev in rx {
        match ev {
            TurnEvent::Stage { label, state, .. } => {
                end_thinking(err, &mut think_t0);
                let mark = match state {
                    StageState::Running => "●",
                    StageState::Done => "✓",
                    StageState::Failed => "✗",
                    StageState::Stopped => "■",
                };
                let line = format!("{} {}", mark, sanitize::clean(&label));
                if line != last_label {
                    let _ = writeln!(err, "{}", line);
                    last_label = line;
                }
            }
            TurnEvent::Activity(a) => {
                end_thinking(err, &mut think_t0);
                let _ = writeln!(err, "  ⎿ {}", sanitize::clean(&a));
            }
            TurnEvent::Log(l) => {
                let _ = writeln!(err, "  ⎿ {}", sanitize::clean(&l).replace('\n', " "));
            }
            TurnEvent::Thinking(_) => {
                if think_t0.is_none() {
                    think_t0 = Some(std::time::Instant::now());
                }
            }
            TurnEvent::Token(t) => {
                end_thinking(err, &mut think_t0);
                if !final_only {
                    let _ = out.write_all(sanitize::clean(&t).as_bytes());
                    let _ = out.flush();
                    wrote_tokens = true;
                }
            }
            TurnEvent::Usage { .. } | TurnEvent::Loading(_) | TurnEvent::Note(_) | TurnEvent::Idle | TurnEvent::Files(_) | TurnEvent::Diff(_) | TurnEvent::Attached(_) | TurnEvent::Pages(_) => {}
            TurnEvent::Retract if final_only => {} // nothing of it was printed
            TurnEvent::Retract => {
                let _ = writeln!(out, "\n\n[kestrel: ignore the text above, it did not pass a check (unread sources, a broken tool call, changed code that was not run, or an error in it)]\n");
            }
            TurnEvent::Dropped { results, tokens } => {
                end_thinking(err, &mut think_t0);
                let _ = writeln!(err, "  ⎿ {}", turn::dropped(results, tokens));
            }
            TurnEvent::Compacted { turns, summary } => compact::apply(history, turns, &summary),
            TurnEvent::Unfinished(t) => history.push(t),
            TurnEvent::Confirm(summary, reply) => {
                let _ = reply.send(confirm(&summary));
            }
            TurnEvent::Finished { route, answer } => {
                end_thinking(err, &mut think_t0);
                if !wrote_tokens {
                    let _ = out.write_all(sanitize::clean(&answer).as_bytes());
                }
                let written = out.write_all(b"\n").and_then(|_| out.flush());
                if let (true, Err(e)) = (final_only, written) {
                    return Err(format!("the answer could not be written: {}", e)); // half an answer must not count as one
                }
                return Ok((route, answer));
            }
            TurnEvent::Error(e) => {
                end_thinking(err, &mut think_t0);
                if wrote_tokens {
                    let _ = out.write_all(b"\n");
                }
                return Err(e);
            }
        }
    }
    Err("turn ended without a result".into())
}

/// Run one turn on a worker thread and print it in plain mode. `stop` (Ctrl-C, SIGTERM, SIGHUP) cancels the turn, so
/// its commands and scout VM are stopped and main still cleans up.
fn plain_turn(cfg: &Config, prompt: &str, history: &mut Vec<Turn>, stop: &'static AtomicBool) -> Result<(RouteDecision, String), String> {
    if prompt.split_whitespace().next() == Some("/goal") {
        return Err("/goal works on the full screen and in kestrel gui only, where you see its rounds and can stop them.".into());
    }
    if prompt.split_whitespace().next().is_some_and(|w| ["/skill", "/skills", "/pack"].contains(&w)) {
        return Err("skills and packs are chosen on the full screen and in kestrel gui only. Skills that are on work here, too.".into());
    }
    if prompt.split_whitespace().next().is_some_and(|w| w.eq_ignore_ascii_case("/sure")) {
        rules::sure(&Config { plain: true, ..cfg.clone() })?;
    }
    let (tx, rx) = mpsc::channel();
    let before = history.clone();
    let (cancel, done) = (AtomicBool::new(false), AtomicBool::new(false));
    thread::scope(|sc| {
        let (c, d) = (&cancel, &done);
        sc.spawn(move || {
            if let (Some(n), false) = (crate::engine::battery_note(), cfg!(test)) {
                let _ = tx.send(TurnEvent::Activity(n.into()));
            }
            turn::execute_turn(cfg, prompt, &before, c, &tx);
            d.store(true, Ordering::SeqCst);
        });
        sc.spawn(move || {
            while !d.load(Ordering::SeqCst) {
                if stop.load(Ordering::SeqCst) {
                    c.store(true, Ordering::SeqCst);
                    break;
                }
                thread::sleep(std::time::Duration::from_millis(50));
            }
        });
        print_events(rx, &mut io::stdout(), &mut io::stderr(), &mut |s| confirm(cfg, s, stop), history, restricted(cfg))
    })
}

/// One line from stdin; None at end of input or when `stop` is set (a blocked read does not notice signals itself).
fn read_line_or_stop(stop: &'static AtomicBool) -> Option<String> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut line = String::new();
        let got = matches!(io::stdin().read_line(&mut line), Ok(n) if n > 0);
        let _ = tx.send(got.then_some(line));
    });
    loop {
        if stop.load(Ordering::SeqCst) {
            return None;
        }
        match rx.recv_timeout(std::time::Duration::from_millis(100)) {
            Ok(l) => return l,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => return None,
        }
    }
}

fn confirm_prompt_text(summary: &str) -> String {
    format!("\n{}\nApprove? [y/N]: ", sanitize::clean(summary))
}

/// A restricted run never asks: the answer is no.
fn confirm(cfg: &Config, summary: &str, stop: &'static AtomicBool) -> bool {
    if restricted(cfg) {
        let _ = writeln!(io::stderr(), "  ⎿ declined, because this run may not ask: {}", sanitize::clean(summary).replace('\n', " "));
        return false;
    }
    if crate::agent::inside::is_inside() {
        let _ = writeln!(io::stderr(), "  ⎿ declined. {}", crate::agent::inside::WHY);
        return false;
    }
    cli_confirm(summary, stop)
}

fn cli_confirm(summary: &str, stop: &'static AtomicBool) -> bool {
    let _ = write!(io::stderr(), "{}", confirm_prompt_text(summary));
    let _ = io::stderr().flush();
    let Some(line) = read_line_or_stop(stop) else { return false };
    matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testutil::{find, Fake};

    #[test]
    fn plain_mode_has_no_sure() {
        static STOP: AtomicBool = AtomicBool::new(false);
        for p in ["/sure what is 2+2?", "/Sure x"] {
            assert!(plain_turn(&Config { chat: true, port: 1, ..Default::default() }, p, &mut Vec::new(), &STOP).unwrap_err().contains("/sure works"));
        }
    }

    #[test]
    fn plain_mode_has_no_goals() {
        static STOP: AtomicBool = AtomicBool::new(false);
        assert!(plain_turn(&Config::default(), "/goal make it", &mut Vec::new(), &STOP).unwrap_err().contains("/goal works"));
    }

    #[test]
    fn a_footprint_never_runs_or_goes_to_qwen_here() {
        let mem = Some(crate::memory::Memory::open(std::env::temp_dir().join("kestrel-plain-footprint")));
        let cfg = Config { chat: true, memory: mem, prompt: vec!["/footprint".into(), "janex".into()], port: 1, ..Default::default() };
        assert!(not_here(&cfg, "/OSINT janex").is_err_and(|e| e.contains("not in plain mode")) && not_here(&cfg, "/footprints").is_ok());
        assert!(not_here(&cfg, "/learn try x").is_err_and(|e| e.contains("not in plain mode")) && not_here(&cfg, "/learning").is_ok());
        static STOP: AtomicBool = AtomicBool::new(false);
        assert_eq!(run_prompt(&cfg, &STOP), 1);
    }

    #[test]
    fn plain_mode_compacts_its_history() {
        let mut h: Vec<Turn> = (0..5).map(|i| Turn { user: format!("q{}", i), assistant: "a".into() }).collect();
        let (tx, rx) = mpsc::channel();
        tx.send(TurnEvent::Compacted { turns: 3, summary: "SUM".into() }).unwrap();
        tx.send(TurnEvent::Error("later problem".into())).unwrap();
        assert!(print_events(rx, &mut Vec::new(), &mut Vec::new(), &mut |_| false, &mut h, false).is_err());
        assert_eq!((h.len(), h[0].assistant.as_str(), h[1].user.as_str()), (3, "SUM", "q3"));
    }

    #[test]
    fn plain_mode_says_that_old_output_was_left_out() {
        let (tx, rx) = mpsc::channel();
        tx.send(TurnEvent::Dropped { results: 12, tokens: 23_456 }).unwrap();
        tx.send(TurnEvent::Error("end".into())).unwrap();
        let mut err = Vec::new();
        assert!(print_events(rx, &mut Vec::new(), &mut err, &mut |_| false, &mut Vec::new(), false).is_err());
        assert_eq!(String::from_utf8(err).unwrap(), "  ⎿ Context was getting full: 12 old tool results left out, about 23400 tokens. Qwen can look again.\n");
    }

    #[test]
    fn plain_mode_prints_tokens_incrementally() {
        use turn::StageState;
        let (tx, rx) = mpsc::channel();
        tx.send(TurnEvent::Stage { id: "route", label: "Routing → direct · plain".into(), state: StageState::Done }).unwrap();
        tx.send(TurnEvent::Thinking("hmm".into())).unwrap();
        tx.send(TurnEvent::Token("A".into())).unwrap();
        tx.send(TurnEvent::Token("B".into())).unwrap();
        let dec = RouteDecision { route: "direct".into(), profile: "plain".into(), query: String::new(), needs_research: "none".into(), reason: String::new() };
        tx.send(TurnEvent::Finished { route: dec, answer: "AB".into() }).unwrap();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let res = print_events(rx, &mut out, &mut err, &mut |_| false, &mut Vec::new(), false);
        assert_eq!(res.unwrap().1, "AB");
        assert_eq!(String::from_utf8(out).unwrap(), "AB\n");
        let e = String::from_utf8(err).unwrap();
        assert!(e.contains("✓ Routing"), "{}", e);
        assert!(e.contains("✻ Thinking… done"), "{}", e);
    }

    /// The stdout, stderr and result of a restricted run in which the model says these things.
    fn restricted_run(events: Vec<TurnEvent>) -> (String, String, Result<String, String>) {
        let (tx, rx) = mpsc::channel();
        events.into_iter().for_each(|e| tx.send(e).unwrap());
        drop(tx);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let res = print_events(rx, &mut out, &mut err, &mut |_| false, &mut Vec::new(), true);
        (String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap(), res.map(|r| r.1))
    }

    #[test]
    fn a_restricted_run_prints_only_the_final_answer() {
        let dec = RouteDecision { route: "chat".into(), profile: "plain".into(), query: String::new(), needs_research: "none".into(), reason: String::new() };
        let drafts = || {
            vec![
                TurnEvent::Token("Let me look.".into()),
                TurnEvent::Activity("⌕ search \"x\"".into()),
                TurnEvent::Token("DRAFT".into()),
                TurnEvent::Retract,
                TurnEvent::Token("Good".into()),
            ]
        };
        let mut good = drafts();
        good.push(TurnEvent::Finished { route: dec, answer: "Good\x1b[2J answer".into() });
        let (out, err, res) = restricted_run(good);
        assert_eq!(out, sanitize::clean("Good\x1b[2J answer") + "\n");
        assert!(err.contains("⌕ search") && !err.contains("DRAFT") && res.is_ok(), "{}", err);
        let mut bad = drafts();
        bad.push(TurnEvent::Error("engine gone".into()));
        let (out, _, res) = restricted_run(bad);
        assert_eq!((out.as_str(), res), ("", Err("engine gone".into())));
        assert!(restricted_run(drafts()).2.is_err(), "ended without a result");
    }

    #[test]
    fn a_lost_answer_is_a_failure() {
        struct Closed;
        impl Write for Closed {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let (tx, rx) = mpsc::channel();
        let dec = RouteDecision { route: "chat".into(), profile: "plain".into(), query: String::new(), needs_research: "none".into(), reason: String::new() };
        tx.send(TurnEvent::Finished { route: dec, answer: "A".into() }).unwrap();
        assert!(print_events(rx, &mut Closed, &mut Vec::new(), &mut |_| false, &mut Vec::new(), true).is_err());
    }

    #[test]
    fn a_restricted_run_never_asks_and_fails_with_an_exit_code() {
        static NEVER: AtomicBool = AtomicBool::new(false);
        for tools in [ToolScope::Readonly, ToolScope::Web, ToolScope::None] {
            // cli_confirm would read the stdin of the test here
            assert!(!confirm(&Config { chat: true, tools, ..Default::default() }, "run it?", &NEVER));
            let cfg = Config { chat: true, tools, no_model: true, port: 1, prompt: vec!["q".into()], ..Default::default() };
            assert_eq!(run_prompt(&cfg, &NEVER), 1);
        }
    }

    #[test]
    fn plain_turn_stops_on_signal_flag() {
        static STOP: AtomicBool = AtomicBool::new(false);
        let call = r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","type":"function","function":{"name":"bash","arguments":"{\"command\":\"sleep 47.PID\"}"}}]}}]}"#.replace("PID", &std::process::id().to_string()); // no other test run may have the same
        let port = engine::testutil::mock_server(vec![vec![(format!("{}\n\n", call), 0), ("data: [DONE]\n\n".into(), 0)]]);
        let cfg = Config { port, model: "m".into(), chat: true, ..Default::default() };
        thread::spawn(|| {
            thread::sleep(std::time::Duration::from_millis(800));
            STOP.store(true, Ordering::SeqCst);
        });
        let t = std::time::Instant::now();
        assert_eq!(plain_turn(&cfg, "go", &mut Vec::new(), &STOP).unwrap_err(), "stopped");
        assert!(t.elapsed() < std::time::Duration::from_secs(8));
        let left = std::process::Command::new("pgrep").args(["-f", &format!("^sleep 47.{}$", std::process::id())]).output().unwrap();
        assert!(left.stdout.is_empty(), "the command is still running");
        assert!(read_line_or_stop(&STOP).is_none());
    }

    #[test]
    fn model_command_in_plain_mode() {
        assert_eq!([model_command("/model"), model_command("/model  miro "), model_command("/models"), model_command("model x")], [Some(""), Some("miro"), None, None]);
        let engine = Mutex::new(Fake::new("qwen"));
        let mut cfg = Config { chat: true, ..Default::default() };
        let never = AtomicBool::new(false);
        let go = |cfg: &mut Config, name: &str| switch_model(cfg, &engine, name, &find, &[], &never);
        assert!(go(&mut cfg, "").unwrap().contains("* qwen "));
        assert!(go(&mut cfg, "miro").unwrap().contains("now miro"));
        assert_eq!((cfg.model.as_str(), cfg.compact_at), ("id-miro", 45_000));
        assert!(go(&mut cfg, "nope").unwrap_err().contains("no model"));
        cfg.chat = false;
        assert!(go(&mut cfg, "miro").unwrap_err().contains("laptop mode only"));
        assert_eq!(*engine.lock().unwrap().log.lock().unwrap(), ["miro"], "refused ones do not reach the engine");
    }

    #[test]
    fn stopping_plain_mode_ends_a_switch_and_the_way_back() {
        let engine = Mutex::new(Fake { slow: vec!["miro", "qwen"], ..Fake::new("qwen") });
        let mut cfg = Config { chat: true, ..Default::default() };
        let e = switch_model(&mut cfg, &engine, "miro", &find, &[], &AtomicBool::new(true)).unwrap_err();
        assert!(e.contains("No model is running") && cfg.no_model, "{}", e);
        assert_eq!(*engine.lock().unwrap().log.lock().unwrap(), ["miro", "qwen"]);
    }

    #[test]
    fn confirm_prompt_is_sanitized() {
        let t = confirm_prompt_text("Top sites: evil\x1b]0;pwned\x07.com");
        assert!(!t.contains('\x1b') && t.contains("evil.com") && t.contains("Approve? [y/N]"), "{:?}", t);
    }
}
