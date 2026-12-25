//! `/goal`: an objective that Qwen works on in rounds until it is reached. Here is only its state: the checklist, which
//! changes of it are allowed, and after each round whether the next one may start. No screen, no engine, no files.
//!
//! A round is a normal turn, with the same questions to the user. `ui/app/goal.rs` has the commands, `ui/work.rs` starts the
//! rounds one after the other, and `turn/goal.rs` is what a turn has to do with it. Here `texts.rs` is what Qwen and the
//! user read, and `saved.rs` the JSON for the page and the chat file.

mod saved;
#[cfg(test)]
mod tests;
mod texts;

pub use texts::tool_def;

use crate::json::{self, Val};
use crate::sanitize;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The tool that changes the checklist. No MCP server can have this name: theirs contain a `_`.
pub const TOOL: &str = "checklist";
/// How the message that starts a goal begins. It stays in the chat like this.
pub const COMMAND: &str = "/goal ";
/// The prompt of a round that kestrel starts. The chat keeps only this; the checklist stands behind it in the newest prompt
/// and nowhere else.
pub const GO_ON: &str = "Continue the goal. (kestrel)";

const ROUNDS: usize = 25;
const MOST_ROUNDS: usize = 200;
const STEPS_MAX: usize = 20;
/// Characters of a step, a check and a note: they stand in every prompt.
const LINE_MAX: usize = 300;
const OBJECTIVE_MAX: usize = 4000;
/// Rounds in a row without progress: then the goal pauses.
const STUCK_MAX: u32 = 2;
const FAILED: &str = "The round failed: ";
/// Words of a proof that proves nothing, in small letters.
const UNSURE: [&str; 22] = [
    "not sure", "unsure", "uncertain", "not certain", "unverified", "not verified", "need to verify", "needs to be verified", "not tested", "untested", "not checked", "did not test",
    "could not test", "not proven", "not provably", "not guaranteed", "probably", "presumably", "should work", "should be fine", "i assume", "i think",
];
const AGAIN: &str = "The same call failed again in the same way.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// There is no checklist yet.
    Planning,
    Running,
    Paused,
    Done,
    Stopped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepState {
    Pending,
    InProgress,
    Done,
    Blocked,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub text: String,
    /// How to see that it is done.
    pub check: String,
    pub state: StepState,
    /// What was seen, or why it is blocked.
    pub note: String,
}

/// How a call of another tool ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// With a hash of its result.
    Worked(u64),
    Failed(u64),
    /// The user said no.
    Refused,
}

/// What happened in the present round.
#[derive(Clone, Debug, Default)]
struct Round {
    /// A message of the user started it.
    by_user: bool,
    /// It looks at the real result once more.
    check: bool,
    /// Calls that worked.
    worked: usize,
    /// One of them was not seen before, or gave something else.
    news: bool,
    /// Calls that failed and did not work later, with their results.
    failed: HashMap<u64, u64>,
    /// The checklist was changed; a step was finished; there is a new plan.
    changed: bool,
    finished: bool,
    planned: bool,
    /// What Qwen needs from the user.
    needs: Option<String>,
    /// Qwen wanted again what the user had refused.
    refused: bool,
    /// The objective is reached, says the check.
    reached: bool,
}

#[derive(Clone, Debug)]
pub struct Goal {
    objective: String,
    state: State,
    /// Why it is paused or stopped.
    why: String,
    steps: Vec<Step>,
    /// Rounds of the budget that have begun, and the budget.
    round: usize,
    max: usize,
    /// All steps are done: the next round is the check.
    checking: bool,
    /// `/goal pause` while Qwen works.
    pause_wanted: bool,
    now: Round,
    failed_before: HashMap<u64, u64>,
    /// Calls that worked, with their results.
    seen: HashSet<(u64, u64)>,
    refused: HashSet<u64>,
    /// Rounds in a row without progress.
    stuck: u32,
    /// The plan was changed and nothing was reached since then.
    replanned: bool,
    /// The user has not been told yet that it ended or pauses.
    untold: bool,
}

/// The goal of a chat, for the screen and for the thread of the turn.
#[derive(Clone)]
pub struct Shared(Arc<Mutex<Goal>>);

