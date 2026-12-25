//! Keyboard input: editing the input line, history, scrolling, approvals, and sending prompts or slash commands. While
//! Qwen works, Enter puts a message into the queue (`queue.rs`).

use super::{edit, saved, Action, App, Block};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::time::Instant;

/// A question may appear while the user types: a "y" counts only after this long without another key.
pub(super) const CONFIRM_PAUSE: std::time::Duration = std::time::Duration::from_millis(700);

pub const WHEEL_LINES: usize = 3;

/// The name and the rest of a slash command. "/usr/lib/foo.py: error" is a pasted path and no command.
pub(super) fn command(text: &str) -> Option<(&str, &str)> {
    let rest = text.trim().strip_prefix('/')?;
    Some(rest.split_once(char::is_whitespace).unwrap_or((rest, ""))).filter(|(cmd, _)| !cmd.contains(['/', '.', ':']))
}

pub fn is_command(text: &str) -> bool {
    command(text).is_some()
}

impl App {
    pub(super) fn set_input(&mut self, s: String) {
        self.cursor = s.len();
        self.input = s;
    }

    fn delete_back_to(&mut self, start: usize) {
        self.input.replace_range(start..self.cursor, "");
        self.cursor = start;
    }

    /// Up or Down inside the draft. False: there is no such line.
    fn by_line(&mut self, to: fn(&str, usize, usize) -> Option<usize>) -> bool {
        let (at, wished) = self.column;
        let column = if at == self.cursor { wished.max(edit::column(&self.input, at)) } else { edit::column(&self.input, self.cursor) };
        let Some(place) = to(&self.input, self.cursor, column) else { return false };
        self.cursor = place;
        self.column = (place, column);
        true
    }

    /// The entry before this one in the history. The draft is kept, also one made by changing an entry.
    fn older(&mut self) {
        if self.hidx.is_none_or(|i| self.input_hist.get(i) != Some(&self.input)) {
            self.draft = self.input.clone();
        }
        if let Some(i) = self.hidx.unwrap_or(self.input_hist.len()).checked_sub(1) {
            self.recall(i);
        }
    }

    /// The entry after this one, or the draft behind the newest.
    fn newer(&mut self) {
        let Some(i) = self.hidx else { return };
        if self.input_hist.get(i) != Some(&self.input) {
            self.draft = self.input.clone();
        }
        if i + 1 < self.input_hist.len() {
            self.recall(i + 1);
        } else {
            self.hidx = None;
            let draft = std::mem::take(&mut self.draft);
            self.set_input(draft);
        }
    }

