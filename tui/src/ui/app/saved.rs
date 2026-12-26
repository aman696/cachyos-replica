//! Slash commands for what is kept: `/undo`, `/resume`, `/memory` and `/dossier`, and for what goes elsewhere: `/copy` and
//! `/handoff`.

use super::{rules, Action, App, Block};
use crate::handoff::{self, Draft};
use crate::memory::Memory;
use crate::turn::Past;

pub(super) const NO_CHANGES: &str = "No file changes to show or undo in this chat.";

pub(super) fn cwd() -> std::path::PathBuf {
    std::env::current_dir().unwrap_or_default()
}

impl App {
    pub(super) fn undo(&mut self, arg: &str) {
        if !matches!(arg, "" | "force") {
            return self.push(Block::Error("Usage: /undo, /undo force".into()));
        }
        let Some(s) = self.undo.last() else { return self.meta(NO_CHANGES) };
        match s.undo(&cwd(), arg == "force") {
            Ok(files) => {
                self.undo.pop();
                if std::mem::take(&mut self.fresh_changes) {
                    self.note_failure(crate::learn::Kind::Undo, "");
                }
                let files = files.join(", ");
                // or Qwen would go on as if its changes were still there
                if let Some(t) = self.history.last_mut() {
                    t.assistant.push_str(&format!("\n\n[Afterwards the user undid file changes with /undo: {}]", files));
                }
                self.meta(format!("Undone: {}. Files that a script changed by itself are not covered. {} more turns can be undone.", files, self.undo.len()));
            }
            Err(e) => self.push(Block::Error(e)),
        }
    }

    pub(super) fn resume(&mut self, arg: &str) {
        let Some(m) = &mut self.cfg.memory else { return self.push(Block::Error("There is no memory folder to resume from.".into())) };
        let words = !arg.is_empty() && arg.parse::<usize>().is_err() && !m.has_chat(arg);
        if arg.is_empty() || words {
            let chats = if words { m.find_chats(arg) } else { m.chats() };
            if words && chats.is_empty() {
                return self.push(Block::Error(format!("No saved chat with \"{}\". /resume lists the newest ones.", arg)));
            }
            self.listed = chats.iter().map(|c| c.name.clone()).collect();
            let list: String = chats
                .iter()
                .enumerate()
                .map(|(i, c)| format!("{}  {}  {} turns  {}\n", i + 1, c.time, c.turns, c.title))
                .collect();
            return self.meta(if list.is_empty() { "No saved chats yet.".into() } else { format!("Saved chats (UTC), {} first:\n{}Go on with one: /resume NUMBER. Search all: /resume WORDS", if words { "best match" } else { "newest" }, list) });
        }
        if self.listed.is_empty() {
            self.listed = m.chats().into_iter().map(|c| c.name).collect();
        }
        let name = match arg.parse::<usize>() {
            Ok(n) => n.checked_sub(1).and_then(|i| self.listed.get(i)).cloned().unwrap_or(arg.to_string()),
            Err(_) => arg.to_string(),
        };
        if let Err(e) = self.resume_named(&name) {
            self.push(Block::Error(e));
        }
    }

    /// The caller has checked the mode and the tools.
    pub(super) fn resume_named(&mut self, name: &str) -> Result<(), String> {
        let (turns, left_out) = self.cfg.memory.as_mut().ok_or("There is no memory folder to resume from.")?.resume(name)?;
        self.give_back();
        self.undo.clear();
        self.listed.clear();
        self.clear_blocks();
        self.begin_chat();
        self.cfg.past = Past::Resumed;
        self.left_out = left_out;
        self.cfg.load_project();
        let old = if left_out > 0 { format!(" The {} oldest turns are left out; Qwen can look them up.", left_out) } else { String::new() };
        let what = format!("Resumed the chat {} with {} turns.{}", name, turns.len(), old);
        if self.gui {
            self.show_turns(what, &turns, left_out);
        } else {
            self.meta(format!("{} It ended with:", what));
            if let Some(t) = turns.last().cloned() {
                if t.user != crate::goal::GO_ON {
                    self.push(Block::User(t.user));
                }
                self.push(Block::Answer(t.assistant));
            }
        }
        self.history = turns;
        self.load_goal();
        self.load_packs();
        Ok(())
    }

