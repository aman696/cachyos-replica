//! `/sure QUESTION`: the most reliable answer that this model can give, for a user who accepts to wait. kestrel, not the
//! prompt, picks a method and does the checks that decide: it runs the user's tests, compares numbers, looks up quotes.
//! At the end it says itself what was checked, what agreed and what is still unsure.
//!
//! - here: one `/sure` from its start to its end, with the best answer so far for Esc and the time limit
//! - `clock.rs`: the time limit, which stands still while a question to the user is open; `report.rs`: the three lines
//! - `looks.rs`: which commands a round may run that only answers
//! - `method.rs`: which method; `code.rs` with `copies.rs` and `project_tests.rs`, `maths.rs` with `numbers.rs`,
//!   `documents.rs` with `quotes.rs`, `writing.rs`, `others.rs`: the methods
//!
//! It runs inside of a normal laptop turn (`laptop.rs`), whose questions to the user all stay. Each round starts with the
//! same system prompt, tools and chat, so the engine reads only what is new.

mod clock;
mod code;
mod copies;
mod documents;
mod looks;
mod maths;
mod method;
mod numbers;
mod others;
mod project_tests;
mod quotes;
mod report;
#[cfg(test)]
mod tests;
mod writing;

pub use clock::Clock;

use super::chat::{run_chat, Tools};
use super::gate::own_words;
use super::{deep, laptop, stage, verify, Config, StageState, TurnEvent};
use crate::engine::ToolCall;
use crate::harness::{RouteDecision, Turn};
use crate::json::{self, Val};
use crate::think::Think;
use crate::{compact, sanitize};
use method::Method;
use report::Report;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::time::{Duration, Instant};

/// How the message begins. It stays in the chat like this.
pub const COMMAND: &str = "/sure ";
/// For all of it, without the time in which a question to the user is open.
const LIMIT: Duration = Duration::from_secs(240);
/// The line in the chat that says how it goes.
const STAGE: &str = "sure";

/// Tools that only look. The others are refused where a round has to answer a question: it can be asked several times, and
/// nothing may be done several times.
const LOOKS: &[&str] = &[
    "bash", "read", "glob", "grep", "symbols", "crop_image", "search", "open", "find", "links", "recall", "list_schedules", "list_windows", "focused_window", "get_app_state",
    crate::mcp::READ_OCR, crate::mcp::SEE,
];
const ONLY_LOOKS: &str = "Error: not run. This is /sure, which answers the question several times to compare, so no step may change anything. Say in your answer what the user could do.";

pub(super) fn is(prompt: &str) -> bool {
    prompt.starts_with(COMMAND)
}

/// A whole turn that begins with `/sure`.
pub(super) fn turn(cfg: &Config, prompt: &str, history: &[Turn], cancel: &AtomicBool, tx: &Sender<TurnEvent>) -> Result<(RouteDecision, String), String> {
    let clock = Clock::new(LIMIT);
    let cfg = Config { sure: Some(clock.clone()), ..cfg.clone() };
    let stop = AtomicBool::new(false);
    let (inner, events) = mpsc::channel();
    std::thread::scope(|sc| {
        let (stop, clock) = (&stop, &clock);
        sc.spawn(move || clock::relay(events, tx, cancel, stop, clock));
        let res = laptop::laptop_turn(&cfg, prompt, history, stop, &inner);
        drop(inner); // ends the relay
        res
    })
}

/// A call of a tool in a round, and what came back.
struct Step {
    name: String,
    args: String,
    result: String,
}

impl Step {
    fn worked(&self) -> bool {
        !self.result.starts_with("Error")
    }
}

/// What a round of the chat gave.
struct Round {
    text: String,
    steps: Vec<Step>,
}

struct Sure<'a, 'b> {
    /// With the same thinking in all rounds: it stands at the start of the prompt.
    cfg: Config,
    /// As it goes into the chat, with `/sure` and attached files.
    prompt: &'a str,
    /// The user's own words.
    question: String,
    history: Vec<Turn>,
    clock: &'a Clock,
    /// Esc or the time limit.
    stop: &'a AtomicBool,
    tx: &'a Sender<TurnEvent>,
    tools: &'a mut Tools<'b>,
    unread: &'a dyn Fn(&str) -> Vec<String>,
    mcp: &'a [Val],
    /// The best answer until now, for Esc and the time limit.
    best: Option<Report>,
}

/// In place of `run_chat` when the turn is a `/sure`.
#[allow(clippy::too_many_arguments)]
pub(super) fn run(cfg: &Config, clock: &Clock, prompt: &str, history: &[Turn], stop: &AtomicBool, tx: &Sender<TurnEvent>, tools: &mut Tools, unread: &dyn Fn(&str) -> Vec<String>, mcp: &[Val]) -> Result<(RouteDecision, String), String> {
    let question = own_words(cfg, prompt).strip_prefix(COMMAND).unwrap_or(prompt).trim().to_string();
    // the most thinking takes minutes for one round, and here the checks are to find the errors
    let think = match cfg.think.choose(&question, history, deep(cfg), true).0 {
        Think::High => Think::Normal,
        t => t,
    };
    let mut s = Sure { cfg: Config { think, ..cfg.clone() }, prompt, question, history: history.to_vec(), clock, stop, tx, tools, unread, mcp, best: None };
    let t0 = Instant::now();
    let res = s.work();
    let stopped = stop.load(Ordering::SeqCst);
    clock.finish(stop);
    let (report, state) = match (res, s.best.take()) {
        (Ok(r), _) => (r, StageState::Done),
        (Err(e), Some(best)) => {
            let why = if clock.esc() { "you stopped it".to_string() } else if stopped { format!("the {} minutes were over", LIMIT.as_secs() / 60) } else { report::line(&e) };
            (best.cut_short(&why), StageState::Stopped)
        }
        (Err(e), None) => {
            return Err(if stopped && !clock.esc() { format!("no answer within {} minutes. Ask for less at once, or without /sure", LIMIT.as_secs() / 60) } else { e });
        }
    };
    s.stage(&format!("sure: {} in {} s", if state == StageState::Done { "finished" } else { "ended early" }, t0.elapsed().as_secs()), state);
    let route = RouteDecision { route: "chat".into(), profile: "plain".into(), query: String::new(), needs_research: "none".into(), reason: "sure".into() };
    Ok((route, report.text()))
}