impl Shared {
    pub fn new(g: Goal) -> Self {
        Shared(Arc::new(Mutex::new(g)))
    }
    /// Locked only for a moment: the screen draws from it.
    pub fn get(&self) -> MutexGuard<'_, Goal> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What the user wants of a goal.
#[derive(Debug, PartialEq)]
pub enum Order<'a> {
    Status,
    Pause,
    Resume,
    Cancel,
    New(&'a str),
}

pub fn order(arg: &str) -> Order<'_> {
    match arg.trim().to_ascii_lowercase().as_str() {
        "" | "status" => Order::Status,
        "pause" => Order::Pause,
        "resume" => Order::Resume,
        "cancel" => Order::Cancel,
        _ => Order::New(arg.trim()),
    }
}

/// KESTREL_GOAL_MAX_STEPS: the rounds of a goal, and a remark if the value makes no sense.
pub fn budget(v: Option<&str>) -> (usize, Option<String>) {
    let Some(v) = v.map(str::trim).filter(|v| !v.is_empty()) else { return (ROUNDS, None) };
    match v.parse() {
        Ok(n) if (1..=MOST_ROUNDS).contains(&n) => (n, None),
        _ => (ROUNDS, Some(format!("KESTREL_GOAL_MAX_STEPS must be a number from 1 to {}, so this goal gets {} rounds.", MOST_ROUNDS, ROUNDS))),
    }
}

/// The word of this proof that says it is none.
fn doubt(proof: &str) -> Option<&'static str> {
    let low = proof.to_lowercase().replace('’', "'");
    UNSURE.into_iter().find(|w| crate::think::has(&low, &[w]))
}

/// One line without control characters, not longer than a step may be.
fn line(s: Option<&str>) -> String {
    let s = sanitize::clean(s.unwrap_or("")).split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= LINE_MAX { s } else { s.chars().take(LINE_MAX - 1).chain(['…']).collect() }
}

impl Goal {
    pub fn new(objective: &str, max: usize) -> Result<Goal, String> {
        let objective = sanitize::clean(objective).trim().to_string();
        if objective.is_empty() {
            return Err("What is the goal? /goal OBJECTIVE".into());
        }
        if objective.chars().count() > OBJECTIVE_MAX {
            return Err(format!("A goal can have at most {} characters. Put the details into a file and name it with @.", OBJECTIVE_MAX));
        }
        Ok(Goal {
            objective,
            state: State::Planning,
            why: String::new(),
            steps: Vec::new(),
            round: 0,
            max,
            checking: false,
            pause_wanted: false,
            now: Round::default(),
            failed_before: HashMap::new(),
            seen: HashSet::new(),
            refused: HashSet::new(),
            stuck: 0,
            replanned: false,
            untold: false,
        })
    }

    pub fn objective(&self) -> &str {
        &self.objective
    }

    /// A round runs, or the next one is about to start.
    pub fn active(&self) -> bool {
        matches!(self.state, State::Planning | State::Running)
    }

    /// Neither reached nor cancelled.
    pub fn open(&self) -> bool {
        self.active() || self.state == State::Paused
    }

    fn all_done(&self) -> bool {
        !self.steps.is_empty() && self.steps.iter().all(|s| s.state == StepState::Done)
    }

    // --- by the user ---

    /// `by_user`: a message of the user starts this round. It can change what was planned or refused.
    pub fn begin_round(&mut self, by_user: bool) {
        self.round += 1;
        if by_user {
            self.checking = false;
            self.forgive();
        }
        self.now = Round { by_user, check: self.checking, ..Default::default() };
    }

    fn forgive(&mut self) {
        self.stuck = 0;
        self.refused.clear();
        self.failed_before.clear();
    }

    /// Nothing more starts. The present round, if there is one, may still end.
    pub fn pause_later(&mut self) {
        self.pause_wanted = self.active();
    }

    /// Takes `pause_later` back. False: nothing was to be taken back.
    pub fn go_on_after_all(&mut self) -> bool {
        std::mem::take(&mut self.pause_wanted)
    }