    pub(super) fn memory(&mut self, arg: &str) {
        let m = match rules::memory(&self.cfg) {
            Ok(m) => m,
            Err(e) => return self.push(Block::Error(e)),
        };
        let res = match arg.split_once(' ').unwrap_or((arg, "")) {
            ("", _) => {
                let notes = note_list(m);
                Ok(format!("{}Files (notes and all chats): {}", notes, m.folder().display()))
            }
            ("show", n) => m.show(n),
            ("forget", n) => m.forget(n),
            _ => Err("Usage: /memory, /memory show NAME, /memory forget NAME".into()),
        };
        match res {
            Ok(t) => self.meta(t),
            Err(e) => self.push(Block::Error(e)),
        }
    }

    /// Laptop mode only, checked by run_slash.
    /// The last turn with an answer: not one that was stopped or failed.
    fn last_answered(&self) -> Option<&crate::harness::Turn> {
        self.history.iter().rfind(|t| !t.assistant.starts_with(crate::turn::UNFINISHED))
    }

    pub(super) fn copy(&mut self, arg: &str) {
        let answer = self.last_answered().filter(|t| t.user != crate::compact::MARK && !t.assistant.trim().is_empty()).map(|t| crate::sanitize::clean(&t.assistant));
        let (what, text) = match (arg, answer) {
            ("" | "code", None) => return self.push(Block::Error("There is no answer to copy in this chat.".into())),
            ("", Some(a)) => ("the last answer", a),
            ("code", Some(a)) => match handoff::last_code(&a) {
                Some(c) => ("the last code block", c),
                None => return self.push(Block::Error("The last answer has no code block.".into())),
            },
            _ => return self.push(Block::Error("Usage: /copy, /copy code".into())),
        };
        match self.clipboard.copy(&text) {
            Ok(()) => self.meta(format!("Copied {} ({} characters).", what, text.chars().count())),
            Err(e) => self.push(Block::Error(format!("Not copied: {}.", e))),
        }
    }

    /// A short chat is handed over at once; for a long one Qwen writes a summary first.
    pub(super) fn handoff(&mut self, question: &str) -> Action {
        // Text from the VM must not get to a cloud AI, and limited tools are for text that nobody has looked at.
        if let Err(e) = rules::laptop_with_all_tools(&self.cfg, "handoff") {
            self.push(Block::Error(e));
            return Action::None;
        }
        let diff = self.undo.last().map(|s| s.diff(&cwd())).unwrap_or_default();
        let Some(draft) = Draft::new(question, diff, &self.history) else {
            self.push(Block::Error("There is nothing to hand over in this chat yet.".into()));
            return Action::None;
        };
        if handoff::needs_summary(&self.history) {
            return Action::Handoff(Box::new(draft));
        }
        match handoff::finish(&handoff::turns(&self.history), &draft, self.cfg.mem(), &self.clipboard) {
            Ok(s) => self.meta(s),
            Err(e) => self.push(Block::Error(e)),
        }
        Action::None
    }

    /// The last answer as a dossier.
    pub(super) fn save_dossier(&self, name: &str) -> Result<String, String> {
        let m = rules::dossiers(&self.cfg)?;
        let t = self.last_answered().filter(|t| t.user != crate::compact::MARK && !t.assistant.trim().is_empty());
        let t = t.ok_or("There is no answer to save in this chat. Ask something first; after /compact, old answers are only a summary.")?;
        let asked = crate::attach::typed(&t.user);
        let mut body = format!("## Question\n\n{}\n\n## Answer\n\n{}", asked.trim(), t.assistant.trim());
        if !self.cfg.chat {
            // The files of the research are gone by now.
            add_pages(&mut body, &self.vm_pages);
        }
        let q: String = asked.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(80).collect();
        m.save_dossier(name, &body, &answer_sources(&t.assistant)).map(|r| format!("{} It holds the answer to: {}", r, q))
    }

