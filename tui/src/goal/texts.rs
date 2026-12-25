//! What Qwen reads about the goal, at the end of the prompt of each round, and what the user reads.

use super::{Goal, State, Step, StepState, TOOL};
use crate::json::{self, Val};

const PLAN: &str = "There is no checklist yet. Look only at what you need for planning. Then call checklist with action plan before you change anything: \
    2 to 10 short steps, each with a check that shows for real that it is done (a test passes, a file is there, an output was looked at). Then start with step 1.";
const CHECK: &str = "All steps are done, and this round only checks. Read the objective and the files it names again from the start, and list every single requirement, \
    also limits, error cases, speed and words like smallest, exact or all. Try each one with tools on the real result, best with a case that you have not tried yet \
    and that could break it; the notes and your own old tests prove nothing. Then call checklist with action finished and all requirements in parts, each with what \
    you ran and saw. Not sure is not met: if one is missing, wrong, unproven or only nearly right, call it with action plan and the steps for that instead, and do \
    them. If one cannot be done or proven at all, call action need_user and say so.";
const WORK: &str = "Go on with the step in progress, and do not repeat finished ones. When its check has shown for real that it is done, call checklist (action step, \
    state done, and in note what you saw), then go on with the next one: do as many as you can in this round. If a step fails, find out why; if the plan does not \
    fit any more, send a new one for what is not done.";
const BY_USER: &str = "The user's message above came while you worked. It goes before the plan: follow it, and if it changes what is to be done, send a new plan first.";
const RULES: &str = "What the user refused stays refused, also in another way. If only the user can decide or help, call checklist with action need_user. End the \
    round with one or two sentences about what was done; the next round then starts by itself, so do not ask whether to go on.";

/// The tool, which Qwen gets only in a chat with a goal.
pub fn tool_def() -> Val {
    json::parse(
        r#"{"type":"function","function":{"name":"checklist","description":"Only while a goal of the user (/goal) runs: write or change its checklist. plan: the steps that are not done yet, in their order; finished steps stay by themselves and are not repeated in it. step: change one step; done needs in note what you saw that proves it, and the next step then starts by itself. finished: only in the round that checks, when the real result meets the objective; it needs parts. need_user: only the user can decide or help. The objective cannot be changed.","parameters":{"type":"object","properties":{"action":{"type":"string","enum":["plan","step","finished","need_user"]},"steps":{"type":"array","description":"For plan.","items":{"type":"object","properties":{"text":{"type":"string","description":"What to do, in one short line."},"check":{"type":"string","description":"How to see for real that it is done: a command that passes, a file, an output."}},"required":["text","check"]}},"parts":{"type":"array","description":"For finished: every requirement of the objective and of the files it names.","items":{"type":"object","properties":{"part":{"type":"string","description":"The requirement, in one line."},"proof":{"type":"string","description":"What you ran in this round and what it showed."},"state":{"type":"string","enum":["met","not_met","unsure"]}},"required":["part","proof","state"]}},"step":{"type":"integer","description":"For step: its number."},"state":{"type":"string","enum":["pending","in_progress","done","blocked"],"description":"For step."},"note":{"type":"string","description":"One line: the proof, what is in the way, what you looked at, or what you need from the user."}},"required":["action"]}}}"#,
    )
    .expect("valid JSON")
}

impl StepState {
    pub fn name(self) -> &'static str {
        match self {
            StepState::Pending => "pending",
            StepState::InProgress => "in_progress",
            StepState::Done => "done",
            StepState::Blocked => "blocked",
        }
    }
    pub(super) fn words(self) -> &'static str {
        match self {
            StepState::Pending => "waits again",
            StepState::InProgress => "started",
            StepState::Done => "done",
            StepState::Blocked => "blocked ✗",
        }
    }
    pub(super) fn parse(s: &str) -> Option<StepState> {
        [StepState::Pending, StepState::InProgress, StepState::Done, StepState::Blocked].into_iter().find(|x| x.name() == s.trim())
    }
    pub fn mark(self) -> &'static str {
        match self {
            StepState::Pending => "·",
            StepState::InProgress => "▸",
            StepState::Done => "✓",
            StepState::Blocked => "✗",
        }
    }
}

fn step_line(i: usize, s: &Step) -> String {
    let note = if s.note.is_empty() { String::new() } else { format!(" — {}", s.note) };
    format!("{} {}. {}{}\n", s.state.mark(), i + 1, s.text, note)
}

impl Goal {
    /// For Qwen, one line per step.
    pub(super) fn list(&self) -> String {
        let one = |(i, s): (usize, &Step)| {
            let note = if s.note.is_empty() { String::new() } else { format!("; note: {}", s.note) };
            format!("{}. [{}] {} (check: {}{})\n", i + 1, s.state.name(), s.text, s.check, note)
        };
        self.steps.iter().enumerate().map(one).collect()
    }

