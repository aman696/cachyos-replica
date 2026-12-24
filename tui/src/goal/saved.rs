//! The goal as JSON: for the page, and as a line of its own in the chat file.

use super::{line, Goal, State, Step, StepState, MOST_ROUNDS, OBJECTIVE_MAX, STEPS_MAX};
use crate::json::{escape_str, Val};
use crate::memory::secrets::redact;
use crate::sanitize::clean;

impl Goal {
    fn json(&self, text: impl Fn(&str) -> String) -> String {
        let step = |s: &Step| format!(r#"{{"text":{},"check":{},"state":"{}","note":{}}}"#, text(&s.text), text(&s.check), s.state.name(), text(&s.note));
        format!(
            r#"{{"objective":{},"state":"{}","why":{},"steps":[{}],"round":{},"max":{}}}"#,
            text(&self.objective),
            self.shown_state(),
            text(self.shown_why()),
            self.steps.iter().map(step).collect::<Vec<_>>().join(","),
            self.round,
            self.max
        )
    }

    pub fn for_page(&self) -> String {
        self.json(|s| escape_str(&clean(s)))
    }

    /// Without lines that look like a password.
    pub fn for_file(&self) -> String {
        self.json(|s| escape_str(&redact(s).0))
    }

    /// The goal of a chat that is opened again: always paused. None: it was over, or this is no goal.
    pub fn of_file(v: &Val) -> Option<Goal> {
        if !matches!(v.get_str("state")?, "planning" | "running" | "paused") {
            return None;
        }
        let objective: String = v.get_str("objective")?.chars().take(OBJECTIVE_MAX).collect();
        let number = |k: &str| v.get(k).and_then(Val::as_u64).unwrap_or(0) as usize;
        let mut g = Goal::new(&objective, number("max").clamp(1, MOST_ROUNDS)).ok()?;
        g.round = number("round").min(g.max);
        for s in v.get("steps").and_then(Val::as_arr).unwrap_or(&[]).iter().take(STEPS_MAX) {
            let state = s.get_str("state").and_then(StepState::parse)?;
            let second = state == StepState::InProgress && g.steps.iter().any(|s| s.state == state);
            g.steps.push(Step { text: line(s.get_str("text")), check: line(s.get_str("check")), state: if second { StepState::Pending } else { state }, note: line(s.get_str("note")) });
        }
        g.checking = g.all_done();
        g.why = "The chat was opened again.".into();
        g.state = State::Paused;
        Some(g)
    }
}