    /// In a VM mode "save this as NAME" keeps the last answer. None: the text asks for something else.
    pub(super) fn save_by_words(&mut self, text: &str) -> Option<()> {
        let mut name = asked_to_save(text)?;
        if name.is_empty() {
            let q = self.last_answered().map(|t| crate::attach::typed(&t.user).to_string()).unwrap_or_default();
            name = q.split_whitespace().take(6).collect::<Vec<_>>().join(" ");
        }
        self.push(Block::User(text.to_string()));
        match self.save_dossier(if name.is_empty() { "answer" } else { &name }) {
            Ok(t) => self.meta(t),
            Err(e) => self.push(Block::Error(e)),
        }
        Some(())
    }

    /// The chat of laptop mode never holds VM research: `/mode chat` starts a new one.
    pub(super) fn dossier(&mut self, arg: &str) {
        let m = match rules::dossiers(&self.cfg) {
            Ok(m) => m,
            Err(e) => return self.push(Block::Error(e)),
        };
        let (cmd, name) = arg.split_once(char::is_whitespace).map_or((arg, ""), |(c, n)| (c, n.trim()));
        let res = match (cmd, name) {
            ("" | "list", "") => Ok(Some(m.dossiers()).filter(|l| !l.is_empty()).unwrap_or("No dossiers yet. Keep the last answer with /dossier save NAME".into())),
            ("show", n) if !n.is_empty() => m.show_dossier(n),
            ("save", n) if !n.is_empty() => self.save_dossier(n),
            _ => Err("Usage: /dossier, /dossier save NAME, /dossier show NAME".into()),
        };
        match res {
            Ok(t) => self.meta(t),
            Err(e) => self.push(Block::Error(e)),
        }
    }
}

/// Bytes of page text that a saved answer from a VM mode takes along.
const PAGES_CAP: usize = 150_000;

fn add_pages(body: &mut String, pages: &[crate::turn::Page]) {
    let mut left = PAGES_CAP;
    let mut out = 0;
    for (url, text, _, title) in pages {
        if text.len() > left {
            out += 1;
            continue;
        }
        left -= text.len();
        let head = if title.trim().is_empty() { url } else { title };
        body.push_str(&format!("\n\n## Page: {}\n\n{}\n\n{}", head.trim(), url, text.trim()));
    }
    if out > 0 {
        body.push_str(&format!("\n\n(Too long to keep: {} more page{}.)", out, if out == 1 { "" } else { "s" }));
    }
}

/// "save this", "Please save the results as pi zero": the name, empty without one. None when the text is anything else,
/// so that a question that only begins with "save" still goes to Qwen.
pub(super) fn asked_to_save(text: &str) -> Option<String> {
    const BEFORE: [&str; 11] = ["ok", "okay", "yes", "and", "now", "hey", "qwen", "please", "pls", "can", "you"];
    const WHAT: [&str; 25] = [
        "this", "it", "that", "these", "those", "the", "my", "all", "last", "answer", "answers", "result", "results", "research", "page", "pages", "finding", "findings", "notes", "of", "for", "me", "please",
        "to", "disk",
    ];
    let mut words = text.trim().trim_end_matches(['.', '!', '?']).split_whitespace().peekable();
    let plain = |w: &str| w.trim_matches([',', ':']).to_lowercase();
    while words.next_if(|w| BEFORE.contains(&plain(w).as_str())).is_some() {}
    if !matches!(plain(words.next()?).as_str(), "save" | "keep" | "store") {
        return None;
    }
    let mut what = 0;
    while words.next_if(|w| WHAT.contains(&plain(w).as_str())).is_some() {
        what += 1;
    }
    match words.next() {
        None if what > 0 => Some(String::new()),
        Some(w) if what > 0 && matches!(plain(w).as_str(), "as" | "under" | "named" | "called") => {
            let name = words.collect::<Vec<_>>().join(" ");
            let name = name.trim_matches(['"', '\'', '`', ' ']).to_string();
            (!name.is_empty() && name.len() <= 80).then_some(name)
        }
        _ => None,
    }
}

