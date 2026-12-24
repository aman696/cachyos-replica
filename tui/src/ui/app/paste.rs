//! Text pasted into the terminal. It only ever goes into the draft: it sends nothing and answers no question.

use super::App;
use crate::sanitize;
use std::time::Instant;

/// Bytes of a draft. More would not fit into the context of any model here.
pub(super) const MAX_DRAFT: usize = 400_000;

/// Terminals send Enter as \r inside a paste.
pub(super) fn plain(text: &str) -> String {
    sanitize::clean(&text.replace("\r\n", "\n").replace('\r', "\n"))
}

impl App {
    pub fn on_paste(&mut self, text: &str) {
        let text = plain(text);
        let mut n = text.len().min(MAX_DRAFT.saturating_sub(self.input.len()));
        while !text.is_char_boundary(n) {
            n -= 1;
        }
        self.input.insert_str(self.cursor, &text[..n]);
        self.cursor += n;
        self.hidx = None;
        self.notice = None;
        self.update_picker(false);
        if self.confirm.is_some() {
            self.confirm_t0 = Instant::now(); // like a key that is no answer
        }
        if n < text.len() {
            self.meta(format!("The pasted text was cut: a message can have at most {} KB. Save it as a file and name that instead.", MAX_DRAFT / 1000));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::Block;
    use super::*;
    use crate::turn::{Config, TurnEvent};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use crate::ui::app::Action;
    use std::time::Duration;

    fn enter(a: &mut App) -> Action {
        a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
    }

    #[test]
    fn a_paste_goes_in_at_the_cursor() {
        let mut a = App::new(Config::default());
        a.input = "why é?".into();
        a.cursor = 4;
        a.on_paste("one\r\n\ttwo\rthree\n\x1b[31mred\x1b[0m\x07: ");
        assert_eq!(a.input, "why one\n\ttwo\nthree\nred: é?");
        assert_eq!(&a.input[a.cursor..], "é?");
        assert_eq!(enter(&mut a), Action::Submit("why one\n\ttwo\nthree\nred: é?".into()));
        // a draft while Qwen works
        a.start_turn("q");
        a.on_paste("next\n\tline\n");
        assert_eq!((enter(&mut a), a.input.as_str()), (Action::None, ""));
        assert_eq!(a.queued()[0].text, "next\n\tline");
    }

    #[test]
    fn a_paste_answers_no_question() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut a = App::new(Config::default());
        a.start_turn("q");
        a.apply(TurnEvent::Confirm("click Pay".into(), tx));
        a.confirm_t0 = Instant::now() - Duration::from_secs(5);
        a.on_paste("y\nn\n");
        assert!(a.confirm.is_some() && rx.try_recv().is_err() && a.input == "y\nn\n");
        // the y of a paste in a terminal that sends plain keys, or one typed right behind it, does not count either
        assert_eq!(a.on_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)), Action::None);
        assert!(a.confirm.is_some());
    }

    #[test]
    fn a_long_paste_is_queued_in_full() {
        let mut a = App::new(Config::default());
        a.start_turn("q");
        let text = "one line of a log\n".repeat(5000) + "END";
        a.on_paste(&text);
        assert_eq!((enter(&mut a), a.input.as_str()), (Action::None, ""));
        assert_eq!(a.queued()[0].text, text);
        // a path is a message here, too
        a.on_paste("/tmp: No space left\non device");
        enter(&mut a);
        assert_eq!(a.queued()[1].text, "/tmp: No space left\non device");
    }

    #[test]
    fn a_huge_paste_is_cut_and_that_shows() {
        let mut a = App::new(Config::default());
        a.on_paste(&"é".repeat(MAX_DRAFT));
        assert!(a.input.len() <= MAX_DRAFT && a.input.len() > MAX_DRAFT - 2 && a.cursor == a.input.len());
        assert!(matches!(a.blocks.last(), Some(Block::Meta(m)) if m.contains("cut")), "{:?}", a.blocks.last());
        a.on_paste("more");
        assert!(a.input.len() <= MAX_DRAFT);
    }

    #[test]
    fn a_path_is_a_prompt_and_no_command() {
        for text in ["/usr/lib/foo.py: error", "/tmp: No space left\non device", "/usr/bin/x\nfailed"] {
            let mut a = App::new(Config::default());
            a.on_paste(text);
            assert_eq!(enter(&mut a), Action::Submit(text.into()));
        }
        let mut a = App::new(Config::default());
        a.on_paste("/nonsense x");
        assert_eq!(enter(&mut a), Action::None);
        assert!(matches!(a.blocks.last(), Some(Block::Error(e)) if e.contains("Unknown command")));
        a.on_paste("/mode\ndark");
        assert_eq!((enter(&mut a), a.cfg.force_net.as_deref()), (Action::None, Some("tor")), "the argument may stand on the next line");
    }
}
