//! What the page of `kestrel gui` does with the chat beside typing: answering a question by its number, opening a chat from
//! the list, and showing all turns of it. Everything else goes through the slash commands.

use super::{keys, rules, see, Action, App, Block, MAX_BLOCKS};
use crate::harness::Turn;
use crate::turn::See;
use std::path::PathBuf;
use std::time::Instant;

/// Blocks that go at once when there are too many: each time the start goes, the page gets the whole list again.
pub(super) const DROP: usize = 40;

const GONE: &str = "That question is not open any more.";

/// Code as the page shows it and as it stands in the Markdown text differ in their indentation and quote marks.
fn bare(s: &str) -> String {
    crate::sanitize::clean(s).chars().filter(|c| !c.is_whitespace() && *c != '>').collect()
}

impl App {
    pub fn for_page(mut self) -> Self {
        self.gui = true;
        self.max_blocks = MAX_BLOCKS + DROP;
        self
    }

    /// As if the user had pasted this into the empty input line and pressed Enter. The caller has checked that nothing
    /// runs. Err: not sent, and the page keeps the text.
    pub fn send_line(&mut self, text: &str) -> Result<Action, String> {
        self.set_input(String::new());
        self.on_paste(text);
        let action = self.submit();
        // the draft was put back
        let refused = action == Action::None && !self.input.is_empty();
        self.set_input(String::new());
        match self.blocks.last() {
            Some(Block::Error(e)) if refused => {
                let e = e.clone();
                self.blocks.pop();
                Err(e)
            }
            _ => Ok(action),
        }
    }

    /// The same while Qwen works: the message waits for its turn.
    pub fn queue_from_page(&mut self, text: &str) -> Result<(), String> {
        self.set_input(String::new());
        self.on_paste(text);
        let text = std::mem::take(&mut self.input);
        self.set_input(String::new());
        self.queue_line(&text)
    }

    pub fn wants_to_quit(text: &str) -> bool {
        matches!(text.trim(), "/quit" | "/exit" | "/q")
    }

    /// `/stop` does what Esc does, at once, whatever runs.
    pub fn wants_to_stop(text: &str) -> bool {
        text.trim().eq_ignore_ascii_case("/stop")
    }

    /// `/see` with an uploaded image; the chat shows its name and not the path of the copy.
    pub fn see_image(&mut self, path: PathBuf, name: &str, question: &str) -> Result<Action, String> {
        rules::laptop_with_all_tools(&self.cfg, "see")?;
        let question = see::question_or_default(&crate::sanitize::clean(question));
        self.input_hist.push(format!("/see {} {}", name, question));
        Ok(Action::See(Box::new(See { path: Some(path), question })))
    }

    /// The open question and its number.
    pub fn question(&self) -> Option<(u64, &str)> {
        self.confirm.as_ref().map(|(text, _)| (self.confirm_id, text.as_str()))
    }

    /// The page has it now: the pause before a yes counts from here.
    pub fn question_shown(&mut self) {
        self.confirm_t0 = Instant::now();
    }

    /// The same rules as for the keys y and n. The number keeps an old tab from answering a newer question.
    pub fn answer_question(&mut self, id: u64, yes: bool) -> Result<(), String> {
        if self.question().is_none_or(|q| q.0 != id) {
            return Err(GONE.into());
        }
        if yes && self.confirm_t0.elapsed() < keys::CONFIRM_PAUSE {
            return Err("This question has just appeared. Read it, then answer again.".into());
        }
        let (_, tx) = self.confirm.take().ok_or(GONE)?;
        tx.send(yes).map_err(|_| GONE.into())
    }

    pub fn open_chat(&mut self, name: &str) -> Result<(), String> {
        rules::chats(&self.cfg)?;
        self.resume_named(name)
    }

    /// `left_out`: older turns that are only in the file.
    pub(super) fn show_turns(&mut self, what: String, turns: &[Turn], left_out: usize) {
        let places = self.cfg.mem().map(|m| m.turn_places()).unwrap_or_default();
        self.max_blocks = self.max_blocks.max(2 * turns.len() + 1 + DROP);
        self.meta(what);
        for (i, t) in turns.iter().enumerate() {
            if t.user == crate::goal::GO_ON {
                self.meta("The next round of the goal");
            } else {
                self.push(Block::User(crate::attach::typed(&t.user).to_string()));
                if let Some((at, image)) = places.get(left_out + i) {
                    self.add_asked(i, *at, *image);
                }
            }
            self.push(Block::Answer(t.assistant.clone()));
        }
    }

    pub fn save_last_answer(&self, name: &str) -> Result<String, String> {
        self.save_dossier(name)
    }

    pub fn scheduled(&self, name: &str) -> Result<String, String> {
        self.task_to_run(&rules::schedule_root(&self.cfg)?, name)
    }