    fn recall(&mut self, i: usize) {
        self.hidx = Some(i);
        self.set_input(self.input_hist[i].clone());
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

    /// The line was taken: into the history, and an empty input line.
    fn line_taken(&mut self, text: String) {
        self.input_hist.push(text);
        if self.input_hist.len() > 100 {
            self.input_hist.remove(0);
        }
        self.hidx = None;
        self.set_input(String::new());
    }

    /// Why this message may not go to Qwen: it names a file with @, and this chat may not have files.
    pub fn names_a_file(&self, text: &str) -> Option<String> {
        let f = (!self.may_attach()).then(|| crate::attach::first(text, &saved::cwd())).flatten()?;
        Some(format!("Not sent: @{} is a file on this laptop, and files can be attached only in laptop mode with all tools (/mode chat). Take out the @ to send only its name.", crate::sanitize::clean(&f)))
    }

    /// A message for after the present turn, with the checks of one that is sent now. Err: not queued, the caller keeps
    /// the text.
    pub(super) fn queue_line(&mut self, text: &str) -> Result<(), String> {
        if is_command(text) {
            if self.starting {
                if let Some((name, _)) = crate::skills::command(text) {
                    return self.may_choose(name).and_then(|()| self.queue(text));
                }
                return Err("This command needs the model. Send it when the model is ready.".into());
            }
            return Err("Commands wait until Qwen is done. Esc or /stop stops it.".into());
        }
        match self.names_a_file(text) {
            Some(why) => Err(why),
            None => self.queue_with_skill(text),
        }
    }

    /// Enter while Qwen works. What is refused stays in the input line.
    fn submit_later(&mut self, text: String) -> Action {
        if App::wants_to_stop(&text) {
            self.line_taken(text);
            return Action::Cancel;
        }
        if let Some(res) = self.goal_now(&text) {
            let (line, action) = match res {
                Ok(done) => {
                    self.line_taken(text);
                    done
                }
                Err(why) => (why, Action::None),
            };
            // the list shows the rest of `/goal status`
            self.notice = line.lines().next().map(str::to_string);
            return action;
        }
        if let Some((_, arg)) = command(&text).filter(|c| c.0.eq_ignore_ascii_case("terminals")) {
            self.show_terminals(arg.trim());
            self.line_taken(text);
            return Action::None;
        }
        if self.switching.is_none() || self.starting {
            match self.queue_line(&text) {
                Ok(()) => self.line_taken(text),
                Err(why) => self.notice = Some(why),
            }
        }
        Action::None
    }

    /// Up on an empty line: the message queued last comes back to be changed. False: nothing waits.
    fn take_back(&mut self) -> bool {
        let Some(id) = self.queued().last().filter(|_| self.busy && self.input.is_empty()).map(|q| q.id) else { return false };
        let Ok(text) = self.unqueue(id) else { return false };
        self.hidx = None;
        self.set_input(text);
        true
    }

    /// Enter: send the prompt, or run a slash command.
    pub(super) fn submit(&mut self) -> Action {
        let text = self.input.trim().to_string();
        if self.switching.is_some() && App::wants_to_quit(&text) {
            return Action::Quit;
        }
        if text.is_empty() {
            return Action::None;
        }
        if App::wants_to_speak(&text) {
            self.line_taken(text);
            self.start_voice();
            return Action::None;
        }
        if self.busy && !(self.starting && App::works_without_model(&text)) {
            return self.submit_later(text);
        }
        // before anything keeps the line: it says who is looked for
        if let Some(arg) = crate::footprint::command(&text) {
            return self.footprint(arg);
        }
        self.line_taken(text.clone());
        self.top = None; // what comes now is at the end, also after reading further up
        if App::wants_to_stop(&text) {
            return Action::Cancel;
        }
        if let Some((cmd, arg)) = command(&text) {
            if cmd.eq_ignore_ascii_case("open") && self.cfg.chat {
                return Action::OpenLast;
            }
            if cmd.eq_ignore_ascii_case("compact") && self.history.len() > crate::compact::KEEP_TURNS {
                return Action::Compact;
            }
            if cmd.eq_ignore_ascii_case("model") {
                return self.model(arg.trim());
            }
            if cmd.eq_ignore_ascii_case("goal") {
                return self.goal_command(arg.trim());
            }
            if cmd.eq_ignore_ascii_case("sure") {
                return self.sure(&text, arg.trim());
            }
            if cmd.eq_ignore_ascii_case("schedule") {
                return self.schedule(arg.trim());
            }
            if cmd.eq_ignore_ascii_case("handoff") {
                return self.handoff(arg.trim());
            }
            if ["see", "paste-img"].iter().any(|c| cmd.eq_ignore_ascii_case(c)) {
                return self.see(arg.trim());
            }
            if cmd.eq_ignore_ascii_case("learn") {
                return self.learn_command(arg.trim());
            }
            if cmd.eq_ignore_ascii_case("skill") {
                return self.skill_command(&text);
            }
            self.run_slash(cmd, arg.trim());
            return if self.quit { Action::Quit } else { Action::None };
        }
        if let Some(why) = self.names_a_file(&text) {
            self.push(Block::Error(why));
            self.input_hist.pop();
            self.set_input(text);
            return Action::None;
        }
        if !self.cfg.chat && self.save_by_words(&text).is_some() {
            return Action::None;
        }
        Action::Submit(self.with_next_skill(text))
    }

    /// The mouse wheel moves the chat, or a long question. Without this, terminals send Up and Down for it.
    pub fn on_wheel(&mut self, up: bool) {
        if self.confirm.is_some() {
            self.confirm_scroll = if up { self.confirm_scroll.saturating_sub(WHEEL_LINES) } else { self.confirm_scroll + WHEEL_LINES };
        } else if up {
            self.top = Some(self.top.unwrap_or(self.max_top).saturating_sub(WHEEL_LINES));
        } else if let Some(t) = self.top {
            self.top = Some(t.saturating_add(WHEEL_LINES)); // as with PageDown
        }
    }

    pub fn on_key(&mut self, key: KeyEvent) -> Action {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT) || key.modifiers.contains(KeyModifiers::SHIFT);
        if self.voice_key(key) {
            return Action::None;
        }
        if self.confirm.is_some() {
            return self.answer_confirm(key, ctrl);
        }
        self.notice = None;
        if self.picker_key(key) {
            return Action::None;
        }
        let before = self.input.len();
        let action = self.edit_key(key, ctrl, alt);
        let wrote = matches!(key.code, KeyCode::Char(_) | KeyCode::Backspace | KeyCode::Delete);
        self.update_picker(wrote && self.input.len() != before);
        action
    }

