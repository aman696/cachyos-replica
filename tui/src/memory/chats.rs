//! Saved chats: one JSON line per finished turn in `chats/`, the list for `/resume`, and going on with an old chat.

use super::rank::{scores, search_words, Doc};
use super::secrets::redact;
use super::{cut, Memory};
use crate::harness::{iso_utc, Turn};
use crate::json;
use crate::sanitize;
use std::fs;
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Characters of an old chat to go on with, about 55,000 tokens.
const RESUME_CAP: usize = 200_000;
/// Chats named at the start of a new one, so that Qwen knows what there is to look up.
const TITLES: usize = 8;
const TITLE_CHARS: usize = 70;
/// Chats shown by `/resume`.
const CHATS_LISTED: usize = 10;

/// A saved chat, for `/resume`.
#[derive(Debug, PartialEq)]
pub struct Chat {
    pub name: String,
    /// Of the last turn, UTC.
    pub time: String,
    /// What it was about, in the words of the user.
    pub title: String,
    pub turns: usize,
}

impl Memory {
    /// The next turn starts a new file in `chats/`.
    pub fn new_chat(&mut self) {
        static N: AtomicUsize = AtomicUsize::new(0); // two chats can start in the same second
        let n = N.fetch_add(1, Ordering::Relaxed);
        self.chat = format!("{}-{}-{}.jsonl", iso_utc(SystemTime::now()).replace(':', "-"), std::process::id(), n);
        self.refresh();
    }

    /// The newest saved chats without the open one, newest first. Only the listed files are read.
    pub fn chats(&self) -> Vec<Chat> {
        self.newest().take(CHATS_LISTED).map(|(c, _)| c).collect()
    }

    /// The saved chats that fit these words best.
    pub fn find_chats(&self, query: &str) -> Vec<Chat> {
        let (chats, docs): (Vec<Chat>, Vec<Doc>) = self
            .newest()
            .map(|(c, turns)| {
                let doc = Doc::new(&turns.iter().map(|t| t.user.as_str()).collect::<Vec<_>>().join("\n"), &turns.iter().map(|t| t.assistant.as_str()).collect::<Vec<_>>().join("\n"));
                (c, doc)
            })
            .unzip();
        let mut v: Vec<(f64, Chat)> = scores(&search_words(query), &docs).into_iter().map(|s| s.0).zip(chats).filter(|x| x.0 > 0.0).collect();
        v.sort_by(|a, b| b.0.total_cmp(&a.0)); // of equals the newest stays first
        v.into_iter().map(|x| x.1).take(CHATS_LISTED).collect()
    }

    /// The titles of the newest chats, for the start of a chat. Only words of the user: an answer can hold text from the
    /// web, which must not get into every new chat.
    pub(super) fn titles(&self) -> String {
        self.newest().take(TITLES).map(|(c, _)| format!("- {}: {}\n", &c.time[..10], c.title)).collect()
    }

    fn newest(&self) -> impl Iterator<Item = (Chat, Vec<Turn>)> + '_ {
        let mut v: Vec<(SystemTime, String)> = fs::read_dir(self.root.join("chats"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| Some((e.metadata().and_then(|m| m.modified()).unwrap_or(UNIX_EPOCH), e.file_name().to_str()?.strip_suffix(".jsonl")?.to_string())))
            .collect();
        v.sort_by(|a, b| b.cmp(a));
        v.into_iter()
            .filter_map(|(t, name)| {
                let turns = self.saved(&name).ok()?;
                Some((Chat { name, time: iso_utc(t).replace('T', " ")[..16].to_string(), title: title(&turns), turns: turns.len() }, turns))
            })
    }

    /// The turns of one saved chat (never empty), not of the open one.
    fn saved(&self, name: &str) -> Result<Vec<Turn>, String> {
        let file = format!("{}.jsonl", name);
        let text = if name.contains('/') || file == self.chat { None } else { fs::read(self.root.join("chats").join(file)).ok() };
        let turns = chat_turns(&String::from_utf8_lossy(&text.unwrap_or_default()));
        if turns.is_empty() { Err(format!("no saved chat named {}", cut(&sanitize::clean(name), 60))) } else { Ok(turns) }
    }

    pub fn has_chat(&self, name: &str) -> bool {
        self.saved(name).is_ok()
    }

    /// Go on with a saved chat: its newest turns that fit, and how many older ones were left out.
    pub fn resume(&mut self, name: &str) -> Result<(Vec<Turn>, usize), String> {
        let mut turns = self.saved(name)?;
        let mut size = 0;
        let fit = turns.iter().rev().take_while(|t| {
            size += t.user.len() + t.assistant.len();
            size <= RESUME_CAP
        });
        let old = turns.len() - fit.count().max(1);
        turns.drain(..old);
        self.chat = format!("{}.jsonl", name);
        self.refresh();
        Ok((turns, old))
    }

    /// Add one finished turn to this session's chat file.
    pub fn save_turn(&self, user: &str, assistant: &str, tools: &[String]) -> Result<(), String> {
        let clean = |s: &str| json::escape_str(&redact(s).0);
        let line = format!(
            "{{\"time\":{},\"user\":{},\"assistant\":{},\"tools\":{}}}\n",
            json::escape_str(&iso_utc(SystemTime::now()).replace('T', " ")[..16]),
            clean(user),
            clean(assistant),
            clean(&tools.join("\n"))
        );
        let file = self.root.join("chats").join(&self.chat);
        self.private_file("chats", &file).and_then(|mut f| f.write_all(line.as_bytes())).map_err(|e| format!("{}: {}", file.display(), e))
    }
}

