//! Saved chats: one JSON line per finished turn in `chats/`, the list for `/resume`, and going on with an old chat.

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
/// Chats shown by `/resume`.
const CHATS_LISTED: usize = 10;

/// A saved chat, for `/resume`.
#[derive(Debug, PartialEq)]
pub struct Chat {
    pub name: String,
    /// Of the last turn, UTC.
    pub time: String,
    pub first: String,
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
                let first = sanitize::clean(&turns[0].user).split_whitespace().collect::<Vec<_>>().join(" ");
                Some(Chat { name, time: iso_utc(t).replace('T', " ")[..16].to_string(), first, turns: turns.len() })
            })
            .take(CHATS_LISTED)
            .collect()
    }

    /// The turns of one saved chat (never empty), not of the open one.
    fn saved(&self, name: &str) -> Result<Vec<Turn>, String> {
        let file = format!("{}.jsonl", name);
        let text = if name.contains('/') || file == self.chat { None } else { fs::read(self.root.join("chats").join(file)).ok() };
        let turns = chat_turns(&String::from_utf8_lossy(&text.unwrap_or_default()));
        if turns.is_empty() { Err(format!("no saved chat named {}", cut(&sanitize::clean(name), 60))) } else { Ok(turns) }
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
        assert!(c.first == "build the rover" && c.turns == 2 && c.time.len() == 16, "{:?}", c);
        let (h, left_out) = m.resume("2026-01-01T10-00-00Z-1").unwrap();
        assert_eq!(h.iter().map(|t| (t.user.as_str(), t.assistant.as_str())).collect::<Vec<_>>(), [("build the\nrover", "Motor pin 17."), ("next?", "Wheels.")]);
        assert_eq!(left_out, 0);
        std::thread::sleep(std::time::Duration::from_millis(20));
        m.save_turn("third", "ok", &[]).unwrap();
        m.new_chat();
        assert_eq!((m.chats()[0].first.as_str(), m.chats()[0].turns), ("build the rover", 3), "it goes on in the same file");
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