impl Sure<'_, '_> {
    fn work(&mut self) -> Result<Report, String> {
        let attached = own_words(&self.cfg, self.prompt).len() < self.prompt.len();
        let tests = project_tests::find(&self.question, &self.cfg.work_dir());
        let method = match method::by_rules(&self.question, attached, tests.is_some()) {
            Some(m) => m,
            None => {
                self.stage("sure: choosing how to check…", StageState::Running);
                match self.ask(method::ASK, &self.question, 900, Some(300)) {
                    Ok(reply) => method::from_reply(&reply),
                    Err(e) if self.stopped() => return Err(e),
                    Err(_) => Method::Others, // it fits every question
                }
            }
        };
        match (method, tests) {
            (Method::Code, Some(t)) => self.code(&t),
            (Method::Code | Method::Change, _) => self.change(),
            (Method::Maths, _) => self.maths(),
            (Method::Documents, _) => self.documents(),
            (Method::Writing, _) => self.writing(),
            (Method::Others, _) => self.others(None),
        }
    }

    fn stage(&self, label: &str, state: StageState) {
        stage(self.tx, STAGE, label, state);
    }

    fn working(&self, what: &str) {
        self.stage(&format!("sure: {}", what), StageState::Running);
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// The question once more in the chat as it was before, with an instruction at its end. Rounds know nothing of each
    /// other. Only tools that look may run.
    fn round(&mut self, remark: &str) -> Result<Round, String> {
        self.round_with(&format!("{} {}", looks::RULE, remark), |c| {
            if !LOOKS.contains(&c.name.as_str()) {
                return Err(ONLY_LOOKS);
            }
            let command = json::parse(&c.arguments).ok().filter(|_| c.name == "bash").and_then(|a| a.get_str("command").map(str::to_string));
            if command.is_some_and(|c| looks::changes(&c)) { Err(looks::REFUSED) } else { Ok(()) }
        })
    }

    fn round_with(&mut self, remark: &str, may: impl Fn(&ToolCall) -> Result<(), &'static str>) -> Result<Round, String> {
        let mut steps = Vec::new();
        let (prompt, tools) = (self.with_remark(remark), &mut *self.tools);
        let text = chat(&self.cfg, &prompt, &mut self.history, self.stop, self.tx, self.unread, self.mcp, &mut |c, more, cancel| {
            if let Err(why) = may(c) {
                return (format!("{}: only looking is allowed here ✗", sanitize::clean(&c.name)), why.into());
            }
            let out = tools(c, more, cancel);
            steps.push(Step { name: c.name.clone(), args: c.arguments.clone(), result: out.1.clone() });
            out
        })?;
        Ok(Round { text, steps })
    }

    fn with_remark(&self, remark: &str) -> String {
        format!("{}\n\n(kestrel: the user typed /sure: the answer must be right, and waiting is fine. {})", self.prompt, remark)
    }

    /// One call without the chat and without tools. `thinking`: at most so many tokens; None: none at all.
    fn ask(&self, system: &str, user: &str, max: u64, thinking: Option<u64>) -> Result<String, String> {
        verify::ask_alone(&self.cfg, system, user, max, thinking, self.clock.left(), self.stop)
    }

    /// A change of files without a test that could check it: a normal turn, and the end says so.
    fn change(&mut self) -> Result<Report, String> {
        self.working("no test command is known here, so this is a normal answer…");
        let r = self.round_with("No test command is known for this project. Do what the user asks, run what you can to check it, and say what you did not check.", |_| Ok(()))?;
        let ran = r.steps.iter().filter(|s| s.name == "bash" && s.worked()).count();
        Ok(Report::new(&r.text)
            .checked("nothing by kestrel: it knows no test command for this folder")
            .agreed("nothing was compared")
            .unsure(&format!("all of it; Qwen itself ran {} that worked. With \"tests: COMMAND\" in the question, kestrel lets the tests decide", report::count(ran, "command"))))
    }
}

/// `run_chat`, and a summary that it had to make is kept for the next round.
#[allow(clippy::too_many_arguments)]
fn chat(cfg: &Config, prompt: &str, history: &mut Vec<Turn>, stop: &AtomicBool, tx: &Sender<TurnEvent>, unread: &dyn Fn(&str) -> Vec<String>, mcp: &[Val], tools: &mut Tools) -> Result<String, String> {
    let (inner, events) = mpsc::channel();
    let (res, compacted) = std::thread::scope(|sc| {
        let pass = sc.spawn(move || {
            let mut compacted = Vec::new();
            for e in events {
                if let TurnEvent::Compacted { turns, summary } = &e {
                    compacted.push((*turns, summary.clone()));
                }
                let _ = tx.send(e);
            }
            compacted
        });
        let res = run_chat(cfg, prompt, history, stop, &inner, tools, unread, mcp, &[]);
        drop(inner);
        (res, pass.join().unwrap_or_default())
    });
    compacted.iter().for_each(|(turns, summary)| compact::apply(history, *turns, summary));
    res.map(|r| r.1)
}