/// The notes as `/memory` shows them.
pub(crate) fn note_list(m: &Memory) -> String {
    Some(m.list()).filter(|l| !l.is_empty()).unwrap_or("No notes yet.\n".into())
}

/// The links of the "Sources:" list of an answer, or all its links without such a list. Pages that Qwen did not open
/// (under "Not read" or in the note of cite.rs) are no sources.
fn answer_sources(answer: &str) -> Vec<String> {
    use crate::cite;
    let (text, careful) = answer.split_once(cite::CAREFUL).unwrap_or((answer, ""));
    let unopened = cite::urls(careful);
    let mut pos = 0;
    let mut list = None;
    for line in text.split_inclusive('\n') {
        let head = line.trim_start_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
        if head.strip_prefix("sources").is_some_and(|r| r.trim_start_matches(['*', '_', ' ']).starts_with(':') || r.trim_matches(['*', '_', ' ', '\r', '\n']).is_empty()) {
            list = Some(&text[pos..]);
        }
        pos += line.len();
    }
    let listed = list.map(|l| cite::unread(l, &unopened, "")).unwrap_or_default();
    if listed.is_empty() { cite::unread(text, &unopened, "") } else { listed }
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::testutil::{app, enter, is_error, last};
    use super::*;
    use crate::clipboard::testutil::FakeClip;
    use crate::harness::Turn;
    use crate::turn::{Config, ToolScope, TurnEvent};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    #[test]
    fn slash_compact_and_memory() {
        let enter = |a: &mut App, t: &str| {
            a.set_input(t.into());
            a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
        };
        let last = |a: &App| format!("{:?}", a.blocks.last().unwrap());
        let d = std::env::temp_dir().join(format!("kestrel-appmem-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let mut a = App::new(Config { chat: true, memory: Some(crate::memory::Memory::open(d)), ..Default::default() });
        assert_eq!(enter(&mut a, "/compact"), Action::None);
        assert!(last(&a).contains("too short"), "{}", last(&a));
        a.history = vec![Turn { user: "q".into(), assistant: "a".into() }; 5];
        assert_eq!(enter(&mut a, "/compact"), Action::Compact);
        a.cfg.memory.as_ref().unwrap().remember("editor", "Uses helix.").unwrap();
        enter(&mut a, "/memory");
        assert!(last(&a).contains("editor"), "{}", last(&a));
        enter(&mut a, "/memory show editor");
        assert!(last(&a).contains("Uses helix."), "{}", last(&a));
        enter(&mut a, "/memory forget editor");
        assert!(a.cfg.memory.as_ref().unwrap().list().is_empty());
    }

    fn change(a: &mut App, f: &std::path::Path, text: &str) {
        let mut s = crate::undo::Snapshot::default();
        s.record(f);
        std::fs::write(f, text).unwrap();
        a.apply(TurnEvent::Files(s.finish().unwrap()));
    }

    #[test]
    fn diff_and_undo_go_back_turn_by_turn() {
        let mut a = app(false, true, "undo");
        for c in ["/diff", "/undo"] {
            enter(&mut a, c);
            assert!(last(&a).contains("No file changes"), "{}", last(&a));
        }
        let f = std::env::temp_dir().join(format!("kestrel-appundo-{}", std::process::id()));
        std::fs::write(&f, "v0\n").unwrap();
        for i in 1..=12 {
            change(&mut a, &f, &format!("v{}\n", i));
        }
        enter(&mut a, "/diff");
        assert!(last(&a).contains("-v11") && last(&a).contains("+v12"), "{}", last(&a));
        enter(&mut a, "/undo");
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "v11\n");
        assert!(last(&a).contains("kestrel-appundo") && a.history.last().unwrap().assistant.contains("undid"), "Qwen is told");
        std::fs::write(&f, "mine").unwrap();
        enter(&mut a, "/undo");
        assert!(is_error(&a) && std::fs::read_to_string(&f).unwrap() == "mine");
        enter(&mut a, "/undo force");
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "v10\n");
        for _ in 0..20 {
            enter(&mut a, "/undo");
        }
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "v2\n", "ten turns are kept");
        let _ = std::fs::remove_file(&f);
    }

    #[test]
    fn undo_ends_with_the_chat_and_the_mode() {
        let f = std::env::temp_dir().join(format!("kestrel-appundo2-{}", std::process::id()));
        for c in ["/clear", "/mode auto"] {
            let mut a = app(false, true, "undoend");
            change(&mut a, &f, c);
            enter(&mut a, c);
            if !a.cfg.chat {
                for c in ["/undo", "/diff"] {
                    enter(&mut a, c);
                    assert!(is_error(&a), "laptop mode only");
                }
                enter(&mut a, "/mode chat");
            }
            enter(&mut a, "/undo");
            assert!(last(&a).contains("No file changes") && f.exists());
        }
        let _ = std::fs::remove_file(&f);
    }

    #[test]
    fn resume_lists_and_loads_chats() {
        let mut a = app(false, true, "resume");
        enter(&mut a, "/resume");
        assert!(last(&a).contains("No saved chats"));
        for (q, ans) in [("build the rover", "Motor pin 17."), ("next?", "Wheels.")] {
            a.cfg.memory.as_ref().unwrap().save_turn(q, ans, &[]).unwrap();
        }
        enter(&mut a, "/clear");
        enter(&mut a, "/resume");
        assert!(last(&a).contains("1  ") && last(&a).contains("build the rover") && last(&a).contains("2 turns"), "{}", last(&a));
        enter(&mut a, "/resume 7");
        assert!(is_error(&a) && a.history.is_empty());
        enter(&mut a, "/resume zebra");
        assert!(is_error(&a) && last(&a).contains("zebra"));
        enter(&mut a, "/resume rovers motor");
        assert!(last(&a).contains("best match first") && last(&a).contains("1  "), "{}", last(&a));
        for odd in ["/resume 0", "/resume 2", "/resume -1", "/resume #1", "/resume the", "/resume ../memory/x", "/resume 99999999999999999999999"] {
            enter(&mut a, odd);
            assert!(is_error(&a) && a.history.is_empty(), "{}: {}", odd, last(&a));
        }
        enter(&mut a, "/resume 1");
        assert_eq!(a.history.len(), 2);
        assert_eq!(a.history[0].assistant, "Motor pin 17.");
        assert!(a.blocks.iter().any(|b| matches!(b, Block::Answer(t) if t == "Wheels.")), "{:?}", a.blocks);
        enter(&mut a, "/mode auto");
        enter(&mut a, "/resume 1");
        assert!(is_error(&a), "laptop mode only");
    }

    #[test]
    fn copy_takes_the_last_answer_or_its_code() {
        let f = FakeClip::working("copy");
        let mut a = app(false, true, "copy");
        a.clipboard = f.clipboard();
        a.history.push(Turn { user: "q".into(), assistant: "Run\n```sh\nls -l\n```\nnow".into() });
        enter(&mut a, "/copy");
        assert!(f.got() == "Run\n```sh\nls -l\n```\nnow" && last(&a).contains("the last answer (23 characters)"), "{}", last(&a));
        enter(&mut a, "/COPY code");
        assert!(f.got() == "ls -l" && !is_error(&a), "{}", last(&a));
        a.history.push(Turn { user: "q".into(), assistant: "plain".into() });
        for (c, why) in [("/copy code", "no code block"), ("/copy all", "Usage")] {
            enter(&mut a, c);
            assert!(is_error(&a) && last(&a).contains(why), "{}", last(&a));
        }
        assert_eq!(f.got(), "ls -l");
        a.history.push(Turn { user: "q".into(), assistant: format!("{}; the user stopped it.)", crate::turn::UNFINISHED) });
        enter(&mut a, "/copy");
        assert_eq!(f.got(), "plain", "a stopped turn is no answer");
        a.clipboard = Default::default();
        enter(&mut a, "/copy");
        assert!(is_error(&a) && last(&a).contains("no clipboard program"), "{}", last(&a));
        a.history.clear();
        enter(&mut a, "/copy");
        assert!(is_error(&a) && last(&a).contains("no answer"));
    }

    #[test]
    fn a_short_handoff_is_made_at_once_and_a_long_one_by_qwen() {
        let f = FakeClip::working("handoffcmd");
        let mut a = app(false, true, "handoffcmd");
        a.clipboard = f.clipboard();
        change(&mut a, &f.0.join("x.txt"), "new\n");
        assert_eq!(enter(&mut a, "/handoff Why  is it slow?"), Action::None);
        assert!(!is_error(&a) && last(&a).contains("0 lines removed"), "{}", last(&a));
        assert!(f.got().contains("+new") && f.got().ends_with("Why  is it slow?"), "{}", f.got());
        assert_eq!(a.history.len(), 3, "Qwen does not see it");
        a.history.push(Turn { user: "the last one".into(), assistant: "a".repeat(13_000) });
        let Action::Handoff(d) = enter(&mut a, "/handoff") else { panic!("{}", last(&a)) };
        assert!(d.question == "the last one" && d.diff.contains("+new"));
        a.history.clear();
        assert_eq!(enter(&mut a, "/handoff x"), Action::None);
        assert!(is_error(&a));
    }

    #[test]
    fn nothing_of_the_vm_or_a_limited_session_is_copied() {
        let f = FakeClip::working("refused");
        for long in [false, true] {
            for mode in ["auto", "direct", "web", "dark", "tools"] {
                let mut a = app(false, false, "refused");
                if mode == "tools" {
                    (a.cfg.chat, a.cfg.tools) = (true, if long { ToolScope::Web } else { ToolScope::None });
                } else {
                    enter(&mut a, &format!("/mode {}", mode));
                    assert!(!is_error(&a) && a.mode_label() == mode);
                }
                a.clipboard = f.clipboard();
                a.history = vec![Turn { user: "q".into(), assistant: "```\nVM\n```".repeat(if long { 2000 } else { 1 }) }];
                for tools in [a.cfg.tools, if mode == "tools" { ToolScope::Readonly } else { ToolScope::Full }] {
                    a.cfg.tools = tools;
                    for c in ["/copy", "/copy code", "/Copy", "/handoff", "/HANDOFF why?"] {
                        assert_eq!(enter(&mut a, c), Action::None);
                        assert!(is_error(&a), "{} {}: {}", mode, c, last(&a));
                    }
                }
                assert!(f.got().is_empty() && !a.cfg.memory.as_ref().unwrap().folder().join("handoffs").exists());
            }
        }
    }

    #[test]
    fn dossier_saves_the_last_answer_with_its_sources() {
        let mut a = app(false, true, "dossier");
        a.history.clear();
        enter(&mut a, "/dossier save early");
        assert!(is_error(&a) && last(&a).contains("no answer"), "{}", last(&a));
        enter(&mut a, "/dossier");
        assert!(last(&a).contains("No dossiers yet"), "{}", last(&a));
        let turn = |q: &str, t: &str| Turn { user: q.into(), assistant: t.into() };
        a.history = vec![turn("old question", "old https://old.example/"), turn("Which kernel?", "It is 7.2 [1], see https://inline.example/.\n\nSources:\n1. https://a.example/x\n2. http://b.example/y")];
        enter(&mut a, "/dossier save  Kernel news ");
        assert!(!is_error(&a) && last(&a).contains("kernel-news with 2 sources") && last(&a).contains("Which kernel?"), "{}", last(&a));
        for c in ["/dossier", "/dossier list", "/DOSSIER list"] {
            enter(&mut a, c);
            assert!(last(&a).contains("kernel-news") && !is_error(&a), "{}", last(&a));
        }
        enter(&mut a, "/dossier show kernel news");
        let t = last(&a);
        assert!(t.contains("Which kernel?") && t.contains("It is 7.2 [1]") && t.contains("1. <https://a.example/x>") && !t.contains("old question") && !t.contains("<https://inline"), "{}", t);
        assert_eq!(a.history.len(), 2, "a shown dossier does not reach Qwen");
        for c in ["/dossier show nope", "/dossier show", "/dossier save", "/dossier drop x", "/dossier list x"] {
            enter(&mut a, c);
            assert!(is_error(&a), "{}", c);
        }
        a.history = vec![turn(crate::compact::MARK, "summary")];
        enter(&mut a, "/dossier save summary");
        assert!(is_error(&a), "a summary is not an answer");
    }

    #[test]
    fn vm_modes_keep_only_what_the_user_saves_and_apart_from_the_laptop() {
        for abliterated in [false, true] {
            let mut a = app(abliterated, false, "dossiervm");
            a.cfg.memory.as_ref().unwrap().save_dossier("private", "of the laptop", &[]).unwrap();
            a.history = vec![Turn { user: "Which radios?".into(), assistant: "Two [1].\n\nSources:\n1. http://a.onion/x".into() }];
            a.apply(TurnEvent::Pages(vec![("http://a.onion/x".into(), "All about radios.".into(), vec![], "Radios".into())]));
            enter(&mut a, "/dossier");
            assert!(last(&a).contains("No dossiers yet"), "{}", last(&a));
            enter(&mut a, "/dossier show private");
            assert!(is_error(&a), "{}", last(&a));
            assert_eq!(enter(&mut a, "Save this as old radios."), Action::None);
            assert!(!is_error(&a) && last(&a).contains("old-radios with 1 source."), "{}", last(&a));
            enter(&mut a, "please save the results");
            assert!(last(&a).contains("which-radios"), "{}", last(&a));
            enter(&mut a, "/dossier show old radios");
            assert!(last(&a).contains("Two [1].") && last(&a).contains("## Page: Radios") && last(&a).contains("All about radios."), "{}", last(&a));
            assert_eq!(a.history.len(), 1, "Qwen sees nothing of it");
            assert!(matches!(enter(&mut a, "save energy at home, how?"), Action::Submit(_)));
            let m = a.cfg.memory.clone().unwrap();
            assert!(!m.dossiers().contains("radios") && !m.recall("radios").contains("radios."), "{}", m.dossiers());
            enter(&mut a, "/mode chat");
            enter(&mut a, "/dossier");
            assert!(last(&a).contains("private") && !last(&a).contains("radios"), "{}", last(&a));
            enter(&mut a, "/dossier save x");
            assert!(is_error(&a) && a.vm_pages.is_empty(), "the VM chat did not come along");
            assert!(matches!(enter(&mut a, "save this as x"), Action::Submit(_)), "laptop mode has Qwen for that");
        }
    }

    #[test]
    fn asking_to_save_is_told_from_a_question() {
        for (t, name) in [
            ("save this", ""), ("Save it!", ""), ("ok qwen, please save these results for me", ""), ("can you save the last answer?", ""), ("keep that as Radio 2", "Radio 2"),
            ("save the pages of this research under \"my radios\"", "my radios"), ("Store this, named x", "x"),
        ] {
            assert_eq!(asked_to_save(t).as_deref(), Some(name), "{}", t);
        }
        for t in ["save", "save as x", "don't save this", "do not save it", "save this as", "save the whales", "how do I save this", "save this page to my laptop and run it", "keep this in mind: x", ""] {
            assert_eq!(asked_to_save(t), None, "{}", t);
        }
    }

    #[test]
    fn answer_sources_leaves_out_unopened_pages() {
        let s = |t: &str| answer_sources(t);
        assert_eq!(s("A https://a.com/1 and (https://b.com/2), again https://a.com/1, mine http://localhost:3000/"), ["https://a.com/1", "https://b.com/2"]);
        assert_eq!(s("See https://a.com/1\n\n**Sources:**\n- https://b.com/2\n\n**Not read:**\n- https://c.com/3"), ["https://b.com/2"]);
        assert_eq!(s("## Sources\n1. https://a.com/1\n"), ["https://a.com/1"]);
        assert_eq!(s("Sources are at https://a.com/1\nmore at https://b.com/2").len(), 2, "not a heading");
        assert_eq!(s("https://a.com/1\n\nSources: none"), ["https://a.com/1"]);
        let t = format!("Sources:\n1. https://a.com/1\n2. https://bad.com/2\n\n{}\n- https://bad.com/2\n", crate::cite::CAREFUL);
        assert_eq!(s(&t), ["https://a.com/1"]);
        assert!(s("no links").is_empty());
    }
}
