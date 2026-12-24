//! `/model`: the list of models, and the state of the screen while another one starts. ui/mod.rs runs the switch.

use super::{Action, App, Block};
use crate::engine::{self, Model};
use crate::model::{self, Switched};
use crate::turn::{StageState, TurnEvent};

const STAGE: &str = "model";

impl App {
    pub(super) fn model(&mut self, name: &str) -> Action {
        if name.is_empty() {
            let running = (!self.cfg.no_model).then_some(&self.cfg.engine);
            let list = model::list(&engine::models(), &engine::skipped_models(), running);
            self.meta(format!("{}\nSwitch: /model NAME", list));
            return Action::None;
        }
        match (self.find)(name).and_then(|m| model::check_mode(&self.cfg, &m).map(|()| m)) {
            Ok(m) => Action::Switch(Box::new(m)),
            Err(e) => {
                self.push(Block::Error(e));
                Action::None
            }
        }
    }

    /// The caller starts the worker.
    pub fn start_switch(&mut self, want: &Model) {
        self.give_back();
        self.start_job();
        self.switching = Some(want.name.clone());
        self.switch_stage(format!("Switching to {}", want.name), StageState::Running);
    }

    fn switch_stage(&mut self, label: String, state: StageState) {
        self.apply(TurnEvent::Stage { id: STAGE, label, state });
    }

    /// Esc. The engine then starts the previous model again.
    pub(super) fn cancel_switch(&mut self) {
        let Some(name) = &self.switching else { return };
        let back = if self.cfg.no_model { String::new() } else { format!(", going back to {} (esc again: no model)", self.cfg.engine.name) };
        self.switch_stage(format!("Switching to {} — cancelled{}", name, back), StageState::Running);
    }

    pub fn end_switch(&mut self, done: &Switched) {
        self.switching = None;
        self.busy = false;
        let secs = self.busy_t0.elapsed().as_secs();
        let (label, state) = match done.res {
            Ok(_) => (format!("Switched to {} ({}s)", done.want.name, secs), StageState::Done),
            Err(_) => (format!("Not switched to {} ({}s)", done.want.name, secs), StageState::Failed),
        };
        self.switch_stage(label, state);
        match model::take_over(&mut self.cfg, &self.history, done) {
            Ok(t) => self.meta(t),
            Err(e) => self.push(Block::Error(e)),
        }
    }

