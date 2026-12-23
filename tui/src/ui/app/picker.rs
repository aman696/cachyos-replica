//! The list of files over the input line while the user writes `@path`.

use super::App;
use crate::attach;
use crate::turn::ToolScope;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

const SHOWN: usize = 8;
/// A list older than this is made again for the next @.
const FRESH: Duration = Duration::from_secs(15);

#[derive(Default)]
pub struct Picker {
    /// All files of the working folder; None: never listed.
    files: Option<Vec<String>>,
    listed: Option<Instant>,
    /// The thread that lists them: a big folder takes a while.
    coming: Option<Receiver<Vec<String>>>,
    /// Where the @ is that is being written; None: nothing is shown.
    start: Option<usize>,
    /// The @ for which the user closed the list.
    closed: Option<usize>,
    pub hits: Vec<String>,
    pub chosen: usize,
}

impl Picker {
    pub fn open(&self) -> bool {
        !self.hits.is_empty()
    }

    /// Not every file is in the list.
    pub fn partial(&self) -> bool {
        self.files.as_ref().is_some_and(|f| f.len() >= attach::LIST_MAX)
    }

    fn close(&mut self) {
        (self.start, self.chosen) = (None, 0);
        self.hits.clear();
    }

    fn list(&mut self) {
        if self.coming.is_some() || self.listed.is_some_and(|t| t.elapsed() < FRESH) {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.coming = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(attach::list(&super::saved::cwd()));
        });
    }
}

impl App {
    /// Files of the laptop go only to a chat that has the laptop's tools.
    pub(super) fn may_attach(&self) -> bool {
        self.cfg.chat && self.cfg.tools == ToolScope::Full
    }

    /// A key for the open list. False: it is an ordinary key.
    pub(super) fn picker_key(&mut self, key: KeyEvent) -> bool {
        if !self.picker.open() || key.modifiers != KeyModifiers::NONE {
            return false;
        }
        let n = self.picker.hits.len();
        match key.code {
            KeyCode::Up => self.picker.chosen = (self.picker.chosen + n - 1) % n,
            KeyCode::Down => self.picker.chosen = (self.picker.chosen + 1) % n,
            KeyCode::Esc => {
                self.picker.closed = self.picker.start;
                self.picker.close();
            }
            KeyCode::Tab | KeyCode::Enter => self.insert_chosen(),
            _ => return false,
        }
        true
    }

    fn insert_chosen(&mut self) {
        if let (Some(start), Some(path)) = (self.picker.start, self.picker.hits.get(self.picker.chosen)) {
            // the rest of the word behind the cursor goes, too
            let rest = &self.input[self.cursor..];
            let end = self.cursor + rest.find(char::is_whitespace).unwrap_or(rest.len());
            let space = if self.input[end..].is_empty() { " " } else { "" };
            let text = attach::token(path) + space;
            self.input.replace_range(start..end, &text);
            self.cursor = start + text.len();
        }
        self.picker.close();
    }

    /// After a key that changed the draft (`wrote`) or not. Going through the draft or the history opens no list: Up and
    /// Down would not get out of it again.
    pub(super) fn update_picker(&mut self, wrote: bool) {
        let at = attach::at_cursor(&self.input, self.cursor).filter(|_| self.may_attach()).map(|(i, q)| (i, q.to_string()));
        if self.picker.closed.is_some() && at.as_ref().map(|a| a.0) != self.picker.closed {
            self.picker.closed = None;
        }
        let Some((start, query)) = at.filter(|(i, _)| wrote && self.picker.closed != Some(*i)) else { return self.picker.close() };
        if self.picker.start != Some(start) {
            self.picker.list();
        }
        self.picker.close();
        self.picker.start = Some(start);
        let hits = self.picker.files.as_ref().map(|f| attach::best(f, &query, SHOWN)).unwrap_or_default();
        // written out in full: Enter sends
        if hits.first() != Some(&query) {
            self.picker.hits = hits;
        }
    }

    /// Has the list of files arrived? True: draw again.
    pub fn tick_picker(&mut self) -> bool {
        let Some(files) = self.picker.coming.as_ref().and_then(|rx| rx.try_recv().ok()) else { return false };
        self.picker.coming = None;
        self.picker.listed = Some(Instant::now());
        let first = self.picker.files.replace(files).is_none();
        // an old list stays while it is shown: the choice must not move under the user's finger
        let waits = first && self.picker.start.is_some();
        if waits {
            self.update_picker(true);
        }
        waits
    }

    #[cfg(test)]
    pub fn with_files(mut self, files: &[&str]) -> App {
        self.picker.files = Some(files.iter().map(|f| f.to_string()).collect());
        self.picker.listed = Some(Instant::now());
        self
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Action, Block};
    use super::*;
    use crate::turn::Config;

    fn app() -> App {
        App::new(Config { chat: true, ..Default::default() }).with_files(&["Cargo.toml", "src/main.rs", "src/my view.rs", "docs/größe.md"])
    }
    fn key(a: &mut App, c: KeyCode) -> Action {
        a.on_key(KeyEvent::new(c, KeyModifiers::NONE))
    }
    fn write(a: &mut App, s: &str) {
        for c in s.chars() {
            key(a, KeyCode::Char(c));
        }
    }

