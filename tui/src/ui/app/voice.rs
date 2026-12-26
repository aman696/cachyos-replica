//! `/voice` and Ctrl-R: speak instead of typing. The words go into the draft at the cursor and are never sent by
//! themselves. It works in every mode and while Qwen works: the sound is the user's own, and nothing of it is kept.

use super::keys::CONFIRM_PAUSE;
use super::{App, Block};
use crate::voice::mic::{DefaultInput, Microphone, Phase, Session};
use crate::voice::{Fail, Tools};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::sync::Arc;
use std::time::Instant;

/// The Enter that sent `/voice` may still be held down, and a shorter recording is no use.
const TOO_SOON: f32 = 0.3;

pub struct Voice {
    mic: Arc<dyn Microphone>,
    /// Looked up for each recording: they can be installed meanwhile.
    tools: Box<dyn Fn() -> Tools + Send>,
    session: Option<Session>,
    /// When the last words came.
    came: Option<Instant>,
}

impl Default for Voice {
    fn default() -> Self {
        Voice { mic: Arc::new(DefaultInput), tools: Box::new(Tools::find), session: None, came: None }
    }
}

impl App {
    pub(super) fn wants_to_speak(text: &str) -> bool {
        text.trim().eq_ignore_ascii_case("/voice")
    }

    /// What is going on, if anything.
    pub fn voice(&self) -> Option<Phase> {
        self.voice.session.as_ref().map(Session::phase)
    }

    pub(super) fn start_voice(&mut self) {
        if self.gui {
            return self.push(Block::Error("/voice is for the terminal. Here, use the microphone button beside the input.".into()));
        }
        if self.voice.session.is_some() {
            return self.voice_note("The last recording has not ended yet. Try again in a moment.".into());
        }
        match Session::start(self.voice.mic.clone(), (self.voice.tools)()) {
            Ok(s) => self.voice.session = Some(s),
            Err(e) => self.voice_note(e.to_string()),
        }
    }

    /// While Qwen works above the input line: a block would cut the running answer in two.
    fn voice_note(&mut self, text: String) {
        if self.busy {
            self.notice = Some(text);
        } else {
            self.push(Block::Error(text));
        }
    }

