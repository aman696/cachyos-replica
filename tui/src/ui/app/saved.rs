//! Slash commands for what is kept: `/undo`, `/resume`, `/memory` and `/dossier`.

use super::{App, Block};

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
                let files = files.join(", ");
                // or Qwen would go on as if its changes were still there
                if let Some(t) = self.history.last_mut() {
                    t.assistant.push_str(&format!("\n\n[Afterwards the user undid file changes with /undo: {}]", files));
                }
                self.meta(format!("Undone: {}. Files changed by shell commands are not covered. {} more turns can be undone.", files, self.undo.len()));
            }
            Err(e) => self.push(Block::Error(e)),
        }
    }

    pub(super) fn resume(&mut self, arg: &str) {
        let Some(m) = &mut self.cfg.memory else { return self.push(Block::Error("There is no memory folder to resume from.".into())) };
        if arg.is_empty() {
            let chats = m.chats();
            self.listed = chats.iter().map(|c| c.name.clone()).collect();
            let list: String = chats
                .iter()
                .enumerate()
                .map(|(i, c)| format!("{}  {}  {} turns  {}\n", i + 1, c.time, c.turns, c.first.chars().take(80).collect::<String>()))
                .collect();
            return self.meta(if list.is_empty() { "No saved chats yet.".into() } else { format!("Saved chats (UTC), newest first:\n{}Go on with one: /resume NUMBER", list) });
        }
        if self.listed.is_empty() {
            self.listed = m.chats().into_iter().map(|c| c.name).collect();
        }
        let name = match arg.parse::<usize>() {
            Ok(n) => n.checked_sub(1).and_then(|i| self.listed.get(i)).cloned().unwrap_or(arg.to_string()),
            Err(_) => arg.to_string(),
        };
        match m.resume(&name) {
            Ok((turns, left_out)) => {
                let last = turns.last().cloned();
                self.undo.clear();
                self.listed.clear();
                self.blocks.clear();
                self.turn_start = 0;
                self.top = None;
                self.cfg.project = crate::project::context(&cwd());
                let old = if left_out > 0 { format!(" The {} oldest turns are left out; Qwen can look them up.", left_out) } else { String::new() };
                self.meta(format!("Resumed the chat {} with {} turns.{} It ended with:", name, turns.len(), old));
                self.history = turns;
                if let Some(t) = last {
                    self.push(Block::User(t.user));
                    self.push(Block::Answer(t.assistant));
                }
            }
            Err(e) => self.push(Block::Error(e)),
        }
    }

    pub(super) fn memory(&mut self, arg: &str) {
        let Some(m) = self.cfg.mem() else {
            return self.push(Block::Error("Memory works in laptop mode only (/mode chat); VM modes save nothing.".into()));
        };
        let res = match arg.split_once(' ').unwrap_or((arg, "")) {
            ("", _) => {
                let notes = Some(m.list()).filter(|l| !l.is_empty()).unwrap_or("No notes yet.\n".into());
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

    /// Laptop mode only (run_slash checks it, and so does `mem()`). Its chat never holds VM research: `/mode chat` starts a new one.
    pub(super) fn dossier(&mut self, arg: &str) {
        let Some(m) = self.cfg.mem() else { return self.push(Block::Error("There is no memory folder for dossiers.".into())) };
        let (cmd, name) = arg.split_once(char::is_whitespace).map_or((arg, ""), |(c, n)| (c, n.trim()));
        let res = match (cmd, name) {
            ("" | "list", "") => Ok(Some(m.dossiers()).filter(|l| !l.is_empty()).unwrap_or("No dossiers yet. Keep the last answer with /dossier save NAME".into())),
            ("show", n) if !n.is_empty() => m.show_dossier(n),
            ("save", n) if !n.is_empty() => match self.history.last().filter(|t| t.user != crate::compact::MARK && !t.assistant.trim().is_empty()) {
                Some(t) => {
                    let body = format!("## Question\n\n{}\n\n## Answer\n\n{}", t.user.trim(), t.assistant.trim());
                    let q: String = t.user.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(80).collect();
                    m.save_dossier(n, &body, &answer_sources(&t.assistant)).map(|r| format!("{} It holds the answer to: {}", r, q))
                }
                None => Err("There is no answer to save in this chat. Ask something first; after /compact, old answers are only a summary.".into()),
            },
            _ => Err("Usage: /dossier, /dossier save NAME, /dossier show NAME".into()),
        };
        match res {
            Ok(t) => self.meta(t),
            Err(e) => self.push(Block::Error(e)),
        }
    }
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

#[cfg(test)]
mod tests {
    use super::super::testutil::{app, enter, is_error, last};
    use super::super::Action;
    use super::*;
    use crate::harness::Turn;
    use crate::turn::{Config, TurnEvent};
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
        enter(&mut a, "/resume 1");
        assert_eq!(a.history.len(), 2);
        assert_eq!(a.history[0].assistant, "Motor pin 17.");
        assert!(a.blocks.iter().any(|b| matches!(b, Block::Answer(t) if t == "Wheels.")), "{:?}", a.blocks);
        enter(&mut a, "/mode auto");
        enter(&mut a, "/resume 1");
        assert!(is_error(&a), "laptop mode only");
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
    fn dossier_never_takes_vm_research() {
        for abliterated in [false, true] {
            let mut a = app(abliterated, false, "dossiervm");
            for c in ["/dossier", "/dossier list", "/dossier save x", "/dossier show x"] {
                enter(&mut a, c);
                assert!(is_error(&a) && last(&a).contains("/dossier works in laptop mode only"), "{}", last(&a));
            }
            enter(&mut a, "/mode chat");
            enter(&mut a, "/dossier save x");
            assert!(is_error(&a) && a.cfg.memory.as_ref().unwrap().dossiers().is_empty(), "the VM chat did not come along");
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