    pub fn pause(&mut self, why: &str) {
        if self.active() {
            self.end(State::Paused, why);
        }
    }

    /// The turn of a round ended with an error.
    pub fn round_failed(&mut self, error: &str) {
        self.pause(&format!("{}{}", FAILED, error));
    }

    /// Why it pauses, if Qwen or its round failed: not after a wish or a no of the user.
    pub fn failed(&self) -> Option<String> {
        let own = self.state == State::Paused && (self.why.starts_with(FAILED) || self.why == AGAIN || self.stuck >= STUCK_MAX);
        own.then(|| self.why.clone())
    }

    pub fn cancel(&mut self) {
        if self.open() {
            self.end(State::Stopped, "You cancelled it.");
        }
    }

    fn end(&mut self, state: State, why: &str) {
        (self.state, self.why) = (state, line(Some(why)));
        (self.pause_wanted, self.untold) = (false, true);
    }

    /// `max`: the budget, if the old one is used up.
    pub fn resume(&mut self, max: usize) -> Result<(), String> {
        if self.state != State::Paused {
            return Err("There is no paused goal in this chat.".into());
        }
        self.state = if self.steps.is_empty() { State::Planning } else { State::Running };
        (self.why, self.untold) = (String::new(), false);
        self.forgive();
        if self.round >= self.max {
            (self.round, self.max) = (0, max);
        }
        Ok(())
    }

    /// The round ended with an answer: is the goal over, does it pause, or goes it on? `waiting`: a message of the user
    /// comes next. It can be the answer to what stopped Qwen, so then only an empty budget or the user pauses.
    pub fn round_over(&mut self, waiting: bool) {
        if !self.active() {
            return;
        }
        let now = std::mem::take(&mut self.now);
        let again = !now.changed && now.failed.iter().any(|(call, result)| self.failed_before.get(call) == Some(result));
        let work = now.finished || (now.news && !again);
        let moved = if self.steps.is_empty() || now.check { now.planned } else { work || (now.planned && !self.replanned) };
        self.replanned = if now.finished { false } else { now.planned || (self.replanned && !work) };
        self.stuck = if moved || waiting { 0 } else { self.stuck + 1 };
        self.failed_before = now.failed;
        if now.reached {
            return self.end(State::Done, "");
        }
        if self.pause_wanted {
            return self.pause("You paused it.");
        }
        let blocked = !self.steps.is_empty() && self.steps.iter().all(|s| matches!(s.state, StepState::Done | StepState::Blocked)) && !self.all_done();
        let why = match now.needs {
            _ if waiting => None,
            _ if now.refused => Some("Qwen wanted again what you had refused. Tell it how to go on without it.".into()),
            Some(what) => Some(format!("Qwen needs you: {}", what)),
            None if again => Some(AGAIN.into()),
            None if self.stuck >= STUCK_MAX => Some(self.stuck_text(now.check)),
            None if blocked => Some(self.blocked_text()),
            None => None,
        };
        if let Some(why) = why {
            return self.pause(&why);
        }
        if self.round >= self.max {
            return self.pause(&format!("All {} rounds are used up. /goal resume gives it new ones.", self.max));
        }
        self.checking = self.all_done();
    }

    /// The text for the user after it ended or paused, once.
    pub fn news(&mut self) -> Option<String> {
        std::mem::take(&mut self.untold).then(|| self.end_text())
    }

    // --- by Qwen ---

    /// Another tool was called.
    pub fn note(&mut self, call: u64, end: Outcome) {
        match end {
            Outcome::Worked(result) => {
                self.now.worked += 1;
                self.now.failed.remove(&call);
                self.now.news |= self.seen.insert((call, result));
            }
            Outcome::Failed(result) => {
                self.now.failed.insert(call, result);
            }
            Outcome::Refused => {
                self.refused.insert(call);
            }
        }
    }

    /// Did the user say no to this very call in the goal? Then it must not run and is not asked again.
    pub fn refuses(&mut self, call: u64) -> bool {
        let no = self.active() && self.refused.contains(&call);
        self.now.refused |= no;
        no
    }

