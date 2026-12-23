//! Saved chats: one JSON line per finished turn in `chats/`, the list for `/resume`, and going on with an old chat.

use super::index::find;
use super::secrets::redact;
use super::words::search_words;
use super::{cut, Memory};
use crate::harness::{iso_utc, Turn};
use crate::json;
use crate::sanitize;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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

    /// The newest saved chats without the open one, newest first.
    pub fn chats(&self) -> Vec<Chat> {
        self.newest_chats(CHATS_LISTED)
    }

    pub fn newest_chats(&self, n: usize) -> Vec<Chat> {
        self.digests().into_iter().take(n).collect()
    }

    /// The saved chats that fit these words best, also by their summary. A word counts by its best place in the chat.
    pub fn find_chats(&self, query: &str) -> Vec<Chat> {
        self.best_chats(query, CHATS_LISTED)
    }

    pub fn best_chats(&self, query: &str, n: usize) -> Vec<Chat> {
        let words = search_words(query);
        let scores = self.indexed(|c| {
            let mut chat = c.prepare("SELECT chat_id FROM turns WHERE rowid = ?")?;
            let mut v: HashMap<String, BTreeMap<usize, f64>> = HashMap::new();
            for h in find(c, &words)?.iter().filter(|h| !h.note) {
                let own = v.entry(chat.query_row([h.row], |r| r.get(0))?).or_default();
                for (w, s) in &h.words {
                    let best = own.entry(*w).or_default();
                    *best = best.max(*s);
                }
            }
            Ok(v)
        });
        let scores = scores.unwrap_or_default();
        let mut v: Vec<(f64, Chat)> = self.digests().into_iter().filter_map(|c| Some((scores.get(&c.name)?.values().sum(), c))).collect();
        v.sort_by(|a, b| b.0.total_cmp(&a.0)); // of equals the newest stays first
        v.into_iter().map(|x| x.1).take(n).collect()
    }

    /// The titles of the newest chats, for the start of a chat. Only words of the user: an answer or a summary can hold
    /// text from the web, which must not get into every new chat.
    pub(super) fn titles(&self) -> String {
        self.digests().into_iter().take(TITLES).map(|c| format!("- {}: {}\n", &c.time[..10], c.title)).collect()
    }

    /// All saved chats but the open one, newest first.
    fn digests(&self) -> Vec<Chat> {
        let open = self.chat.trim_end_matches(".jsonl");
        let get = |r: &rusqlite::Row| {
            let time = UNIX_EPOCH + Duration::from_nanos(r.get::<_, i64>(1)?.max(0) as u64);
            Ok(Chat { name: r.get(0)?, time: iso_utc(time).replace('T', " ")[..16].to_string(), title: r.get(2)?, turns: r.get::<_, i64>(3)? as usize })
        };
        let sql = "SELECT chat_id, updated_ts, title, turn_count FROM chat_digests WHERE chat_id <> ? ORDER BY updated_ts DESC, chat_id DESC";
        self.indexed(|c| c.prepare(sql)?.query_map([open], get)?.collect()).unwrap_or_default()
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
        self.add_line(&line)
    }

    /// Keep what a compacted chat was about, so that `/resume WORDS` finds it. A line of its own in the chat file, which is
    /// no turn. Only for a chat that has turns.
    pub fn save_summary(&self, summary: &str) {
        if self.root.join("chats").join(&self.chat).exists() {
            let time = json::escape_str(&iso_utc(SystemTime::now()).replace('T', " ")[..16]);
            let _ = self.add_line(&format!("{{\"time\":{},\"summary\":{}}}\n", time, json::escape_str(&redact(summary).0)));
        }
    }

    fn add_line(&self, line: &str) -> Result<(), String> {
        let file = self.root.join("chats").join(&self.chat);
        self.private_file("chats", &file).and_then(|mut f| f.write_all(line.as_bytes())).map_err(|e| format!("{}: {}", file.display(), e))?;
        self.reindex();
        Ok(())
    }
}

/// The first question that says something ("hi buddy" does not), and the last one if the chat went on to something else.
pub(super) fn title(turns: &[Turn]) -> String {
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
    fn a_summary_is_searched_but_not_told() {
        let mut m = mem("summary");
        m.save_summary("no chat yet");
        assert!(files(m.root.join("chats")).is_empty());
        m.save_turn("plan the rover wheels", "ok", &[]).unwrap();
        m.save_summary("Goal: EVIL-WEB-TEXT about gearboxes\npassword: hunter2");
        m.save_turn("and the axles", "ok", &[]).unwrap();
        let name = m.chat.trim_end_matches(".jsonl").to_string();
        m.new_chat();
        assert!(m.find_chats("gearbox")[0].name == name && m.find_chats("hunter2").is_empty());
        assert!(!m.recent.contains("EVIL") && !m.recall("gearbox axles").contains("EVIL"), "{}", m.recent);
        assert_eq!((m.chats()[0].turns, m.resume(&name).unwrap().0.len()), (2, 2), "it is no turn");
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