    fn edit_key(&mut self, key: KeyEvent, ctrl: bool, alt: bool) -> Action {
        match key.code {
            KeyCode::Char('c') if ctrl => return if self.busy { Action::Cancel } else { Action::Quit },
            KeyCode::Char('d') if ctrl => {
                if !self.busy && self.input.is_empty() {
                    return Action::Quit;
                }
            }
            KeyCode::Char('t') if ctrl => self.show_thinking = !self.show_thinking,
            KeyCode::Char('r') if ctrl => self.start_voice(),
            KeyCode::Char('g') if ctrl => self.goal_open = !self.goal_open,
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
            KeyCode::Up => {
                if !self.take_back() && !self.by_line(edit::line_up) {
                    self.older();
                }
            }
            KeyCode::Down => {
                if !self.by_line(edit::line_down) {
                    self.newer();
                }
            }
            KeyCode::Left if ctrl => self.cursor = edit::prev_word(&self.input, self.cursor),
            KeyCode::Right if ctrl => self.cursor = edit::next_word(&self.input, self.cursor),
            KeyCode::Left => self.cursor = edit::prev_char(&self.input, self.cursor),
            KeyCode::Right => self.cursor = edit::next_char(&self.input, self.cursor),
            KeyCode::Home if ctrl => self.cursor = 0,
            KeyCode::End if ctrl => self.cursor = self.input.len(),
            KeyCode::Home => self.cursor = edit::line_start(&self.input, self.cursor),
            KeyCode::End => self.cursor = edit::line_end(&self.input, self.cursor),
            KeyCode::Char('a') if ctrl => self.cursor = edit::line_start(&self.input, self.cursor),
            KeyCode::Char('e') if ctrl => self.cursor = edit::line_end(&self.input, self.cursor),
            KeyCode::Char('w') if ctrl => self.delete_back_to(edit::prev_space(&self.input, self.cursor)),
            KeyCode::Backspace if key.modifiers.contains(KeyModifiers::ALT) => self.delete_back_to(edit::prev_word(&self.input, self.cursor)),
            KeyCode::Backspace => self.delete_back_to(edit::prev_char(&self.input, self.cursor)),
            KeyCode::Delete => {
                if self.cursor < self.input.len() {
                    let n = edit::next_char(&self.input, self.cursor);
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

    fn send(a: &mut App, text: &str) -> Action {
        a.set_input(text.into());
        a.on_key(key(KeyCode::Enter))
    }
    fn waiting(a: &App) -> Vec<&str> {
        a.queued().iter().map(|q| q.text.as_str()).collect()
    }

    #[test]
    fn enter_queues_while_qwen_works() {
        let mut a = App::new(Config::default());
        a.start_turn("q");
        let blocks = a.blocks.len();
        for i in 1..=5 {
            assert_eq!(send(&mut a, &format!(" message {} ", i)), Action::None);
            assert!(a.input.is_empty() && a.notice.is_none());
        }
        assert_eq!(waiting(&a), ["message 1", "message 2", "message 3", "message 4", "message 5"]);
        assert_eq!(a.input_hist.last().unwrap(), "message 5");
        // full: the text stays, and the reason shows until the next key
        assert_eq!((send(&mut a, "one more"), a.input.as_str()), (Action::None, "one more"));
        assert!(a.queued().len() == 5 && a.input_hist.len() == 5 && a.notice.as_ref().unwrap().contains("waiting already"));
        a.on_key(key(KeyCode::Char('!')));
        assert!(a.notice.is_none());
        assert_eq!(a.blocks.len(), blocks, "the running answer is not cut in two");
        assert_eq!(send(&mut a, "  "), Action::None);
        assert_eq!(a.queued().len(), 5);
    }

    #[test]
    fn a_command_shows_its_answer_after_scrolling_up() {
        let mut a = App::new(Config::default());
        a.top = Some(0);
        send(&mut a, "/status");
        assert_eq!(a.top, None);
        // a message that only waits leaves the reader where they are
        a.start_turn("q");
        a.top = Some(0);
        send(&mut a, "next");
        assert_eq!((a.top, waiting(&a)), (Some(0), vec!["next"]));
    }

    #[test]
    fn commands_wait_and_stop_does_not() {
        let mut a = App::new(Config::default());
        a.start_turn("q");
        for text in ["/mode chat", "/clear", "/", "/quit"] {
            assert_eq!((send(&mut a, text), a.input.as_str()), (Action::None, text));
            assert!(a.notice.take().is_some_and(|n| n.contains("Commands wait")), "{}", text);
        }
        assert!(a.queued().is_empty() && a.input_hist.is_empty() && !a.cfg.chat && !a.quit);
        assert_eq!((send(&mut a, "/STOP "), a.input.as_str()), (Action::Cancel, ""));
        send(&mut a, "save this as x");
        assert_eq!(waiting(&a), ["save this as x"], "also in a VM mode: it saves the answer that is being written");
        a.busy = false;
        assert_eq!(send(&mut a, "/stop"), Action::Cancel, "a scheduled task can still run");
    }

    #[test]
    fn nothing_is_queued_while_the_model_is_switched() {
        let mut a = App::for_tests(Config { chat: true, ..Default::default() });
        a.start_switch(&crate::model::testutil::find("miro").unwrap());
        assert_eq!((send(&mut a, "hello"), a.input.as_str()), (Action::None, "hello"));
        assert!(a.queued().is_empty());
        assert_eq!(send(&mut a, "/stop"), Action::Cancel);
    }

    #[test]
    fn a_file_is_refused_before_it_waits() {
        // tests run in tui/
        let mut a = App::new(Config::default());
        a.start_turn("q");
        send(&mut a, "what is @Cargo.toml");
        assert!(a.queued().is_empty() && a.input == "what is @Cargo.toml" && a.notice.as_ref().unwrap().contains("@Cargo.toml is a file"));
        let mut a = App::new(Config { chat: true, ..Default::default() });
        a.start_turn("q");
        send(&mut a, "what is @Cargo.toml");
        assert_eq!(waiting(&a), ["what is @Cargo.toml"]);
    }

    #[test]
    fn an_open_question_gets_the_keys_and_no_queued_message() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut a = App::new(Config::default());
        a.start_turn("q");
        send(&mut a, "y");
        a.set_input("yes".into());
        a.apply(TurnEvent::Confirm("click Pay".into(), tx));
        a.confirm_t0 = Instant::now() - CONFIRM_PAUSE;
        a.on_key(key(KeyCode::Up));
        assert!(a.confirm.is_some() && rx.try_recv().is_err() && a.input == "yes");
        assert_eq!(a.on_key(key(KeyCode::Enter)), Action::Confirm(false), "Enter means no");
        assert_eq!((rx.try_recv(), a.input.as_str(), waiting(&a)), (Ok(false), "yes", vec!["y"]));
    }

    #[test]
    fn up_takes_the_newest_one_back() {
        let mut a = App::new(Config::default());
        a.start_turn("q");
        send(&mut a, "first");
        send(&mut a, "second\nline");
        a.on_key(key(KeyCode::Up));
        assert_eq!((shown(&a).as_str(), waiting(&a)), ("second\nline|", vec!["first"]));
        // not on a line with text: there it is the history
        a.set_input("draft".into());
        a.on_key(key(KeyCode::Up));
        assert_eq!((a.input.as_str(), waiting(&a)), ("second\nline", vec!["first"]));
        a.set_input(String::new());
        a.on_key(key(KeyCode::Up));
        assert!(a.input == "first" && a.queued().is_empty());
        a.set_input(String::new());
        a.on_key(key(KeyCode::Up));
        assert_eq!(a.input, "second\nline", "nothing waits: the history");
    }

    #[test]
    fn esc_and_ctrl_c_stop_with_messages_waiting() {
        for k in [key(KeyCode::Esc), with(KeyCode::Char('c'), KeyModifiers::CONTROL)] {
            let mut a = App::new(Config::default());
            a.start_turn("q");
            send(&mut a, "next");
            a.set_input("draft".into());
            assert_eq!((a.on_key(k), a.input.as_str()), (Action::Cancel, "draft"));
        }
    }

    fn with(code: KeyCode, m: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, m)
    }
    fn draft(text: &str) -> App {
        let mut a = App::new(Config::default());
        a.set_input(text.into());
        a
    }
    /// The draft with a | where the cursor is.
    fn shown(a: &App) -> String {
        format!("{}|{}", &a.input[..a.cursor], &a.input[a.cursor..])
    }

    #[test]
    fn up_and_down_move_by_line_and_keep_the_column() {
        let mut a = draft("äöü😀five\nab\n\nlonger line");
        for _ in 0..5 {
            a.on_key(key(KeyCode::Left)); // column 6
        }
        let mut seen = Vec::new();
        for k in [KeyCode::Up, KeyCode::Up, KeyCode::Up, KeyCode::Down, KeyCode::Down, KeyCode::Down, KeyCode::Down] {
            a.on_key(key(k));
            seen.push(shown(&a).replace('\n', "/"));
        }
        let top = "äöü😀fi|ve/ab//longer line";
        assert_eq!(seen, ["äöü😀five/ab/|/longer line", "äöü😀five/ab|//longer line", top, "äöü😀five/ab|//longer line", "äöü😀five/ab/|/longer line", "äöü😀five/ab//longer| line", "äöü😀five/ab//longer| line"]);
        // another key forgets the wished column
        a.on_key(key(KeyCode::Up));
        a.on_key(key(KeyCode::Left));
        a.on_key(key(KeyCode::Up));
        assert_eq!(shown(&a), "äö|ü😀five\nab\n\nlonger line");
    }

    #[test]
    fn the_history_keeps_the_draft_and_entries_with_lines() {
        let mut a = draft("my\ndraft");
        a.input_hist = vec!["old".into(), "one\ntwo".into()];
        let mut press = |k: KeyCode| {
            a.on_key(key(k));
            shown(&a)
        };
        let seen: Vec<String> = [KeyCode::Up; 5].into_iter().map(&mut press).collect();
        assert_eq!(seen, ["my|\ndraft", "one\ntwo|", "one|\ntwo", "old|", "old|"], "the oldest one stays");
        let seen: Vec<String> = [KeyCode::Down; 3].into_iter().map(&mut press).collect();
        assert_eq!(seen, ["one\ntwo|", "my\ndraft|", "my\ndraft|"]);
        // a changed entry is the draft from then on
        press(KeyCode::Up);
        press(KeyCode::Up);
        press(KeyCode::Char('!'));
        let seen = [KeyCode::Up, KeyCode::Up, KeyCode::Down, KeyCode::Down].map(&mut press);
        assert_eq!(seen, ["one|\ntwo!", "old|", "one\ntwo|", "one\ntwo!|"]);
        // sent: nothing of it is left
        assert!(matches!(a.on_key(key(KeyCode::Enter)), Action::Submit(_)));
        a.on_key(key(KeyCode::Up));
        a.on_key(key(KeyCode::Down));
        assert_eq!(shown(&a), "|");
        let mut a = draft("only");
        a.on_key(key(KeyCode::Up));
        assert_eq!(shown(&a), "only|", "no history");
    }

    #[test]
    fn line_and_word_keys() {
        use KeyCode::*;
        const C: KeyModifiers = KeyModifiers::CONTROL;
        const N: KeyModifiers = KeyModifiers::NONE;
        let run = |text: &str, keys: &[(KeyCode, KeyModifiers)]| {
            let mut a = draft(text);
            for (k, m) in keys {
                assert_eq!(a.on_key(with(*k, *m)), Action::None);
            }
            shown(&a)
        };
        for (home, end) in [((Home, N), (End, N)), ((Char('a'), C), (Char('e'), C))] {
            assert_eq!(run("ab\ncd", &[home]), "ab\n|cd");
            assert_eq!(run("ab\ncd", &[home, home, (Left, N), home]), "|ab\ncd");
            assert_eq!(run("ab\ncd", &[(Home, C), end]), "ab|\ncd");
        }
        assert_eq!(run("ab\ncd", &[(Home, C), (End, C)]), "ab\ncd|");
        assert_eq!(run("cd src/größe 😀", &[(Left, C)]), "cd src/|größe 😀");
        assert_eq!(run("cd src/größe 😀", &[(Left, C), (Left, C), (Right, C)]), "cd src|/größe 😀");
        assert_eq!(run("cd src/größe  ", &[(Char('w'), C)]), "cd |");
        assert_eq!(run("cd src/größe  ", &[(Backspace, KeyModifiers::ALT)]), "cd src/|");
        assert_eq!(run("ab cd", &[(Left, N), (Char('w'), C)]), "ab |d");
        for k in [(Up, N), (Down, N), (Left, C), (Right, C), (Home, C), (End, C), (Char('a'), C), (Char('e'), C), (Char('w'), C), (Backspace, KeyModifiers::ALT)] {
            assert_eq!(run("", &[k]), "|");
        }
        assert_eq!(run("😀", &[(Left, C), (Right, C), (Char('w'), C)]), "|");
        assert_eq!(run("ab", &[(Backspace, KeyModifiers::SHIFT)]), "a|", "a plain one");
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
