//! `/goal`: the commands, and what the chat does when a round begins or ends. The state itself is in `crate::goal`, and
//! `ui/work.rs` starts the rounds.

use super::{rules, Action, App, Block};
use crate::goal::{self, Goal, Order, Shared};
use std::sync::MutexGuard;

const NONE: &str = "There is no goal in this chat. /goal OBJECTIVE starts one.";

/// KESTREL_GOAL_MAX_STEPS
fn budget() -> (usize, Option<String>) {
    goal::budget(std::env::var("KESTREL_GOAL_MAX_STEPS").ok().as_deref())
}

/// The rest of the line, if it is `/goal`.
fn goal_line(text: &str) -> Option<&str> {
    super::keys::command(text).filter(|c| c.0.eq_ignore_ascii_case("goal")).map(|c| c.1.trim())
}

impl App {
    pub fn goal(&self) -> Option<MutexGuard<'_, Goal>> {
        self.cfg.goal.as_ref().map(Shared::get)
    }

    pub(super) fn goal_active(&self) -> bool {
        self.goal().is_some_and(|g| g.active())
    }

    /// `/goal` while nothing runs.
    pub(super) fn goal_command(&mut self, arg: &str) -> Action {
        match self.goal_order(goal::order(arg)) {
            Ok(action) => {
                self.tell_goal();
                action
            }
            Err(e) => {
                self.push(Block::Error(e));
                Action::None
            }
        }
    }

    fn goal_order(&mut self, order: Order) -> Result<Action, String> {
        rules::goal(&self.cfg)?;
        if let Order::New(objective) = order {
            return self.new_goal(objective);
        }
        let g = self.cfg.goal.clone().ok_or(NONE)?;
        match order {
            Order::Cancel if g.get().open() => g.get().cancel(),
            Order::Cancel => {
                self.drop_goal();
                self.meta("The goal is off the screen.");
            }
            Order::Resume => {
                if self.cfg.no_model {
                    return Err("No model is running. /model NAME starts one.".into());
                }
                g.get().resume(budget().0)?;
                return Ok(Action::Round);
            }
            Order::Pause if !g.get().open() => return Err("This goal is over already.".into()),
            Order::Pause => self.meta("The goal is paused already. /goal resume goes on."),
            // the terminal has a list above the input line
            _ if !self.gui => self.goal_open = true,
            _ => {
                let status = g.get().status();
                self.meta(status);
            }
        }
        Ok(Action::None)
    }

    fn new_goal(&mut self, objective: &str) -> Result<Action, String> {
        if self.goal().is_some_and(|g| g.open()) {
            return Err("There is a goal in this chat already. /goal resume goes on with it, /goal cancel ends it; then start the new one.".into());
        }
        if self.cfg.no_model {
            return Err("No model is running. /model NAME starts one.".into());
        }
        let (max, remark) = budget();
        let g = Goal::new(objective, max)?;
        if let Some(r) = remark {
            self.meta(r);
        }
        let prompt = format!("{}{}", goal::COMMAND, g.objective());
        self.cfg.goal = Some(Shared::new(g));
        Ok(Action::Submit(prompt))
    }

    /// `/goal` while Qwen works. These orders are done at once and never wait in the queue: the line for the user, and what
    /// is to be done. No block in the chat: that would cut the running answer in two. None: this is no `/goal`.
    pub fn goal_now(&mut self, text: &str) -> Option<Result<(String, Action), String>> {
        let order = goal::order(goal_line(text)?);
        Some(rules::goal(&self.cfg).and_then(|()| self.goal_order_now(order)))
    }

    fn goal_order_now(&mut self, order: Order) -> Result<(String, Action), String> {
        let g = self.cfg.goal.clone();
        let open = g.as_ref().is_some_and(|g| g.get().open());
        if let Order::New(_) = order {
            return Err(if open {
                "There is a goal already. End it first with /goal cancel."
            } else if self.starting {
                "A goal can start when the model is ready."
            } else {
                "A goal can start when Qwen is done. Esc or /stop stops it."
            }
            .into());
        }
        let g = g.ok_or(NONE)?;
        let active = g.get().active();
        let mut action = Action::None;
        let line = match order {
            Order::Status => {
                self.goal_open = true;
                g.get().status()
            }
            Order::Pause if active => {
                g.get().pause_later();
                "The goal pauses when this round ends. Esc stops the round now.".into()
            }
            Order::Resume if g.get().go_on_after_all() => "The goal goes on.".into(),
            // its round has no use any more; another turn of the user goes on
            Order::Cancel if active => {
                g.get().cancel();
                action = Action::Cancel;
                "The goal is cancelled.".into()
            }
            Order::Cancel if open => {
                g.get().cancel();
                "The goal is cancelled.".into()
            }
            Order::Cancel => {
                self.drop_goal();
                "The goal is off the screen.".into()
            }
            Order::Resume if active => return Err("The goal is running already.".into()),
            Order::Resume => return Err("The goal can go on when Qwen is done.".into()),
            _ => return Err("No goal is running now.".into()),
        };
        Ok((line, action))
    }

    /// Why an earlier question cannot be asked again now: that would cut rounds out of the chat.
    pub fn goal_in_the_way(&self) -> Result<(), String> {
        match self.goal().is_some_and(|g| g.open()) {
            true => Err("There is a goal in this chat that is not over. /goal cancel ends it; then earlier questions can be edited or asked again.".into()),
            false => Ok(()),
        }
    }

    /// A turn begins with this prompt. While a goal is active, every turn is one of its rounds.
    pub(super) fn join_goal(&mut self, prompt: &str) {
        if let Some(mut g) = self.goal().filter(|g| g.active()) {
            g.begin_round(prompt != goal::GO_ON && !prompt.starts_with(goal::COMMAND));
        }
    }

    /// `start_turn` for a round that kestrel starts: no question of the user stands above it.
    pub fn start_round(&mut self) {
        self.join_goal(goal::GO_ON);
        if let Some(line) = self.goal().map(|g| g.bar()) {
            self.meta(line);
        }
        self.begin_turn(goal::GO_ON);
    }

    /// May the next round start now?
    pub fn goal_goes_on(&self) -> bool {
        !self.busy && self.confirm.is_none() && self.switching.is_none() && self.goal_active()
    }

    /// The turn ended with an answer, or (`Err`) without one.
    pub(super) fn goal_turn_over(&mut self, res: Result<(), &str>) {
        let waiting = !self.queued().is_empty();
        let Some(g) = self.cfg.goal.clone() else { return };
        let was_active = g.get().active();
        match res {
            Ok(()) => g.get().round_over(waiting),
            Err("stopped") => g.get().pause("You stopped it."),
            Err(e) => g.get().round_failed(e),
        }
        if let Some(why) = g.get().failed().filter(|_| was_active) {
            self.note_failure(crate::learn::Kind::Goal, &why);
        }
        // what waits was meant for the goal, and the user should look at it again
        if was_active && g.get().open() && !g.get().active() {
            self.give_back();
        }
        self.tell_goal();
    }

    /// Nothing runs, so the goal does not run either. Whatever ended its row, it never starts again by itself.
    pub fn goal_stands_still(&mut self) {
        if self.goal_active() {
            if let Some(mut g) = self.goal() {
                g.pause("It was interrupted.");
            }
            self.tell_goal();
        }
    }

    /// Says once that the goal ended or pauses, and keeps it in the chat file.
    fn tell_goal(&mut self) {
        if let Some(text) = self.goal().and_then(|mut g| g.news()) {
            self.meta(text);
        }
        self.save_goal();
    }

    fn save_goal(&mut self) {
        let now = self.goal().map_or("null".into(), |g| g.for_file());
        if self.goal_saved != now && self.cfg.mem().is_some_and(|m| m.save_goal(&now)) {
            self.goal_saved = now;
        }
    }

    pub(super) fn drop_goal(&mut self) {
        self.leave_goal();
        self.save_goal();
    }

    /// Another chat begins. The goal stays in the file of the old one, as it was saved after its last round.
    pub(super) fn leave_goal(&mut self) {
        self.cfg.goal = None;
        self.goal_open = false;
    }

    /// For the chat file that is open now.
    pub(super) fn load_goal(&mut self) {
        let saved = self.cfg.mem().and_then(|m| m.saved_goal()).and_then(|v| Goal::of_file(&v));
        let Some(g) = saved else { return };
        self.meta(format!("This chat has a goal: {}\nIt is paused. /goal resume goes on, /goal cancel ends it.", g.objective()));
        self.goal_saved = g.for_file();
        self.cfg.goal = Some(Shared::new(g));
    }

    /// The chat was cut back. A goal that began after this place goes with it; if an older state of a goal is the last one in
    /// the file now, the file gets the right one again.
    pub(super) fn goal_after_cut(&mut self, began_after: bool) {
        if began_after {
            self.leave_goal();
        }
        if self.cfg.mem().is_some_and(|m| m.saved_goal().is_some()) {
            self.goal_saved.clear();
            self.save_goal();
        }
    }

    /// The JSON for the page.
    pub fn goal_json(&self) -> String {
        self.goal().map_or("null".into(), |g| g.for_page())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn::Config;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn say(a: &mut App, text: &str) -> Action {
        text.chars().for_each(|c| drop(a.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))));
        a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
    }

    #[test]
    fn in_the_terminal_orders_never_wait_and_esc_pauses() {
        let mut a = App::for_tests(Config { chat: true, ..Default::default() });
        let Action::Submit(p) = say(&mut a, "/goal make it") else { panic!("not started") };
        assert_eq!(p, "/goal make it");
        a.start_turn(&p);
        assert_eq!(say(&mut a, "/goal pause"), Action::None);
        assert!(a.queued().is_empty() && a.notice.as_ref().unwrap().contains("pauses"));
        say(&mut a, "/goal resume");
        say(&mut a, "/goal status");
        assert!(a.goal_open && a.queued().is_empty() && a.input.is_empty());
        a.on_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL));
        assert!(!a.goal_open);
        say(&mut a, "use rust");
        assert_eq!(a.queued().len(), 1);
        assert_eq!(a.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)), Action::Cancel);
        a.begin_stop();
        assert!(!a.goal_active() && !a.goal_goes_on() && a.goal().unwrap().open());
        a.apply(crate::turn::TurnEvent::Error("stopped".into()));
        assert!(a.queued().is_empty() && !a.goal_goes_on());
        a.set_input(String::new());
        assert_eq!(say(&mut a, "/goal resume"), Action::Round);
    }
}
