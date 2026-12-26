//! Asking an earlier question again, changed or not: the chat goes back to before it, then the question runs like any other.
//!
//! A question on the screen is no index into the history: that one is shortened by compacting, begins later than the file of
//! a resumed chat, and has nothing of a turn that failed at once. So each question that can be asked again has an entry here
//! that says where it stands in all three. What was done in the turns that go stays done: `/undo` and the files on the disk
//! do not change.

use super::{keys, paste, saved, App, Block};
use crate::harness::Turn;
use crate::turn::Past;

#[derive(Debug)]
pub(super) struct Asked {
    /// Never used twice, so that an old page cannot cut another turn than the one it shows.
    id: u64,
    /// Its place in `blocks`.
    pub(super) block: usize,
    /// Turns in the history before it.
    pub(super) before: usize,
    /// Bytes of the saved chat before it; 0 in the VM modes.
    saved: usize,
    /// `/see`: the image is gone.
    image: bool,
    /// It started a goal or went into one: no question that can be asked again by itself.
    goal: bool,
    /// It is a `/sure`, and commands cannot be edited.
    sure: bool,
    /// The history before it, if the chat was compacted while this turn ran: the summary can tell of the turn itself.
    whole: Option<Vec<Turn>>,
    /// `App::compacted` before it.
    compacted: usize,
    /// Changes of the notes before it. None: from an earlier session, which nobody can take back.
    notes: Option<usize>,
}

impl Asked {
    fn fixed(&self) -> bool {
        self.image || self.goal || self.sure
    }
}

impl App {
    /// The newest block is a question that starts now.
    pub(super) fn note_asked(&mut self) {
        let saved = self.cfg.mem().map_or(0, |m| m.chat_size());
        self.add_asked(self.history.len(), saved, false);
        let notes = self.cfg.mem().map(|m| m.changes());
        if let Some(a) = self.asked.last_mut() {
            a.notes = notes;
        }
    }

    /// The newest block is a question of this chat.
    pub(super) fn add_asked(&mut self, before: usize, saved: usize, image: bool) {
        self.asked_id += 1;
        let begins = |command: &str| matches!(self.blocks.last(), Some(Block::User(t)) if t.starts_with(command));
        let (goal, sure) = (self.goal_active() || begins(crate::goal::COMMAND), begins(crate::turn::SURE));
        self.asked.push(Asked { id: self.asked_id, block: self.blocks.len() - 1, before, saved, image, goal, sure, whole: None, compacted: self.compacted, notes: None });
    }

    /// `start_turn` for `/see`.
    pub fn start_see(&mut self, line: &str) {
        self.start_turn(line);
        if let Some(a) = self.asked.last_mut() {
            a.image = true;
        }
    }

    /// The first `n` blocks are gone.
    pub(super) fn drop_asked(&mut self, n: usize) {
        self.asked.retain(|a| a.block >= n);
        self.asked.iter_mut().for_each(|a| a.block -= n);
    }

    /// Before the first `turns` turns become a summary: they cannot be asked again.
    pub(super) fn compact_asked(&mut self, turns: usize) {
        let turns = turns.min(self.history.len());
        self.asked.retain(|a| a.before >= turns);
        self.asked.iter_mut().for_each(|a| a.before = a.before - turns + 1);
        // not for /compact, which has no question
        if let Some(a) = self.asked.last_mut().filter(|a| self.busy && a.block + 1 == self.turn_start) {
            a.whole.get_or_insert_with(|| self.history.clone());
        }
    }

    /// The number of the question in this block, if it can be edited.
    pub fn turn_at(&self, block: usize) -> Option<u64> {
        let i = self.asked.binary_search_by_key(&block, |a| a.block).ok()?;
        Some(&self.asked[i]).filter(|a| !a.fixed()).map(|a| a.id)
    }

    fn place(&self, turn: u64) -> Result<usize, String> {
        self.asked.iter().position(|a| a.id == turn && !a.fixed()).ok_or("This question cannot be edited any more.".into())
    }