    /// One call of the tool: the line for the screen and the result for Qwen. Err: nothing has changed.
    pub fn update(&mut self, args: &str) -> Result<(String, String), String> {
        if !self.active() {
            return Err("no goal is running now: the user paused it, or it is over. Only the user can start it again".into());
        }
        let args = json::parse(args).map_err(|_| "the call is not valid JSON")?;
        if args.get("objective").is_some() {
            return Err("the objective is the user's and cannot be changed".into());
        }
        let note = line(args.get_str("note"));
        match args.get_str("action") {
            Some("plan") => self.plan(&args),
            Some("step") => self.set_step(&args, note),
            Some("finished") => self.reached(&args, note),
            Some("need_user") if note.is_empty() => Err("say in note what you need from the user".into()),
            Some("need_user") => {
                self.now.needs = Some(note);
                Ok(("◎ goal: Qwen needs you".into(), "The goal pauses when this round ends. End it now, and ask the user in your answer.".into()))
            }
            _ => Err("\"action\" must be plan, step, finished or need_user".into()),
        }
    }

    /// The steps that are not done are replaced; the finished ones stay.
    fn plan(&mut self, args: &Val) -> Result<(String, String), String> {
        // Qwen sometimes sends a list as text
        let list = args.get("steps").and_then(|s| s.as_str().map_or_else(|| Some(s.clone()), |t| json::parse(t).ok()));
        let list = list.as_ref().and_then(Val::as_arr).filter(|l| !l.is_empty()).ok_or("steps must be a list with at least one step")?;
        let done: Vec<Step> = self.steps.iter().filter(|s| s.state == StepState::Done).cloned().collect();
        let mut new = Vec::new();
        for s in list {
            let (text, check) = (line(s.get_str("text")), line(s.get_str("check")));
            if text.is_empty() || check.is_empty() {
                return Err("every step needs a text and a check that shows for real that it is done".into());
            }
            if !done.iter().any(|d| d.text == text) {
                new.push(Step { text, check, state: StepState::Pending, note: String::new() });
            }
        }
        if new.is_empty() {
            return Err("all these steps are done already".into());
        }
        if done.len() + new.len() > STEPS_MAX {
            return Err(format!("a checklist has at most {} steps, the finished ones included; make them larger", STEPS_MAX));
        }
        let (kept, count) = (done.len(), new.len());
        new[0].state = StepState::InProgress;
        self.steps = done.into_iter().chain(new).collect();
        (self.state, self.checking) = (State::Running, false);
        (self.now.changed, self.now.planned, self.now.reached) = (true, true, false);
        let label = if kept > 0 { format!("◎ goal: new plan, {} done and {} to do", kept, count) } else { format!("◎ goal: plan with {} step{}", count, if count == 1 { "" } else { "s" }) };
        Ok((label, format!("The checklist is now:\n{}Step {} is in progress: start with it now.", self.list(), kept + 1)))
    }

