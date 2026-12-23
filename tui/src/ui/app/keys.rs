//! Keyboard input: editing the input line, history, scrolling, approvals, and sending prompts or slash commands.

use super::{Action, App};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::time::Instant;

/// A question may appear while the user types: a "y" counts only after this long without another key.
const CONFIRM_PAUSE: std::time::Duration = std::time::Duration::from_millis(700);

impl App {
    pub(super) fn set_input(&mut self, s: String) {
        self.cursor = s.len();
        self.input = s;
    }

    /// A key while a question is open. Keys that are no answer restart the pause.
    fn answer_confirm(&mut self, key: KeyEvent, ctrl: bool) -> Action {
        let yes = match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') if self.confirm_t0.elapsed() >= CONFIRM_PAUSE => true,
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc | KeyCode::Enter => false,
            KeyCode::Char('c') if ctrl => false,
            k => {
                match k {
                    KeyCode::Down => self.confirm_scroll += 1,
                    KeyCode::PageDown => self.confirm_scroll += 8,
                    KeyCode::Up => self.confirm_scroll = self.confirm_scroll.saturating_sub(1),
                    KeyCode::PageUp => self.confirm_scroll = self.confirm_scroll.saturating_sub(8),
                    _ => {}
                }
                self.confirm_t0 = Instant::now();
                return Action::None;
            }
        };
        if let Some((_, tx)) = self.confirm.take() {
            let _ = tx.send(yes);
        }
        Action::Confirm(yes)
    }

    /// Enter: send the prompt, or run a slash command.
    fn submit(&mut self) -> Action {
        let text = self.input.trim().to_string();
        if self.switching.is_some() && matches!(text.as_str(), "/quit" | "/exit" | "/q") {
            return Action::Quit;
        }
        if text.is_empty() || self.busy {
            return Action::None;
        }
        self.input_hist.push(text.clone());
        if self.input_hist.len() > 100 {
            self.input_hist.remove(0);
        }
        self.hidx = None;
        self.set_input(String::new());
        if let Some(rest) = text.strip_prefix('/') {
            let (cmd, arg) = rest.split_once(' ').unwrap_or((rest, ""));
            if cmd.eq_ignore_ascii_case("open") && self.cfg.chat {
                return Action::OpenLast;
            }
            if cmd.eq_ignore_ascii_case("compact") && self.history.len() > crate::compact::KEEP_TURNS {
                return Action::Compact;
            }
            if cmd.eq_ignore_ascii_case("model") {
                return self.model(arg.trim());
            }
            if cmd.eq_ignore_ascii_case("schedule") {
                return self.schedule(arg.trim());
            }
            if cmd.eq_ignore_ascii_case("handoff") {
                return self.handoff(arg.trim());
            }
            self.run_slash(cmd, arg.trim());
            return if self.quit { Action::Quit } else { Action::None };
        }
        Action::Submit(text)
    }

    pub fn on_key(&mut self, key: KeyEvent) -> Action {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT) || key.modifiers.contains(KeyModifiers::SHIFT);
        if self.confirm.is_some() {
            return self.answer_confirm(key, ctrl);
        }
        match key.code {
            KeyCode::Char('c') if ctrl => return if self.busy { Action::Cancel } else { Action::Quit },
            KeyCode::Char('d') if ctrl => {
                if !self.busy && self.input.is_empty() {
                    return Action::Quit;
                }
            }
            KeyCode::Char('t') if ctrl => self.show_thinking = !self.show_thinking,
            KeyCode::Char('u') if ctrl => self.set_input(String::new()),
            KeyCode::Esc => {
                if self.busy {
                    return Action::Cancel;
                }
                self.set_input(String::new());
            }
            KeyCode::Enter if alt => {
                self.input.insert(self.cursor, '\n');
                self.cursor += 1;
            }
            KeyCode::Enter => return self.submit(),
            KeyCode::PageUp => {
                let page = self.view_h.saturating_sub(2).max(1);
                let cur = self.top.unwrap_or(self.max_top);
                self.top = Some(cur.saturating_sub(page));
            }
            KeyCode::PageDown => {
                let page = self.view_h.saturating_sub(2).max(1);
                if let Some(t) = self.top {
                    self.top = Some(t.saturating_add(page)); // view clamps; reaching bottom resumes follow
                }
            }
            KeyCode::Up if !self.input.contains('\n') => {
                if self.input_hist.is_empty() {
                    return Action::None;
                }
                let i = match self.hidx {
                    None => self.input_hist.len() - 1,
                    Some(i) => i.saturating_sub(1),
                };
                self.hidx = Some(i);
                self.set_input(self.input_hist[i].clone());
            }
            KeyCode::Down if !self.input.contains('\n') => match self.hidx {
                Some(i) if i + 1 < self.input_hist.len() => {
                    self.hidx = Some(i + 1);
                    self.set_input(self.input_hist[i + 1].clone());
                }
                Some(_) => {
                    self.hidx = None;
                    self.set_input(String::new());
                }
                None => {}
            },
            KeyCode::Left => self.cursor = prev_boundary(&self.input, self.cursor),
            KeyCode::Right => self.cursor = next_boundary(&self.input, self.cursor),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.input.len(),
            KeyCode::Backspace => {
                if self.cursor > 0 {
                    let p = prev_boundary(&self.input, self.cursor);
                    self.input.replace_range(p..self.cursor, "");
                    self.cursor = p;
                }
            }
            KeyCode::Delete => {
                if self.cursor < self.input.len() {
                    let n = next_boundary(&self.input, self.cursor);
                    self.input.replace_range(self.cursor..n, "");
                }
            }
            KeyCode::Char(c) if !ctrl => {
                self.input.insert(self.cursor, c);
                self.cursor += c.len_utf8();
            }
            _ => {}
        }
        Action::None
    }
}