    pub fn has_turn(&self, turn: u64) -> Result<(), String> {
        self.place(turn).map(drop)
    }

    /// The last question of this chat as the user typed it: files that it names are read again.
    pub fn last_question(&self) -> Option<(u64, String)> {
        let a = self.asked.last().filter(|a| !a.fixed())?;
        match &self.blocks[a.block] {
            Block::User(t) => Some((a.id, t.clone())),
            _ => None,
        }
    }

    pub fn can_regenerate(&self) -> bool {
        !self.busy && self.switching.is_none() && !self.cfg.no_model && self.goal_in_the_way().is_ok() && self.asked.last().is_some_and(|a| !a.fixed())
    }

    /// The text as it would be sent. Err: it cannot start a turn now.
    pub fn check_question(&self, text: &str) -> Result<String, String> {
        let text = paste::plain(text).trim().to_string();
        if text.is_empty() {
            return Err("The question is empty.".into());
        }
        if text.len() > paste::MAX_DRAFT {
            return Err(format!("The question is too long: a message can have at most {} KB.", paste::MAX_DRAFT / 1000));
        }
        let skill = crate::skills::command(&text).filter(|(_, q)| !q.is_empty());
        if let Some((name, _)) = skill {
            self.may_choose(name)?;
        }
        if (skill.is_none() && keys::command(&text).is_some()) || (!self.cfg.chat && saved::asked_to_save(&text).is_some()) {
            return Err("This is a command and no question. Send it as a new message.".into());
        }
        if self.cfg.no_model {
            return Err("No model is running. /model NAME starts one.".into());
        }
        self.names_a_file(&text).map_or(Ok(text), Err)
    }

