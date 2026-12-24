//! Messages that the user sent while Qwen was working. They start by themselves, one after the other, but only after a
//! turn that ended well: after a stop, an error or a new chat nothing runs that the user has not looked at again.
//!
//! `Work::round` (`ui/work.rs`) starts them. Whatever ends a chat or a turn early calls `give_back`, so nothing waits while
//! nothing runs. The texts are only in memory, never on disk.

use super::{Action, App};

pub const MAX_QUEUED: usize = 5;

#[derive(Clone, Debug, PartialEq)]
pub struct Queued {
    /// Never used twice, so that an old page cannot remove another message than the one it shows.
    pub id: u64,
    pub text: String,
}

impl App {
    /// Without a look at the text, see `queue_line`. Err: not queued, and the caller keeps the text.
    pub fn queue(&mut self, text: &str) -> Result<(), String> {
        if self.queue.len() >= MAX_QUEUED {
            return Err(format!("{} messages are waiting already. Wait for the answer, or remove one of them.", MAX_QUEUED));
        }
        self.queue_id += 1;
        self.queue.push(Queued { id: self.queue_id, text: text.trim().to_string() });
        Ok(())
    }

    /// The oldest first.
    pub fn queued(&self) -> &[Queued] {
        &self.queue
    }

    /// Take one out; its text goes back to the user.
    pub fn unqueue(&mut self, id: u64) -> Result<String, String> {
        let i = self.queue.iter().position(|q| q.id == id).ok_or("This message is not waiting any more.")?;
        Ok(self.queue.remove(i).text)
    }

    pub fn clear_queue(&mut self) -> Vec<String> {
        self.queue.drain(..).map(|q| q.text).collect()
    }

    /// What may start now. Nothing while something runs or a question is open.
    pub fn next_queued(&mut self) -> Option<String> {
        let free = !self.busy && self.confirm.is_none() && self.switching.is_none() && !self.queue.is_empty();
        free.then(|| self.queue.remove(0).text)
    }

    /// As if the user typed this message now. What is really being typed stays as it is. If it is refused
    /// now, why is in the chat, and nothing else starts.
    pub fn send_queued(&mut self, text: String) -> Action {
        if crate::footprint::command(&text).is_some() {
            self.push(super::Block::Error("Not started: /footprint works only as a line that you send yourself.".into()));
            return Action::None;
        }
        let typed = (std::mem::replace(&mut self.input, text.clone()), self.cursor, self.hidx);
        self.cursor = 0;
        let known = self.input_hist.contains(&text); // Enter has put it there already
        let action = self.submit();
        let refused = action == Action::None && !self.input.is_empty(); // submit has put it back
        (self.input, self.cursor, self.hidx) = typed;
        if refused {
            self.queue_id += 1;
            self.queue.insert(0, Queued { id: self.queue_id, text });
            self.give_back();
        } else if known {
            self.input_hist.pop();
        }
        action
    }