    #[test]
    fn enter_and_tab_insert_then_enter_sends() {
        for k in [KeyCode::Enter, KeyCode::Tab] {
            let mut a = app();
            write(&mut a, "zwei\nlook at @main");
            assert_eq!(a.picker.hits, ["src/main.rs"]);
            assert_eq!(key(&mut a, k), Action::None);
            assert_eq!(a.input, "zwei\nlook at @src/main.rs ");
            assert!(!a.picker.open() && a.cursor == a.input.len());
            assert_eq!(key(&mut a, KeyCode::Enter), Action::Submit("zwei\nlook at @src/main.rs".into()));
        }
        // a path written out in full needs no second Enter
        let mut a = app();
        write(&mut a, "@Cargo.toml");
        assert!(matches!(key(&mut a, KeyCode::Enter), Action::Submit(_)));
    }

    #[test]
    fn up_and_down_choose() {
        let mut a = app();
        a.input_hist = vec!["old".into()];
        write(&mut a, "ü @");
        assert_eq!(a.picker.hits.len(), 4);
        key(&mut a, KeyCode::Up);
        assert_eq!(a.picker.chosen, 3, "around the end");
        key(&mut a, KeyCode::Down);
        key(&mut a, KeyCode::Down);
        key(&mut a, KeyCode::Down);
        key(&mut a, KeyCode::Tab);
        assert_eq!(a.input, "ü @\"src/my view.rs\" ");
        // in the middle of the text, over the rest of the word
        let mut a = app();
        a.input = "a @grin b".into();
        a.cursor = 4;
        write(&mut a, "ö");
        key(&mut a, KeyCode::Tab);
        assert_eq!((a.input.as_str(), &a.input[a.cursor..]), ("a @docs/größe.md b", " b"));
    }

    #[test]
    fn esc_closes_only_the_list() {
        let mut a = app();
        a.start_turn("q");
        write(&mut a, "@src");
        assert!(a.picker.open());
        assert_eq!(key(&mut a, KeyCode::Esc), Action::None, "the turn goes on");
        assert!(!a.picker.open() && a.input == "@src");
        write(&mut a, "/");
        assert!(!a.picker.open(), "stays closed for this @");
        assert_eq!(key(&mut a, KeyCode::Esc), Action::Cancel);
        write(&mut a, " @m");
        assert!(a.picker.open(), "the next one opens it again");
    }

    #[test]
    fn opens_only_while_an_at_word_is_written() {
        let mut a = app();
        for s in ["me@main", "@nosuchfile", "@main x"] {
            a.input.clear();
            a.cursor = 0;
            write(&mut a, s);
            assert!(!a.picker.open(), "{}", s);
        }
        a.input.clear();
        a.cursor = 0;
        a.on_paste("@main");
        assert!(!a.picker.open());
        assert!(matches!(key(&mut a, KeyCode::Enter), Action::Submit(_)), "a paste stays as it is");
        key(&mut a, KeyCode::Up);
        assert!(a.input == "@main" && !a.picker.open(), "from the history");
        write(&mut a, "x");
        key(&mut a, KeyCode::Backspace);
        assert!(a.picker.open());
        key(&mut a, KeyCode::Left);
        assert!(!a.picker.open());
    }

    #[test]
    fn a_late_list_opens_it() {
        let mut a = app();
        (a.picker.files, a.picker.listed) = (None, None);
        write(&mut a, "@mai");
        assert!(!a.picker.open(), "typing does not wait");
        let (tx, rx) = mpsc::channel();
        a.picker.coming = Some(rx);
        assert!(!a.tick_picker());
        tx.send(vec!["src/main.rs".to_string()]).unwrap();
        assert!(a.tick_picker() && a.picker.hits == ["src/main.rs"]);
    }

    #[test]
    fn laptop_files_stay_out_of_the_vm_and_limited_tools() {
        // the folder of the tests is tui/
        for cfg in [Config::default(), Config { chat: true, tools: ToolScope::Web, ..Default::default() }, Config { chat: true, tools: ToolScope::Readonly, ..Default::default() }] {
            let mut a = App::new(cfg).with_files(&["Cargo.toml"]);
            write(&mut a, "see @Carg");
            assert!(!a.picker.open());
            write(&mut a, "o.toml");
            assert_eq!(key(&mut a, KeyCode::Enter), Action::None);
            assert!(matches!(a.blocks.last(), Some(Block::Error(e)) if e.contains("Cargo.toml") && e.contains("laptop mode")), "{:?}", a.blocks);
            assert_eq!(a.input, "see @Cargo.toml", "the draft stays");
            a.input.clear();
            a.cursor = 0;
            write(&mut a, "ask @aman");
            assert!(matches!(key(&mut a, KeyCode::Enter), Action::Submit(_)));
        }
    }
}