    /// A key while something is recorded or read. False: it means what it always does.
    pub(super) fn voice_key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let plain_enter = key.code == KeyCode::Enter && key.modifiers.is_empty();
        let Some(s) = &self.voice.session else {
            // meant to end a recording that has ended by itself: it must not send words that nobody has read
            let new = self.voice.came.is_some_and(|t| t.elapsed() < CONFIRM_PAUSE);
            return new && plain_enter && self.confirm.is_none();
        };
        match s.phase() {
            phase @ (Phase::On { .. } | Phase::Opening) => match key.code {
                KeyCode::Esc => s.cancel(),
                KeyCode::Char('c') if ctrl => s.cancel(),
                KeyCode::Enter | KeyCode::Char(' ') | KeyCode::Char('r') if key.code != KeyCode::Char('r') || ctrl => {
                    if matches!(phase, Phase::On { secs, .. } if secs >= TOO_SOON) {
                        s.finish();
                    }
                }
                KeyCode::PageUp | KeyCode::PageDown => return false,
                // a question that has come up can be answered with y or n
                _ => return self.confirm.is_none(),
            },
            Phase::Reading { .. } if self.confirm.is_none() => match key.code {
                KeyCode::Esc => s.cancel(),
                // pressed twice: the words are not there yet
                _ => return plain_enter,
            },
            _ => return false,
        }
        true
    }

    /// Has a recording ended? True: draw again.
    pub fn tick_voice(&mut self) -> bool {
        let Some(res) = self.voice.session.as_mut().and_then(Session::result) else { return false };
        self.voice.session = None;
        match res {
            Ok(words) => {
                let (before, after) = self.input.split_at(self.cursor);
                let left = if before.ends_with(|c: char| !c.is_whitespace() && !"([{\"'".contains(c)) { " " } else { "" };
                let right = if after.starts_with(char::is_alphanumeric) { " " } else { "" };
                let text = format!("{}{}{}", left, words, right);
                self.on_paste(&text);
                self.voice.came = Some(Instant::now());
            }
            Err(Fail::Stopped) => {}
            Err(e) => self.voice_note(e.to_string()),
        }
        true
    }

    #[cfg(all(test, unix))]
    pub fn with_voice(mut self, mic: crate::voice::testutil::FakeMic, tools: Tools) -> App {
        self.voice = Voice { mic: Arc::new(mic), tools: Box::new(move || tools.clone()), ..Default::default() };
        self
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::testutil::enter;
    use super::super::Action;
    use super::*;
    use crate::turn::{Config, TurnEvent};
    use crate::vision::testutil::Fakes;
    use crate::voice::testutil::{installed, no_tools, tools, FakeMic};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    fn press(a: &mut App, code: KeyCode) -> Action {
        a.on_key(KeyEvent::new(code, KeyModifiers::NONE))
    }
    fn ctrl(a: &mut App, c: char) -> Action {
        a.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL))
    }
    fn until(a: &mut App, what: impl Fn(&App) -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while !what(a) {
            assert!(Instant::now() < end, "{:?} {:?}", a.voice(), a.blocks);
            std::thread::sleep(Duration::from_millis(5));
            a.tick_voice();
        }
    }
    fn on(a: &App) -> bool {
        matches!(a.voice(), Some(Phase::On { secs, .. }) if secs >= TOO_SOON)
    }
    /// An app whose user says `words`, and the light of its microphone.
    fn speaking(tag: &str, words: &str) -> (App, Fakes, Arc<AtomicBool>) {
        let (f, mic) = (installed(&format!("app-{}", tag), words), FakeMic::hearing(1.0));
        let light = mic.on.clone();
        (App::new(Config { chat: true, ..Default::default() }).with_voice(mic, tools(&f)), f, light)
    }

    #[test]
    fn the_words_go_to_the_cursor_and_are_not_sent() {
        for key in [KeyCode::Enter, KeyCode::Char(' ')] {
            let (mut a, _f, light) = speaking("cursor", " the lamp.\n");
            a.on_paste("Switch on, please");
            a.cursor = "Switch on".len();
            assert_eq!(ctrl(&mut a, 'r'), Action::None);
            until(&mut a, on);
            assert!(light.load(Ordering::SeqCst));
            // nothing is typed into the draft meanwhile, and the ending key does no more than that
            assert_eq!((press(&mut a, KeyCode::Char('x')), press(&mut a, key)), (Action::None, Action::None));
            until(&mut a, |a| !matches!(a.voice(), Some(Phase::On { .. })));
            assert!(!light.load(Ordering::SeqCst));
            // a second Enter, while it is read and right after it
            assert_eq!(press(&mut a, KeyCode::Enter), Action::None);
            until(&mut a, |a| a.voice().is_none());
            assert_eq!((press(&mut a, KeyCode::Enter), a.input.as_str(), a.cursor), (Action::None, "Switch on the lamp., please", 19));
            assert!(a.blocks.is_empty() && a.input_hist.is_empty() && !a.busy, "{:?}", a.blocks);
            a.voice.came = Some(Instant::now() - CONFIRM_PAUSE);
            assert_eq!(press(&mut a, KeyCode::Enter), Action::Submit("Switch on the lamp., please".into()));
        }
    }

    #[test]
    fn esc_and_ctrl_c_throw_it_away() {
        let (mut a, f, light) = speaking("esc", "words");
        for c in [KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)] {
            assert_eq!(enter(&mut a, "/voice"), Action::None);
            until(&mut a, on);
            a.on_paste("draft");
            assert_eq!(a.on_key(c), Action::None, "not the end of kestrel");
            until(&mut a, |a| a.voice().is_none());
            assert!(!light.load(Ordering::SeqCst) && a.input == "draft" && a.blocks.is_empty() && f.read("runs").is_empty());
        }
        // while it is read
        let f = f.add("whisper-cli", crate::voice::testutil::HANGS);
        ctrl(&mut a, 'r');
        until(&mut a, on);
        ctrl(&mut a, 'r');
        until(&mut a, |_| !f.read("dir").is_empty());
        press(&mut a, KeyCode::Char('!'));
        assert_eq!((press(&mut a, KeyCode::Esc), a.voice()), (Action::None, Some(Phase::Closing)));
        until(&mut a, |a| a.voice().is_none());
        assert!(a.input == "draft!" && a.blocks.is_empty() && crate::voice::testutil::gone(&f), "typing went on");
    }

    #[test]
    fn it_works_while_qwen_works() {
        let (mut a, _f, _) = speaking("busy", "And then?");
        a.start_turn("q");
        let blocks = a.blocks.len();
        assert_eq!((enter(&mut a, "/Voice "), a.input.as_str()), (Action::None, ""));
        until(&mut a, on);
        press(&mut a, KeyCode::Enter);
        until(&mut a, |a| a.voice().is_none());
        assert!(a.busy && a.queued().is_empty() && a.input == "And then?" && a.blocks.len() == blocks);
        a.voice.came = None;
        press(&mut a, KeyCode::Enter);
        assert_eq!(a.queued()[0].text, "And then?");
    }

    #[test]
    fn a_question_is_not_answered_by_the_key_that_ends_it() {
        let (mut a, _f, _) = speaking("question", "Words.");
        a.start_turn("q");
        ctrl(&mut a, 'r');
        until(&mut a, on);
        let (tx, rx) = std::sync::mpsc::channel();
        a.apply(TurnEvent::Confirm("click Pay".into(), tx));
        assert_eq!(press(&mut a, KeyCode::Enter), Action::None);
        until(&mut a, |a| a.voice().is_none());
        assert!(a.confirm.is_some() && rx.try_recv().is_err() && a.input == "Words.");
        assert_eq!(press(&mut a, KeyCode::Enter), Action::Confirm(false));
        // y and n work while the microphone is on
        ctrl(&mut a, 'r');
        until(&mut a, on);
        let (tx, rx) = std::sync::mpsc::channel();
        a.apply(TurnEvent::Confirm("click Pay".into(), tx));
        assert_eq!((press(&mut a, KeyCode::Char('n')), rx.try_recv()), (Action::Confirm(false), Ok(false)));
        assert!(on(&a));
    }

    #[test]
    fn what_is_wrong_is_said() {
        let f = installed("app-wrong", "[BLANK_AUDIO]");
        let said = |a: &App| format!("{:?} {:?}", a.notice, a.blocks.last());
        for busy in [false, true] {
            let new = |mic: FakeMic, t: Tools| {
                let mut a = App::new(Config::default()).with_voice(mic, t);
                if busy {
                    a.start_turn("q");
                }
                let blocks = a.blocks.len();
                enter(&mut a, "/voice");
                (a, blocks)
            };
            let (a, blocks) = new(FakeMic::hearing(1.0), no_tools());
            assert!(said(&a).contains("KESTREL_WHISPER_CLI") && said(&a).contains("KESTREL_WHISPER_MODEL") && a.voice().is_none(), "{}", said(&a));
            assert_eq!(a.blocks.len(), blocks + usize::from(!busy), "a running answer is not cut in two");
            let (mut a, _) = new(FakeMic { refuses: Some("The microphone is busy"), ..FakeMic::hearing(1.0) }, tools(&f));
            until(&mut a, |a| a.voice().is_none());
            assert!(said(&a).contains("microphone is busy"), "{}", said(&a));
            let (mut a, _) = new(FakeMic::hearing(1.0), tools(&f));
            until(&mut a, on);
            press(&mut a, KeyCode::Enter);
            until(&mut a, |a| a.voice().is_none());
            assert!(said(&a).contains("Nothing was understood") && a.input.is_empty(), "{}", said(&a));
        }
    }

    #[test]
    fn the_page_does_not_turn_on_the_microphone() {
        let f = installed("app-page", "x");
        let mic = FakeMic::hearing(1.0);
        let opened = mic.opened.clone();
        let mut a = App::new(Config { chat: true, ..Default::default() }).with_voice(mic, tools(&f)).for_page();
        assert_eq!(a.send_line("/voice"), Ok(Action::None));
        assert!(matches!(a.blocks.last(), Some(Block::Error(e)) if e.contains("microphone button")) && a.voice().is_none());
        assert_eq!(opened.load(Ordering::SeqCst), 0);
    }
}