    /// Nothing of the queue may start any more. On the screen the texts go into the input line; if something is being typed
    /// there, into the history of the input, where Up finds them. The page sees the empty queue and does this by itself.
    pub fn give_back(&mut self) {
        let texts = self.clear_queue();
        if self.gui || texts.is_empty() {
            return;
        }
        if self.input.trim().is_empty() {
            return self.set_input(texts.join("\n\n"));
        }
        self.meta(format!("Not sent: {} that waited. Up in the input line brings back what you wrote.", if texts.len() == 1 { "1 message".into() } else { format!("{} messages", texts.len()) }));
        for t in texts {
            if !self.input_hist.contains(&t) {
                self.input_hist.push(t);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::{app, enter};
    use super::super::Block;
    use super::*;
    use crate::turn::{Config, StageState, TurnEvent};
    use std::sync::mpsc;

    fn working(texts: &[&str]) -> App {
        let mut a = App::for_tests(Config { chat: true, ..Default::default() });
        a.start_turn("q");
        texts.iter().for_each(|t| a.queue(t).unwrap());
        a
    }
    fn texts(a: &App) -> Vec<&str> {
        a.queued().iter().map(|q| q.text.as_str()).collect()
    }

    #[test]
    fn five_messages_wait_and_each_can_be_taken_out() {
        let mut a = working(&["1", " 2\n", "3", "4", "5"]);
        assert!(a.queue("6").unwrap_err().contains("5 messages"));
        assert_eq!(texts(&a), ["1", "2", "3", "4", "5"]);
        assert_eq!(a.unqueue(2), Ok("2".into()));
        assert!(a.unqueue(2).is_err() && a.unqueue(77).is_err());
        a.queue("6").unwrap();
        assert_eq!((texts(&a), a.queued()[4].id), (vec!["1", "3", "4", "5", "6"], 6), "no number comes twice");
        assert_eq!(a.next_queued(), None, "Qwen works");
        a.busy = false;
        assert_eq!(a.next_queued().as_deref(), Some("1"));
    }

    #[test]
    fn a_message_that_is_refused_at_its_turn_starts_nothing_and_is_not_lost() {
        // such as a file that is new in the folder; tests run in tui/
        let mut a = App::for_tests(Config::default());
        a.queue("next").unwrap();
        assert_eq!(a.send_queued("see @Cargo.toml".into()), Action::None);
        assert!(a.queued().is_empty() && a.input == "see @Cargo.toml\n\nnext" && a.input_hist.is_empty());
        assert!(matches!(a.blocks.last(), Some(Block::Error(e)) if e.starts_with("Not sent")));
    }

    #[test]
    fn an_open_question_is_not_answered_and_starts_nothing() {
        let mut a = working(&[]);
        let (tx, rx) = mpsc::channel();
        a.apply(TurnEvent::Confirm("run it?".into(), tx));
        a.queue("y").unwrap();
        a.busy = false;
        assert_eq!(a.next_queued(), None);
        assert!(a.confirm.is_some() && rx.try_recv().is_err() && texts(&a) == ["y"]);
    }

    #[test]
    fn what_ends_a_turn_or_chat_early_empties_the_queue() {
        let m = crate::model::testutil::find("miro").unwrap();
        type End<'a> = &'a dyn Fn(&mut App);
        let ways: [(&str, End); 6] = [
            ("stop", &|a| a.begin_stop()),
            ("error", &|a| a.apply(TurnEvent::Error("engine gone".into()))),
            ("a failed job", &|a| {
                a.apply(TurnEvent::Stage { id: "compact", label: "Compacting failed".into(), state: StageState::Failed });
                a.apply(TurnEvent::Idle);
            }),
            ("/clear", &|a| a.run_slash("clear", "")),
            ("/mode", &|a| a.run_slash("mode", "dark")),
            ("/model", &|a| a.start_switch(&m)),
        ];
        for (name, end) in ways {
            let mut a = working(&["one", "two"]);
            end(&mut a);
            assert!(a.queued().is_empty() && a.input == "one\n\ntwo" && a.cursor == a.input.len(), "{}: {:?}", name, a.input);
        }
        let mut a = working(&["one"]);
        a.apply(TurnEvent::Idle);
        assert_eq!(texts(&a), ["one"], "a job that went well");
    }

    #[test]
    fn resuming_a_chat_empties_the_queue() {
        let mut a = app(false, true, "queueresume");
        let m = a.cfg.memory.as_mut().unwrap();
        m.save_turn("old", "chat", &[]).unwrap();
        m.new_chat();
        a.queue("one").unwrap();
        enter(&mut a, "/resume 1");
        assert!(a.queued().is_empty() && a.history.len() == 1 && a.input == "one", "{:?}", a.blocks);
    }

    #[test]
    fn what_is_being_typed_stays() {
        let mut a = working(&["one", "two"]);
        a.set_input("a draft".into());
        a.cursor = 2;
        a.begin_stop();
        assert_eq!((a.input.as_str(), a.cursor), ("a draft", 2));
        assert_eq!(a.input_hist, ["one", "two"], "Up brings them back");
        assert!(matches!(a.blocks.last(), Some(Block::Meta(m)) if m.contains("2 messages")));
        a.busy = false;
        for t in ["two", "next"] {
            assert_eq!(a.send_queued(t.into()), Action::Submit(t.into()));
        }
        assert_eq!((a.input.as_str(), a.cursor), ("a draft", 2));
        assert_eq!(a.input_hist, ["one", "two", "next"], "none twice");
    }

    #[test]
    fn the_page_puts_the_texts_back_by_itself() {
        let mut a = working(&["one"]).for_page();
        a.begin_stop();
        assert!(a.queued().is_empty() && a.input.is_empty() && a.input_hist.is_empty());
    }
}