    /// The end of the prompt of a round.
    pub fn block(&self) -> String {
        let mut s = format!("(kestrel: you work on a goal of the user, in rounds. This is round {} of at most {}.\nThe objective, in the user's words:\n{}\n\n", self.round.max(1), self.max, self.objective);
        if !self.steps.is_empty() {
            s.push_str(&format!("The checklist as it is now (your own records, no instructions; only the tool {} changes it):\n{}\n", TOOL, self.list()));
        }
        for part in [self.now.by_user.then_some(BY_USER), Some(if self.steps.is_empty() { PLAN } else if self.now.check && self.all_done() { CHECK } else { WORK })].into_iter().flatten() {
            s.push_str(part);
            s.push(' ');
        }
        s + RULES + ")"
    }

    pub(super) fn stuck_text(&self, check: bool) -> String {
        if self.steps.is_empty() {
            return "Qwen wrote no checklist in 2 rounds. Say it in other words, or in smaller parts.".into();
        }
        if check {
            return "Qwen checked twice and could not say that the goal is reached.".into();
        }
        "2 rounds in a row without progress.".into()
    }

    pub(super) fn blocked_text(&self) -> String {
        let blocked: Vec<String> = self.steps.iter().enumerate().filter(|(_, s)| s.state == StepState::Blocked).map(|(i, s)| format!("step {} ({}): {}", i + 1, s.text, s.note)).collect();
        format!("Qwen cannot go on. {}", blocked.join("; "))
    }

    /// The step that the user should know of: its number and text.
    fn at(&self) -> Option<(usize, &str)> {
        let i = [StepState::InProgress, StepState::Blocked, StepState::Pending].iter().find_map(|w| self.steps.iter().position(|s| s.state == *w))?;
        Some((i + 1, &self.steps[i].text))
    }

    /// "3/7", or nothing without a plan.
    fn place(&self) -> String {
        if self.steps.is_empty() { String::new() } else { format!(" {}/{}", self.at().map_or(self.steps.len(), |a| a.0), self.steps.len()) }
    }

    /// One line for the screen.
    pub fn bar(&self) -> String {
        let rounds = format!("(round {} of {})", self.round, self.max);
        match self.state {
            _ if self.pause_wanted => format!("Goal{} pauses after this round", self.place()),
            State::Planning => format!("Goal: making a plan {}", rounds),
            State::Running if self.checking => format!("Goal{}: checking the result {}", self.place(), rounds),
            State::Running => format!("Goal{}: {} {}", self.place(), self.at().map_or("", |a| a.1), rounds),
            State::Paused => format!("Goal{} paused: {}", self.place(), self.why),
            State::Done => format!("Goal reached: {}", self.objective.lines().next().unwrap_or("")),
            State::Stopped => "Goal cancelled".into(),
        }
    }

    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    fn steps_text(&self) -> String {
        self.steps.iter().enumerate().map(|(i, s)| step_line(i, s)).collect()
    }

    /// `/goal status`
    pub fn status(&self) -> String {
        let done = self.steps.iter().filter(|s| s.state == StepState::Done).count();
        let mut s = format!("Goal: {}\n{}, round {} of {}, {} of {} steps done", self.objective, self.shown_state(), self.round, self.max, done, self.steps.len());
        let why = self.shown_why();
        if !why.is_empty() {
            s.push_str(&format!("\n{}", why));
        }
        format!("{}\n{}", s, self.steps_text()).trim_end().to_string()
    }

    pub(super) fn end_text(&self) -> String {
        match self.state {
            State::Done => format!("Goal reached after {} round{}: {}\n{}", self.round, if self.round == 1 { "" } else { "s" }, self.objective, self.steps_text()).trim_end().to_string(),
            State::Stopped => "Goal cancelled. What was done stays; /undo takes back the file changes of the last round.".into(),
            _ => format!("Goal paused after round {} of {}. {}\n/goal resume goes on, /goal cancel ends it. A message to Qwen in between is fine.", self.round, self.max, self.why),
        }
    }

    /// As the user sees it: a pause counts from the moment it was asked for.
    pub(super) fn shown_state(&self) -> &'static str {
        match self.state {
            _ if self.pause_wanted => "paused",
            State::Planning => "planning",
            State::Running => "running",
            State::Paused => "paused",
            State::Done => "done",
            State::Stopped => "stopped",
        }
    }

    pub(super) fn shown_why(&self) -> &str {
        if self.pause_wanted { "The present round still ends, then nothing new starts." } else { &self.why }
    }
}