    /// The turns of this chat that are over, for the export: those that are on the page no more, from the history and so
    /// without their steps, then the blocks of the others, from a question on.
    pub fn finished_turns(&self) -> (Vec<&Turn>, &[Block]) {
        let mut end = if self.busy { self.turn_start.min(self.blocks.len()) } else { self.blocks.len() };
        // text of a VM mode can still stand above
        let start = self.zones.last().map_or(0, |z| z.0).min(end);
        if self.busy && matches!(self.blocks[start..end].last(), Some(Block::User(_))) {
            end -= 1; // the question that runs
        }
        let first = (start..end).find(|i| matches!(self.blocks[*i], Block::User(_)));
        let older = match first {
            None => self.history.len(),
            // a question without an entry is one of the summary, and those before it are, too
            Some(i) => self.asked.iter().find(|a| a.block == i).map_or(0, |a| a.before),
        };
        let older = self.history.iter().take(older).filter(|t| t.user != crate::compact::MARK).collect();
        (older, &self.blocks[first.unwrap_or(end)..end])
    }

    /// Is the older part of this chat a summary?
    pub fn has_summary(&self) -> bool {
        self.history.first().is_some_and(|t| t.user == crate::compact::MARK)
    }

    /// Turns of a resumed chat that are only in its file.
    pub fn left_out(&self) -> usize {
        self.left_out
    }

    pub fn undos(&self) -> usize {
        self.undo.len()
    }

    pub fn chat_no(&self) -> u64 {
        self.chat_no
    }

    /// The answer that Qwen still writes or checks.
    pub fn live_answer(&self) -> Option<usize> {
        self.last_answer().filter(|i| self.busy && *i >= self.turn_start)
    }

    /// Was this block made in laptop mode? Text of the VM modes stays what it is after a change of the mode.
    pub fn laptop_block(&self, i: usize) -> bool {
        self.zones.iter().rfind(|z| z.0 <= i).is_some_and(|z| z.1)
    }

    /// Does an answer of the present chat hold this code? Answers of the VM can still be on the screen after `/mode chat`,
    /// and code of the dark web must not run in the user's browser.
    pub fn holds_code(&self, code: &str) -> bool {
        let code = bare(code);
        let start = self.zones.last().map_or(0, |z| z.0).min(self.blocks.len());
        self.cfg.chat && !code.is_empty() && self.blocks[start..].iter().any(|b| matches!(b, Block::Answer(t) if bare(t).contains(&code)))
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::{app, enter};
    use super::*;
    use crate::turn::TurnEvent;
    use std::sync::mpsc;

    #[test]
    fn code_of_the_vm_is_not_code_of_this_chat() {
        let mut a = app(false, false, "pagecode").for_page();
        a.push(Block::Answer("Look:\n\n> ```html\n> <b>\n>   dark</b>\n> ```".into()));
        assert!(!a.holds_code("<b>\n  dark</b>\n"), "in a VM mode never");
        enter(&mut a, "/mode chat");
        assert!(!a.holds_code("<b>\n  dark</b>\n") && !a.laptop_block(0) && a.laptop_block(1));
        a.push(Block::Answer("1. Do\n   ```html\n   <i>\n     x</i>\n   ```".into()));
        assert!(a.holds_code("<i>\n  x</i>\n") && !a.holds_code("<i>y") && !a.holds_code(" \n"));
        enter(&mut a, "/mode auto");
        enter(&mut a, "/mode chat");
        assert!(!a.holds_code("<i>\n  x</i>\n"), "another chat");
        // the marks move with the blocks
        for _ in 0..300 {
            a.meta("x");
        }
        a.push(Block::Answer("late".into()));
        assert!(a.blocks.len() <= MAX_BLOCKS + DROP && a.laptop_block(0) && a.holds_code("late"));
    }

    #[test]
    fn questions_are_answered_by_number() {
        let mut a = app(false, true, "pageask").for_page();
        a.start_turn("q");
        let ask = |a: &mut App| {
            let (tx, rx) = mpsc::channel();
            a.apply(TurnEvent::Confirm("run it?".into(), tx));
            rx
        };
        let first = ask(&mut a);
        assert_eq!(a.question(), Some((1, "run it?")));
        assert!(a.answer_question(1, true).is_err() && first.try_recv().is_err(), "too early");
        assert!(a.answer_question(1, false).is_ok() && first.try_recv() == Ok(false), "a no needs no pause");
        assert!(a.answer_question(1, false).is_err());
        let second = ask(&mut a);
        a.confirm_t0 = Instant::now() - keys::CONFIRM_PAUSE;
        assert!(a.answer_question(1, true).is_err() && second.try_recv().is_err(), "a click on the old one");
        a.question_shown();
        assert!(a.answer_question(2, true).is_err());
        a.confirm_t0 = Instant::now() - keys::CONFIRM_PAUSE;
        assert!(a.answer_question(2, true).is_ok() && second.try_recv() == Ok(true));
    }
}