    fn set_step(&mut self, args: &Val, note: String) -> Result<(String, String), String> {
        if self.steps.is_empty() {
            return Err("there is no checklist yet: send action plan first".into());
        }
        let n = args.get("step").and_then(|v| v.as_u64().or_else(|| v.as_str()?.trim().parse().ok())).unwrap_or(0) as usize;
        let i = n.checked_sub(1).filter(|i| *i < self.steps.len()).ok_or(format!("step must be a number from 1 to {}", self.steps.len()))?;
        let state = args.get_str("state").and_then(StepState::parse).ok_or("state must be pending, in_progress, done or blocked")?;
        if self.steps[i].state == StepState::Done {
            return Err(format!("step {} is done and stays done. If something is missing after all, add a step with action plan", n));
        }
        match state {
            StepState::InProgress => {
                if let Some(o) = self.steps.iter().position(|s| s.state == StepState::InProgress).filter(|o| *o != i) {
                    return Err(format!("step {} is in progress, and only one can be: first set it to done, blocked or pending", o + 1));
                }
            }
            StepState::Done if note.is_empty() => return Err("done needs a note: what did you see that proves it?".into()),
            StepState::Done if self.now.worked == 0 => {
                return Err(format!("no tool call of this round has worked, so nothing proves it. First do its check: {}", self.steps[i].check));
            }
            StepState::Done if doubt(&note).is_some() => {
                return Err(format!("the note says \"{}\", so the step is not done yet. First make sure: {}", doubt(&note).unwrap_or(""), self.steps[i].check));
            }
            StepState::Blocked if note.is_empty() => return Err("blocked needs a note: what is in the way?".into()),
            _ => {}
        }
        self.now.changed |= self.steps[i].state != state;
        self.steps[i].state = state;
        if !note.is_empty() {
            self.steps[i].note = note;
        }
        if state != StepState::Done {
            let next = if state == StepState::Blocked { "Plan around it with action plan, go on with another step, or call action need_user if only the user can help." } else { "" };
            return Ok((format!("◎ goal: step {} {}", n, state.words()), format!("Step {} is {} now. {}", n, state.name(), next)));
        }
        self.now.finished = true;
        if !self.steps.iter().any(|s| s.state == StepState::InProgress) {
            if let Some(s) = self.steps.iter_mut().find(|s| s.state == StepState::Pending) {
                s.state = StepState::InProgress;
            }
        }
        let next = match self.steps.iter().position(|s| s.state == StepState::InProgress) {
            Some(i) => format!("Step {} is in progress now: {} (check: {})", i + 1, self.steps[i].text, self.steps[i].check),
            None if self.all_done() => "All steps are done. End this round now with a sentence; kestrel then starts a round in which you check the real result.".into(),
            None => "The steps that are left are blocked: plan around them, or call action need_user.".into(),
        };
        Ok((format!("◎ goal: step {} of {} done", n, self.steps.len()), format!("Step {} is done. {}", n, next)))
    }

    /// Is there a proof for each requirement that Qwen names? It must name at least as many as there are steps.
    fn every_part(&self, args: &Val) -> Result<(), String> {
        const ASK: &str = "parts must list every requirement of the objective and of the files it names, each with part, proof (what you ran in this round and what it showed) and state";
        let list = args.get("parts").and_then(|s| s.as_str().map_or_else(|| Some(s.clone()), |t| json::parse(t).ok()));
        let list = list.as_ref().and_then(Val::as_arr).filter(|l| !l.is_empty()).ok_or(ASK)?;
        if list.len() < self.steps.len() {
            return Err(format!("{}. These are only {} for a goal with {} steps: read the objective again from the start", ASK, list.len(), self.steps.len()));
        }
        let mut open = Vec::new();
        for p in list {
            let (part, proof) = (line(p.get_str("part")), line(p.get_str("proof")));
            if part.is_empty() || proof.is_empty() {
                return Err(ASK.into());
            }
            match p.get_str("state").map(str::trim) {
                Some("met") => open.extend(doubt(&proof).map(|w| format!("{} (the proof says \"{}\")", part, w))),
                Some("not_met") | Some("unsure") => open.push(part),
                _ => return Err("state of each part must be met, not_met or unsure".into()),
            }
        }
        if open.is_empty() {
            return Ok(());
        }
        Err(format!("the goal is not reached while this is open: {}. Send action plan with steps that finish and prove it, or need_user if that cannot be done", open.join("; ")))
    }

    fn reached(&mut self, args: &Val, note: String) -> Result<(String, String), String> {
        if !self.all_done() {
            return Err("not all steps are done. Finish them, or replace those that are not needed with action plan".into());
        }
        if !self.now.check {
            return Err("not yet: end this round, kestrel then starts a round in which you check the real result".into());
        }
        if note.is_empty() {
            return Err("say in note what you looked at and how it meets the objective".into());
        }
        if self.now.worked == 0 {
            return Err("look at the real result with a tool first; the notes prove nothing".into());
        }
        self.every_part(args)?;
        if let Some(w) = doubt(&note) {
            return Err(format!("the note says \"{}\". Make sure first, or send action plan with the steps for that", w));
        }
        (self.now.reached, self.why) = (true, String::new());
        Ok(("◎ goal: checked, it is reached".into(), "The goal is reached. End with a short summary for the user: what was made, where it is, and what was checked.".into()))
    }
}