    /// Back to before this question, on the screen, in the history and in the saved chat. The caller has checked that
    /// nothing runs. Err: nothing has changed.
    pub fn rewind(&mut self, turn: u64) -> Result<(), String> {
        self.goal_in_the_way()?;
        let i = self.place(turn)?;
        let goal = self.asked[i..].iter().any(|a| a.goal);
        if let Some(m) = self.cfg.mem() {
            let a = &self.asked[i];
            let gone: Vec<&str> = self.history[a.before.min(self.history.len())..].iter().map(|t| crate::attach::typed(&t.user)).collect();
            m.cut_chat(a.saved, &gone).map_err(|e| format!("The saved chat could not be cut, so nothing was changed: {}", e))?;
        }
        let a = self.asked.swap_remove(i);
        self.asked.truncate(i);
        self.blocks.truncate(a.block);
        match a.whole {
            // the questions before it count from the start of the whole history again
            Some(h) => {
                self.asked.iter_mut().for_each(|b| b.before = b.before + h.len() - a.before);
                self.history = h;
                self.compacted = a.compacted;
            }
            None => self.history.truncate(a.before),
        }
        // what Qwen noted because of a question that is no longer there
        let notes = a.notes.and_then(|n| self.cfg.mem().map(|m| m.take_back(n))).unwrap_or_default();
        if !notes.is_empty() {
            self.meta(format!("Saved notes are as before this question again: {}.", notes.join(", ")));
        }
        if self.cfg.past == Past::New {
            self.cfg.past = Past::Cut;
        }
        self.turn_start = self.blocks.len();
        self.top = None;
        self.vm_pages.clear();
        (self.last_usage, self.first_prompt) = (None, None);
        self.step_diff = None;
        self.clear_queue();
        self.goal_after_cut(goal);
        self.current_prompt.clear();
        self.packs_after_cut();
        // the line in the file can be cut off
        self.packs_saved = self.cfg.mem().and_then(|m| m.saved_packs()).map_or("[]".into(), |v| v.to_json());
        self.save_packs();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::{enter, is_error};
    use super::*;
    use crate::compact::MARK;
    use crate::memory::Memory;
    use crate::turn::{Config, TurnEvent};
    use std::path::{Path, PathBuf};

    fn page(tag: &str, chat: bool) -> App {
        let d = std::env::temp_dir().join(format!("kestrel-rewind-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        App::for_tests(Config { chat, memory: Some(Memory::open(d)), ..Default::default() }).for_page()
    }
    fn finish(a: &mut App, answer: &str) {
        let route = crate::harness::RouteDecision { route: "chat".into(), profile: "plain".into(), query: String::new(), needs_research: "none".into(), reason: String::new() };
        a.apply(TurnEvent::Finished { route, answer: answer.into() });
    }
    fn save(a: &App, q: &str, answer: &str) {
        if let Some(m) = a.cfg.mem() {
            m.save_turn(crate::attach::typed(q), answer, &[]).unwrap();
        }
    }
    /// A whole turn, saved by the worker before its end is told.
    fn ask(a: &mut App, q: &str) {
        a.start_turn(q);
        save(a, q, &format!("to {}", q));
        finish(a, &format!("to {}", q));
    }
    #[test]
    fn a_note_goes_with_the_question_that_it_came_from() {
        let mut a = page("notes", true);
        let note = |a: &App, text: &str| {
            let args = format!(r#"{{"name":"planet","text":"{}"}}"#, text);
            a.cfg.mem().unwrap().run(&crate::engine::ToolCall { id: "c".into(), name: "remember".into(), arguments: args }, false);
        };
        ask(&mut a, "one");
        ask(&mut a, "my planet is Mars");
        note(&a, "Mars");
        a.rewind(turn(&a, "my planet is Mars").unwrap()).unwrap();
        assert!(a.cfg.mem().unwrap().show("planet").is_err() && matches!(a.blocks.last(), Some(Block::Meta(t)) if t.contains("planet")), "{:?}", a.blocks.last());
        ask(&mut a, "my planet is Saturn");
        note(&a, "Saturn");
        ask(&mut a, "three");
        a.rewind(turn(&a, "three").unwrap()).unwrap();
        assert!(a.cfg.mem().unwrap().show("planet").unwrap().contains("Saturn") && !matches!(a.blocks.last(), Some(Block::Meta(_))));
    }

    fn users(a: &App) -> Vec<&str> {
        a.history.iter().map(|t| t.user.as_str()).collect()
    }
    /// The questions on the screen, and which of them can be edited.
    fn shown(a: &App) -> Vec<(&str, bool)> {
        a.blocks.iter().enumerate().filter_map(|(i, b)| if let Block::User(t) = b { Some((t.as_str(), a.turn_at(i).is_some())) } else { None }).collect()
    }
    fn turn(a: &App, q: &str) -> Option<u64> {
        a.blocks.iter().rposition(|b| matches!(b, Block::User(t) if t == q)).and_then(|i| a.turn_at(i))
    }
    fn chat_file(a: &App) -> String {
        let files: Vec<_> = std::fs::read_dir(a.cfg.memory.as_ref().unwrap().folder().join("chats")).into_iter().flatten().map(|f| f.unwrap().path()).collect();
        assert!(files.len() <= 1, "{:?}", files);
        files.first().map(|f| std::fs::read_to_string(f).unwrap()).unwrap_or_default()
    }

    #[test]
    fn everything_goes_back_to_before_the_question() {
        let mut a = page("back", true);
        ask(&mut a, "one");
        let (file, blocks) = (chat_file(&a), a.blocks.len());
        ask(&mut a, "two");
        enter(&mut a, "/status");
        ask(&mut a, "three");
        a.queue("later").unwrap();
        a.apply(TurnEvent::Usage { prompt_tokens: 9, completion_tokens: 1, secs: 1.0 });
        let (chat, two) = (a.chat_no(), turn(&a, "two").unwrap());
        a.rewind(two).unwrap();
        assert_eq!((users(&a), a.blocks.len(), chat_file(&a)), (vec!["one"], blocks, file));
        assert!(a.queued().is_empty() && a.last_usage.is_none() && a.turn_start == a.blocks.len());
        assert_eq!(a.chat_no(), chat, "it is the same chat, and its artifacts stay");
        ask(&mut a, "TWO");
        assert_eq!((users(&a), shown(&a)), (vec!["one", "TWO"], vec![("one", true), ("TWO", true)]));
        assert!(a.rewind(two).is_err() && a.has_turn(two).is_err(), "an old page cannot cut the new question");
        assert_eq!(users(&a).len(), 2);
    }

    #[test]
    fn a_sure_question_is_no_text_to_edit() {
        let mut a = page("sure", true);
        ask(&mut a, "one");
        ask(&mut a, "/sure two");
        assert!(shown(&a) == [("one", true), ("/sure two", false)] && !a.can_regenerate());
    }

    #[test]
    fn a_stopped_or_failed_question_can_be_edited() {
        let mut a = page("failed", true);
        ask(&mut a, "one");
        // nothing was done: neither the history nor the file has it
        a.start_turn("two");
        a.apply(TurnEvent::Error("stopped".into()));
        // steps were done
        a.start_turn("three");
        save(&a, "three", "(note)");
        a.apply(TurnEvent::Unfinished(Turn { user: "three".into(), assistant: "(note)".into() }));
        a.apply(TurnEvent::Error("x".into()));
        ask(&mut a, "four");
        assert!(shown(&a).iter().all(|s| s.1));
        a.rewind(turn(&a, "four").unwrap()).unwrap();
        assert_eq!((users(&a), chat_file(&a).lines().count()), (vec!["one", "three"], 2));
        assert_eq!(a.last_question().unwrap().1, "three");
        a.rewind(turn(&a, "three").unwrap()).unwrap();
        assert_eq!((users(&a), chat_file(&a).lines().count(), a.can_regenerate()), (vec!["one"], 1, true));
        a.rewind(turn(&a, "two").unwrap()).unwrap();
        assert_eq!((users(&a), chat_file(&a).lines().count(), shown(&a)), (vec!["one"], 1, vec![("one", true)]));
    }

    #[test]
    fn questions_inside_a_summary_cannot_be_edited() {
        let mut a = page("compact", true);
        for q in ["q0", "q1", "q2", "q3"] {
            ask(&mut a, q);
        }
        // /compact
        a.start_job();
        a.cfg.mem().unwrap().save_summary("SUM of q0 and q1");
        a.apply(TurnEvent::Compacted { turns: 2, summary: "SUM".into() });
        a.apply(TurnEvent::Idle);
        assert_eq!(shown(&a), [("q0", false), ("q1", false), ("q2", true), ("q3", true)]);
        ask(&mut a, "q4");
        a.rewind(turn(&a, "q3").unwrap()).unwrap();
        assert_eq!((users(&a), chat_file(&a).lines().count()), (vec![MARK, "q2"], 3));
        assert_eq!(a.compacted, 1, "the summary is still there");
        a.rewind(turn(&a, "q2").unwrap()).unwrap();
        assert_eq!((users(&a), a.can_regenerate()), (vec![MARK], false), "only the summary is left");
        assert_eq!(chat_file(&a).lines().count(), 2, "its turns stay in the file");
    }

    #[test]
    fn a_turn_that_compacted_the_chat_goes_with_its_summary() {
        let mut a = page("compactturn", true);
        for q in ["q0", "q1", "q2"] {
            ask(&mut a, q);
        }
        let file = chat_file(&a);
        a.start_turn("q3");
        for n in [1, 2] {
            a.cfg.mem().unwrap().save_summary("SUM");
            a.apply(TurnEvent::Compacted { turns: n, summary: "SUM with steps of q3".into() });
        }
        save(&a, "q3", "x");
        finish(&mut a, "x");
        assert_eq!(a.compacted, 2);
        assert_eq!((users(&a), shown(&a)), (vec![MARK, "q2", "q3"], vec![("q0", false), ("q1", false), ("q2", true), ("q3", true)]));
        a.rewind(turn(&a, "q3").unwrap()).unwrap();
        assert_eq!((users(&a), chat_file(&a)), (vec!["q0", "q1", "q2"], file));
        assert_eq!(a.compacted, 0, "its summaries are gone, too");
        // the one before it still means the right place
        a.rewind(turn(&a, "q2").unwrap()).unwrap();
        assert_eq!((users(&a), chat_file(&a).lines().count()), (vec!["q0", "q1"], 2));
        // the steps of the only question are summarised, too
        let mut a = page("compactfirst", true);
        a.start_turn("q");
        a.apply(TurnEvent::Compacted { turns: 0, summary: "SUM".into() });
        finish(&mut a, "x");
        a.rewind(turn(&a, "q").unwrap()).unwrap();
        assert!(a.history.is_empty());
    }

    #[test]
    fn questions_of_another_chat_or_about_an_image_cannot_be_edited() {
        let mut a = page("other", true);
        ask(&mut a, "old");
        let old = turn(&a, "old").unwrap();
        for m in ["/mode auto", "/mode chat"] {
            enter(&mut a, m);
            assert!(!is_error(&a) && shown(&a) == [("old", false)] && !a.can_regenerate(), "{}", m);
        }
        assert!(a.rewind(old).is_err() && a.last_question().is_none());
        ask(&mut a, "new");
        a.start_see("/see x.png why?");
        finish(&mut a, "a cat");
        assert_eq!(shown(&a), [("old", false), ("new", true), ("/see x.png why?", false)]);
        assert!(!a.can_regenerate() && a.last_question().is_none());
        a.rewind(turn(&a, "new").unwrap()).unwrap();
        assert_eq!((users(&a).len(), shown(&a)), (0, vec![("old", false)]));
        enter(&mut a, "/clear");
        assert!(shown(&a).is_empty() && !a.can_regenerate());
    }

    #[test]
    fn the_marks_move_when_the_oldest_blocks_go() {
        let mut a = page("many", true);
        ask(&mut a, "one");
        ask(&mut a, "two");
        while !shown(&a).is_empty() {
            a.meta("x");
        }
        assert!(!a.can_regenerate() && a.last_question().is_none(), "the question is not on the screen any more");
        ask(&mut a, "three");
        for _ in 0..200 {
            a.meta("x");
        }
        assert_eq!(shown(&a), [("three", true)]);
        a.rewind(turn(&a, "three").unwrap()).unwrap();
        assert_eq!((users(&a), shown(&a).len(), chat_file(&a).lines().count()), (vec!["one", "two"], 0, 2));
    }

    #[test]
    fn a_resumed_chat_is_cut_at_the_right_turn() {
        let mut a = page("resumed", true);
        let big = "word ".repeat(16_000);
        for i in 0..5 {
            a.cfg.mem().unwrap().save_turn(&format!("q{}", i), &big, &[]).unwrap();
        }
        a.cfg.mem().unwrap().save_summary("SUM");
        a.cfg.mem().unwrap().save_turn("what is this?", "a cat", &["image: a cat".into()]).unwrap();
        a.cfg.mem().unwrap().save_turn("last", "x", &[]).unwrap();
        let before = chat_file(&a);
        enter(&mut a, "/clear");
        enter(&mut a, "/resume 1");
        let left_out = 7 - a.history.len();
        assert!(left_out > 0 && a.cfg.past == Past::Resumed, "{:?}", a.blocks.last());
        assert_eq!(shown(&a).iter().filter(|s| !s.1).collect::<Vec<_>>(), [&("what is this?", false)]);
        ask(&mut a, "more");
        assert_eq!(a.last_question().unwrap().1, "more");
        a.rewind(turn(&a, "last").unwrap()).unwrap();
        assert!(!a.can_regenerate() && before.starts_with(&chat_file(&a)) && chat_file(&a).lines().count() == 7, "an image question is the last one now");
        // the first one on the screen: the turns that were left out stay in the file
        let first = users(&a)[0].to_string();
        a.rewind(turn(&a, &first).unwrap()).unwrap();
        assert!(a.history.is_empty() && before.starts_with(&chat_file(&a)) && chat_file(&a).lines().count() == left_out);
        assert_eq!(a.cfg.past, Past::Resumed, "still nobody knows");
        ask(&mut a, "again");
        assert_eq!(chat_file(&a).lines().count(), left_out + 1);
    }

    #[test]
    fn nothing_changes_when_the_file_cannot_be_cut() {
        let mut a = page("refused", true);
        ask(&mut a, "one");
        ask(&mut a, "two");
        a.queue("later").unwrap();
        // another kestrel went on with the same chat
        a.cfg.mem().unwrap().save_turn("not from here", "x", &[]).unwrap();
        let (file, blocks) = (chat_file(&a), a.blocks.len());
        let e = a.rewind(turn(&a, "two").unwrap()).unwrap_err();
        assert!(e.contains("nothing was changed"), "{}", e);
        assert_eq!((users(&a), a.blocks.len(), a.queued().len(), chat_file(&a), a.cfg.past), (vec!["one", "two"], blocks, 1, file, Past::New));
        assert!(turn(&a, "two").is_some());
    }

    #[test]
    fn only_a_new_chat_forgets_what_was_read() {
        let mut a = page("past", true);
        ask(&mut a, "one");
        assert_eq!(a.cfg.past, Past::New);
        a.rewind(turn(&a, "one").unwrap()).unwrap();
        assert!(a.history.is_empty() && a.cfg.past == Past::Cut);
        ask(&mut a, "one again");
        assert_eq!(a.cfg.past, Past::Cut);
        enter(&mut a, "/clear");
        assert_eq!(a.cfg.past, Past::New);
    }

    /// Every file below a folder with its bytes.
    fn all(d: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut v: Vec<_> = std::fs::read_dir(d).into_iter().flatten().flat_map(|e| {
            let p = e.unwrap().path();
            if p.is_dir() { all(&p) } else { vec![(p.clone(), std::fs::read(&p).unwrap())] }
        }).collect();
        v.sort();
        v
    }

    #[test]
    fn a_vm_mode_writes_nothing() {
        let mut a = page("vm", false);
        let root = a.cfg.memory.as_ref().unwrap().folder().to_path_buf();
        a.cfg.memory.as_ref().unwrap().remember("plan", "Of the laptop.").unwrap();
        let before = all(&root);
        assert!(!before.is_empty());
        for q in ["one", "two", "three"] {
            ask(&mut a, q);
        }
        a.apply(TurnEvent::Pages(vec![("http://a.onion/".into(), "t".into(), vec![], String::new())]));
        a.rewind(turn(&a, "two").unwrap()).unwrap();
        assert!(users(&a) == ["one"] && a.vm_pages.is_empty());
        a.rewind(a.last_question().unwrap().0).unwrap();
        assert!(a.history.is_empty() && all(&root) == before && !root.join("chats").exists());
    }

    #[test]
    fn a_question_is_checked_like_a_new_one() {
        let a = page("check", true);
        assert_eq!(a.check_question(" why\r\n\x1b[31mred @Cargo.toml ").as_deref(), Ok("why\nred @Cargo.toml"));
        assert!(a.check_question("/usr/lib/x.py: error").is_ok() && a.check_question("save this as x").is_ok());
        for bad in ["", " \n", "/clear", "/mode dark", "/nonsense", &"x".repeat(paste::MAX_DRAFT + 1)] {
            assert!(a.check_question(bad).is_err(), "{:.20}", bad);
        }
        let mut a = page("checkvm", false);
        // tests run in tui/
        assert!(a.check_question("what is @Cargo.toml").unwrap_err().contains("laptop mode") && a.check_question("save this as x").is_err());
        a.cfg.no_model = true;
        assert!(a.check_question("why?").is_err() && !a.can_regenerate());
    }

    #[test]
    fn the_last_question_is_the_text_that_was_typed() {
        let mut a = page("typed", true);
        a.start_turn("sum up @a.txt");
        a.apply(TurnEvent::Attached("sum up @a.txt and its old text".into()));
        assert!(!a.can_regenerate(), "it still runs");
        finish(&mut a, "x");
        assert_eq!((a.can_regenerate(), a.last_question().unwrap().1.as_str()), (true, "sum up @a.txt"));
    }
}