    /// Why Enter does nothing now.
    pub fn busy_hint(&self) -> Option<&'static str> {
        let text = self.input.trim();
        match self.busy && !text.is_empty() {
            true if self.switching.is_some() => Some("send it when the model is ready"),
            true if text.split_whitespace().next() == Some("/model") => Some("/model: wait for the answer, or press esc first"),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::{app, enter, is_error, last};
    use super::*;
    use crate::engine::SwitchFailed;
    use crate::model::testutil::find;

    fn fake(abliterated: bool, chat: bool, tag: &str) -> App {
        let mut a = app(abliterated, chat, tag);
        a.find = find;
        a
    }
    fn switch_to(a: &mut App, name: &str) -> Model {
        let Action::Switch(m) = enter(a, &format!("/model {}", name)) else { panic!("{}", last(a)) };
        a.start_switch(&m);
        *m
    }

    #[test]
    fn slash_model_lists_and_marks() {
        let mut a = fake(false, true, "modellist");
        assert_eq!(enter(&mut a, "/model"), Action::None);
        assert!(last(&a).contains("* qwen ") && last(&a).contains("\\n  abliterated "), "{}", last(&a));
        a.cfg.no_model = true;
        enter(&mut a, "/MODEL ");
        assert!(!last(&a).contains("* ") && last(&a).contains("/model NAME"), "{}", last(&a));
        assert_eq!(enter(&mut a, "/model nope"), Action::None);
        assert!(is_error(&a) && last(&a).contains("no model"));
        assert_eq!(a.model_label(), "no model");
    }

    #[test]
    fn a_switch_keeps_the_chat() {
        let mut a = fake(false, true, "modelok");
        let blocks = a.blocks.len();
        let m = switch_to(&mut a, "miro");
        assert!(a.busy && a.switching.as_deref() == Some("miro") && a.blocks.len() == blocks + 1);
        // Typing goes on, sending waits, and nothing is lost.
        assert_eq!(enter(&mut a, "next question"), Action::None);
        assert!(a.input == "next question" && a.busy_hint().unwrap().contains("ready"));
        a.end_switch(&Switched { now: Some(m.clone()), want: m, res: Ok(true) });
        assert!(!a.busy && a.switching.is_none() && a.history.len() == 3 && a.cfg.chat && a.cfg.memory.is_some());
        assert_eq!((a.cfg.model.as_str(), a.cfg.compact_at, a.model_label().as_str()), ("id-miro", 45_000, "miro"));
        assert!(a.input == "next question" && a.busy_hint().is_none());
        assert!(a.blocks.iter().any(|b| matches!(b, Block::Stage { id: STAGE, state: StageState::Done, label } if label.starts_with("Switched to miro"))));
        a.cfg.low_ram = true;
        enter(&mut a, "/status");
        assert!(last(&a).contains("model=miro (id id-miro)") && last(&a).contains("no effect on this model"), "{}", last(&a));
    }

    #[test]
    fn a_failed_switch_says_what_runs() {
        let mut a = fake(false, true, "modelfail");
        let old = a.cfg.engine.clone();
        let m = switch_to(&mut a, "miro");
        a.end_switch(&Switched { want: m.clone(), res: Err(SwitchFailed { why: "it broke".into(), running: Some(Box::new(old.clone())) }), now: Some(old) });
        assert!(is_error(&a) && last(&a).contains("The model qwen is running") && a.model_label() == "qwen" && !a.cfg.no_model, "{}", last(&a));
        a.start_switch(&m);
        a.end_switch(&Switched { want: m, res: Err(SwitchFailed { why: "it broke".into(), running: None }), now: None });
        assert!(is_error(&a) && last(&a).contains("/model NAME starts one") && a.cfg.no_model && a.history.len() == 3, "{}", last(&a));
    }

    #[test]
    fn cancelling_is_shown() {
        let mut a = fake(false, true, "modelesc");
        switch_to(&mut a, "miro");
        a.begin_stop();
        a.begin_stop();
        assert!(last(&a).contains("cancelled, going back to qwen (esc again") && last(&a).contains("Running"), "{}", last(&a));
        assert_eq!(enter(&mut a, "/quit"), Action::Quit, "leaving works during a switch");
    }

    #[test]
    fn not_while_a_turn_runs() {
        let mut a = fake(false, true, "modelbusy");
        a.start_turn("q");
        assert_eq!(enter(&mut a, "/model miro"), Action::None);
        assert!(a.busy_hint().unwrap().contains("esc") && a.input == "/model miro" && a.switching.is_none());
        assert_eq!(enter(&mut a, "hello"), Action::None);
        assert!(a.busy_hint().is_none());
    }

    #[test]
    fn modes_and_models_must_fit() {
        let mut a = fake(true, false, "modelmode");
        for m in ["auto", "direct", "web", "dark"] {
            enter(&mut a, &format!("/mode {}", m));
            assert_eq!(enter(&mut a, "/model miro"), Action::None);
            assert!(is_error(&a) && last(&a).contains("laptop mode only"), "{}: {}", m, last(&a));
        }
        assert_eq!(enter(&mut a, "/model qwen"), Action::None);
        assert!(is_error(&a) && last(&a).contains("/model abliterated"), "{}", last(&a));
        assert!(matches!(enter(&mut a, "/model abliterated"), Action::Switch(_)));
        enter(&mut a, "/mode auto");
        assert!(matches!(enter(&mut a, "/model qwen"), Action::Switch(_)));

        let mut a = fake(false, true, "modelmode2");
        let m = switch_to(&mut a, "miro");
        a.end_switch(&Switched { now: Some(m.clone()), want: m, res: Ok(true) });
        for (mode, other) in [("auto", "/model qwen"), ("direct", "/model qwen"), ("dark", "/model abliterated")] {
            enter(&mut a, &format!("/mode {}", mode));
            assert!(is_error(&a) && last(&a).contains(other) && a.cfg.chat && a.history.len() == 3, "{}", last(&a));
        }
        a.cfg.no_model = true;
        enter(&mut a, "/mode auto");
        assert!(!is_error(&a) && !a.cfg.chat, "it does not run any more");
    }
}