/// The first question that says something ("hi buddy" does not), and the last one if the chat went on to something else.
fn title(turns: &[Turn]) -> String {
    let line = |t: &Turn| cut(&sanitize::clean(&t.user).split_whitespace().collect::<Vec<_>>().join(" "), TITLE_CHARS);
    let says = |t: &&Turn| t.user != crate::compact::MARK && search_words(&t.user).len() >= 3;
    let first = turns.iter().find(says).unwrap_or(&turns[0]);
    match turns.iter().rfind(says) {
        Some(last) if !std::ptr::eq(first, last) => format!("{} … {}", line(first), line(last)),
        _ => line(first),
    }
}

fn chat_turns(text: &str) -> Vec<Turn> {
    text.lines()
        .filter_map(|l| {
            let t = json::parse(l).ok()?;
            Some(Turn { user: t.get_str("user")?.to_string(), assistant: t.get_str("assistant")?.to_string() })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    #[test]
    fn chats_can_be_resumed() {
        let mut m = mem("resume");
        assert!(m.chats().is_empty());
        m.chat = "2026-01-01T10-00-00Z-1.jsonl".into();
        m.save_turn("build the\nrover", "Motor pin 17.", &["$ ls".into()]).unwrap();
        m.save_turn("next?", "Wheels.", &[]).unwrap();
        assert!(m.chats().is_empty(), "the open chat is not listed");
        std::thread::sleep(std::time::Duration::from_millis(20));
        m.chat = "2026-01-02T10-00-00Z-1.jsonl".into();
        m.save_turn("second chat", "ok", &[]).unwrap();
        std::fs::write(m.root.join("chats/broken.jsonl"), "{nonsense\n").unwrap();
        m.new_chat();
        let names = |m: &Memory| m.chats().iter().map(|c| c.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&m), ["2026-01-02T10-00-00Z-1", "2026-01-01T10-00-00Z-1"], "newest first");
        let c = &m.chats()[1];
        assert!(c.title == "build the rover" && c.turns == 2 && c.time.len() == 16, "{:?}", c);
        let (h, left_out) = m.resume("2026-01-01T10-00-00Z-1").unwrap();
        assert_eq!(h.iter().map(|t| (t.user.as_str(), t.assistant.as_str())).collect::<Vec<_>>(), [("build the\nrover", "Motor pin 17."), ("next?", "Wheels.")]);
        assert_eq!(left_out, 0);
        std::thread::sleep(std::time::Duration::from_millis(20));
        m.save_turn("third", "ok", &[]).unwrap();
        m.new_chat();
        assert_eq!((m.chats()[0].title.as_str(), m.chats()[0].turns), ("build the rover", 3), "it goes on in the same file");
        for bad in ["../memory/x", "", "nope", "broken"] {
            assert!(m.resume(bad).is_err(), "{}", bad);
        }
    }

    #[test]
    fn only_the_newest_chats_are_listed() {
        let mut m = mem("manychats");
        for i in 0..13 {
            m.chat = format!("c{:02}.jsonl", i);
            m.save_turn("q", "a", &[]).unwrap();
            let f = fs::File::open(m.root.join("chats").join(&m.chat)).unwrap();
            f.set_modified(UNIX_EPOCH + std::time::Duration::from_secs(1000 + i)).unwrap();
        }
        fs::write(m.root.join("chats/broken.jsonl"), "{nonsense\n").unwrap(); // the newest file
        let names: Vec<String> = m.chats().into_iter().map(|c| c.name).collect();
        assert_eq!(names, (2..12).rev().map(|i| format!("c{:02}", i)).collect::<Vec<_>>());
        assert!(m.resume("c12").is_err(), "the open chat");
        assert_eq!(m.resume("c00").unwrap().0.len(), 1, "older ones by name");
    }

    #[test]
    fn chats_have_titles_and_are_found_by_words() {
        let mut m = mem("titles");
        assert!(m.titles().is_empty());
        for (i, turns) in [&["hi buddy", "plan the rover wheel layout", "ok", "which battery fits the rover"][..], &["explain Ohm's law with an example"], &["hello"]].into_iter().enumerate() {
            m.chat = format!("c{}.jsonl", i);
            for u in turns {
                m.save_turn(u, "see EVIL-WEB-TEXT about gearboxes", &[]).unwrap();
            }
            let f = fs::File::open(m.root.join("chats").join(&m.chat)).unwrap();
            f.set_modified(UNIX_EPOCH + std::time::Duration::from_secs(1000 + i as u64)).unwrap();
        }
        m.new_chat();
        assert_eq!(m.titles(), "- 1970-01-01: hello\n- 1970-01-01: explain Ohm's law with an example\n- 1970-01-01: plan the rover wheel layout … which battery fits the rover\n");
        assert_eq!(m.recent, m.titles());
        let found = |q: &str| m.find_chats(q).into_iter().map(|c| c.name).collect::<Vec<_>>();
        assert_eq!(found("batteries"), ["c0"]);
        assert_eq!(found("gearbox").len(), 3, "also in the answers");
        assert!(found("zebra").is_empty() && found("the").is_empty());
        // as the start of the prompt: it must not change while the chat goes on
        let before = m.recent.clone();
        m.save_turn("a new question about solar panels", "a", &[]).unwrap();
        assert_eq!(m.recent, before);
    }

    #[test]
    fn a_huge_chat_is_resumed_from_its_newest_part() {
        let mut m = mem("resumelong");
        for i in 0..5 {
            m.save_turn(&format!("q{}", i), &"word ".repeat(16_000), &[]).unwrap();
        }
        let name = m.chat.trim_end_matches(".jsonl").to_string();
        m.new_chat();
        m.chat = "other.jsonl".into();
        let (h, left_out) = m.resume(&name).unwrap();
        assert!(h.last().unwrap().user == "q4" && left_out == 5 - h.len() && left_out > 0, "{}", left_out);
    }
}