fn prev_boundary(s: &str, i: usize) -> usize {
    s[..i].char_indices().next_back().map(|(p, _)| p).unwrap_or(0)
}

fn next_boundary(s: &str, i: usize) -> usize {
    s[i..].chars().next().map(|c| i + c.len_utf8()).unwrap_or(i)
}

#[cfg(test)]
mod tests {
    use super::super::Block;
    use super::*;
    use crate::turn::{Config, TurnEvent};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn keys_esc_cancels_when_busy() {
        let mut a = App::new(Config::default());
        a.start_turn("q");
        assert_eq!(a.on_key(key(KeyCode::Esc)), Action::Cancel);
        let mut b = App::new(Config::default());
        b.input = "draft".into();
        b.cursor = 5;
        assert_eq!(b.on_key(key(KeyCode::Esc)), Action::None);
        assert!(b.input.is_empty());
    }

    #[test]
    fn keys_enter_submits_and_slash_runs_locally() {
        let mut a = App::new(Config::default());
        for c in "hi".chars() {
            a.on_key(key(KeyCode::Char(c)));
        }
        assert_eq!(a.on_key(key(KeyCode::Enter)), Action::Submit("hi".into()));
        let mut b = App::new(Config::default());
        b.input = "/mode dark".into();
        b.cursor = b.input.len();
        assert_eq!(b.on_key(key(KeyCode::Enter)), Action::None);
        assert_eq!(b.cfg.force_net.as_deref(), Some("tor"));
    }

    #[test]
    fn typing_on_does_not_approve() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut a = App::new(Config::default());
        a.start_turn("q");
        a.apply(TurnEvent::Confirm("click Pay".into(), tx));
        for c in "my".chars() {
            assert_eq!(a.on_key(key(KeyCode::Char(c))), Action::None);
        }
        assert!(a.confirm.is_some() && rx.try_recv().is_err());
        a.confirm_t0 = Instant::now() - CONFIRM_PAUSE;
        assert_eq!(a.on_key(key(KeyCode::Char('y'))), Action::Confirm(true));
        assert_eq!(rx.try_recv(), Ok(true));
    }

    #[test]
    fn slash_open_asks_for_the_last_result() {
        let mut a = App::new(Config { chat: true, ..Default::default() });
        a.set_input("/open".into());
        assert_eq!(a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)), Action::OpenLast);
        assert!(!a.blocks.iter().any(|b| matches!(b, Block::Error(_))), "{:?}", a.blocks);
        let mut a = App::new(Config::default()); // VM mode
        a.set_input("/open".into());
        assert_eq!(a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)), Action::None);
        assert!(matches!(a.blocks.last(), Some(Block::Error(_))));
    }

    #[test]
    fn keys_confirm_y_and_default_no() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut a = App::new(Config::default());
        a.start_turn("q");
        a.apply(TurnEvent::Confirm("summary".into(), tx));
        a.confirm_t0 = Instant::now() - CONFIRM_PAUSE;
        assert_eq!(a.on_key(key(KeyCode::Char('y'))), Action::Confirm(true));
        assert!(rx.recv().unwrap());
        assert!(a.confirm.is_none());
    }
}
