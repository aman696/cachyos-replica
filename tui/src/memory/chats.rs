//! Saved chats: one JSON line per finished turn in `chats/`, the list for `/resume`, going on with an old
//! chat, and cutting the open one back when a question is edited.

use super::index::find;
use super::made::{list_json, listed, own, Wrote};
use super::secrets::redact;
use super::vectors::fused;
use super::words::search_words;
use super::{cut, Memory};
use crate::harness::{iso_utc, Turn};
use crate::json;
use crate::sanitize;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{ErrorKind, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Characters of an old chat to go on with, about 55,000 tokens.
const RESUME_CAP: usize = 200_000;
/// Chats named at the start of a new one, so that Qwen knows what there is to look up.
const TITLES: usize = 8;
const TITLE_CHARS: usize = 70;
/// How the steps of a turn about an image begin.
pub const IMAGE: &str = "image: ";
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

    /// The saved chats that fit these words best, or are near to them in meaning, also by their summary. A word counts by its
    /// best place in the chat, and so does the meaning.
    pub fn find_chats(&self, query: &str) -> Vec<Chat> {
        self.best_chats(query, CHATS_LISTED)
    }

    pub fn best_chats(&self, query: &str, n: usize) -> Vec<Chat> {
        let words = search_words(query);
        let asked = if words.is_empty() { None } else { self.asked(query) };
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
            let mut near: HashMap<String, f64> = HashMap::new();
            for n in asked.as_ref().map_or(Ok(Vec::new()), |a| a.near(c))?.into_iter().filter(|n| !n.note) {
                near.entry(n.chat).or_insert(n.fit); // the best one comes first
            }
            Ok((v, near))
        });
        self.embed_later();
        let (scores, near) = scores.unwrap_or_default();
        let all = self.digests();
        let ranked = |score: &dyn Fn(&str) -> Option<f64>| {
            let mut v: Vec<(f64, String)> = all.iter().filter_map(|c| Some((score(&c.name)?, c.name.clone()))).collect();
            v.sort_by(|a, b| b.0.total_cmp(&a.0)); // of equals the newest stays first
            v.into_iter().map(|x| x.1).collect::<Vec<_>>()
        };
        let mut names = ranked(&|c| Some(scores.get(c)?.values().sum()));
        if !near.is_empty() {
            let places = fused([names, ranked(&|c| near.get(c).copied())]);
            names = ranked(&|c| places.get(c).copied());
        }
        let mut chats: HashMap<String, Chat> = all.into_iter().map(|c| (c.name.clone(), c)).collect();
        names.iter().take(n).filter_map(|c| chats.remove(c)).collect()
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
        let data = if name.contains('/') || file == self.chat { None } else { fs::read(self.root.join("chats").join(file)).ok() };
        let turns: Vec<Turn> = turn_lines(&data.unwrap_or_default()).map(|(_, t, _)| t).collect();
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

    /// Bytes of the open chat's file: where its next turn will begin.
    pub fn chat_size(&self) -> usize {
        fs::metadata(self.root.join("chats").join(&self.chat)).map_or(0, |m| m.len() as usize)
    }

    /// Where each turn of the open chat begins in its file, and whether it was about an image (`/see`).
    pub fn turn_places(&self) -> Vec<(usize, bool)> {
        let data = fs::read(self.root.join("chats").join(&self.chat)).unwrap_or_default();
        turn_lines(&data).map(|(at, _, tools)| (at, tools.starts_with(IMAGE))).collect()
    }

    /// Cut the open chat's file back to its first `at` bytes. A summary after them goes, too: it can tell of what is cut.
    /// `asked`: what the user asked in the turns that go. Err: the file is as it was, also when it holds other turns there,
    /// because it was edited or another kestrel goes on with the same chat.
    pub fn cut_chat(&self, at: usize, asked: &[&str]) -> Result<(), String> {
        let file = self.root.join("chats").join(&self.chat);
        let data = match fs::read(&file) {
            Ok(d) => d,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()), // nothing was saved, or the user deleted it
            Err(e) => return Err(format!("{}: {}", file.display(), e)),
        };
        if data.len() == at {
            return Ok(());
        }
        let mut asked = asked.iter().map(|q| redact(q).0);
        let tail = data.get(at..).filter(|_| at == 0 || data[at - 1] == b'\n');
        if !tail.is_some_and(|t| turn_lines(t).all(|(_, turn, _)| asked.any(|q| q == turn.user))) {
            return Err(format!("{} was changed by something else", file.display()));
        }
        let keep = std::str::from_utf8(&data[..at]).map_err(|e| format!("{}: {}", file.display(), e))?;
        // what was made in these turns is still on the disk, so it stays on the list of the chat
        let made = listed(&data[at..]);
        let list = if made.is_empty() { String::new() } else { format!("{{\"files\":{}}}\n", list_json(&made)) };
        self.replace("chats", &file, &format!("{}{}", keep, list)).map_err(|e| {
            let _ = fs::remove_file(file.with_extension("tmp"));
            format!("{}: {}", file.display(), e)
        })?;
        self.reindex();
        Ok(())
    }

    #[cfg(test)]
    pub fn save_turn(&self, user: &str, assistant: &str, tools: &[String]) -> Result<(), String> {
        self.save_turn_with(user, assistant, tools, &[])
    }

    /// Add one finished turn to this session's chat file, with the files that Qwen made in it.
    pub fn save_turn_with(&self, user: &str, assistant: &str, tools: &[String], wrote: &[Wrote]) -> Result<(), String> {
        let known = if wrote.is_empty() { Default::default() } else { listed(&fs::read(self.root.join("chats").join(&self.chat)).unwrap_or_default()) };
        let clean = |s: &str| json::escape_str(&redact(s).0);
        let line = format!(
            "{{\"time\":{},\"user\":{},\"assistant\":{},\"tools\":{},\"files\":{}}}\n",
            json::escape_str(&iso_utc(SystemTime::now()).replace('T', " ")[..16]),
            clean(user),
            clean(assistant),
            clean(&tools.join("\n")),
            list_json(&own(known, wrote))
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

    /// Keep the goal of the open chat (`/goal`), as JSON that is redacted already, in a line of its own like a summary. The
    /// last one counts, and `null` is none. False: not written, or the chat has no file yet. The index does not need it.
    pub fn save_goal(&self, goal: &str) -> bool {
        self.save_line("goal", goal)
    }

    /// The names of the packs that are loaded in the open chat (`/pack`), in the same way.
    pub fn save_packs(&self, names: &str) -> bool {
        self.save_line("packs", names)
    }

    fn save_line(&self, key: &str, value: &str) -> bool {
        let file = self.root.join("chats").join(&self.chat);
        let time = json::escape_str(&iso_utc(SystemTime::now()).replace('T', " ")[..16]);
        let line = format!("{{\"time\":{},\"{}\":{}}}\n", time, key, value);
        file.exists() && self.private_file("chats", &file).and_then(|mut f| f.write_all(line.as_bytes())).is_ok()
    }

    /// The goal that was saved last in the open chat.
    pub fn saved_goal(&self) -> Option<json::Val> {
        self.saved_line("goal")
    }

    pub fn saved_packs(&self) -> Option<json::Val> {
        self.saved_line("packs")
    }

    fn saved_line(&self, key: &str) -> Option<json::Val> {
        let data = fs::read(self.root.join("chats").join(&self.chat)).ok()?;
        let mark = format!("\"{}\":", key);
        let has = |l: &&[u8]| l.windows(mark.len()).any(|w| w == mark.as_bytes()); // in a text the quotes would have backslashes
        let value = data.rsplit(|b| *b == b'\n').filter(has).find_map(|l| json::parse(&String::from_utf8_lossy(l)).ok()?.get(key).cloned())?;
        (value != json::Val::Null).then_some(value)
    }

    fn add_line(&self, line: &str) -> Result<(), String> {
        let file = self.root.join("chats").join(&self.chat);
        self.private_file("chats", &file).and_then(|mut f| f.write_all(line.as_bytes())).map_err(|e| format!("{}: {}", file.display(), e))?;
        self.reindex();
        self.embed_later();
        Ok(())
    }
}

/// The first question that says something ("hi buddy" does not), and the last one if the chat went on to something else.
pub(super) fn title(turns: &[Turn]) -> String {
    let line = |t: &Turn| cut(&sanitize::clean(&t.user).split_whitespace().collect::<Vec<_>>().join(" "), TITLE_CHARS);
    let says = |t: &&Turn| ![crate::compact::MARK, crate::goal::GO_ON].contains(&t.user.as_str()) && search_words(&t.user).len() >= 3;
    let first = turns.iter().find(says).unwrap_or(&turns[0]);
    match turns.iter().rfind(says) {
        Some(last) if !std::ptr::eq(first, last) => format!("{} … {}", line(first), line(last)),
        _ => line(first),
    }
}

/// The turns in a chat file: where the line begins, the turn, and its steps.
pub(super) fn turn_lines(data: &[u8]) -> impl Iterator<Item = (usize, Turn, String)> + '_ {
    let mut next = 0;
    data.split_inclusive(|b| *b == b'\n').filter_map(move |l| {
        let at = next;
        next += l.len();
        let t = json::parse(String::from_utf8_lossy(l).trim_end()).ok()?;
        let turn = Turn { user: t.get_str("user")?.to_string(), assistant: t.get_str("assistant")?.to_string() };
        Some((at, turn, t.get_str("tools").unwrap_or("").to_string()))
    })
}

#[cfg(all(test, unix))]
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
    fn a_cut_leaves_the_rest_of_the_file_as_it_was() {
        use std::os::unix::fs::PermissionsExt;
        let mut m = mem("cut");
        let file = m.root.join("chats").join(&m.chat);
        assert_eq!((m.chat_size(), m.cut_chat(0, &[]), file.exists()), (0, Ok(()), false), "nothing was saved yet");
        m.save_turn("plan the rover wheels", "password: hunter2", &[]).unwrap();
        m.save_summary("gearboxes");
        let (at, start) = (m.chat_size(), fs::read(&file).unwrap());
        m.save_turn("which zebra?\npassword: hunter3", "x", &["image: y".into()]).unwrap();
        m.save_summary("zebras");
        m.save_turn("next", "x", &[]).unwrap();
        assert_eq!(m.turn_places().iter().map(|p| p.1).collect::<Vec<_>>(), [false, true, false]);
        assert_eq!((m.turn_places()[0].0, m.turn_places()[1].0), (0, at));
        // turns that are not known here, or a place inside a line
        let whole = fs::read(&file).unwrap();
        for (at, asked) in [(at, &["next"][..]), (at, &["next", "which zebra?"]), (at + 1, &["which zebra?\npassword: hunter3", "next"]), (whole.len() + 1, &[])] {
            assert!(m.cut_chat(at, asked).is_err());
        }
        assert!(fs::read(&file).unwrap() == whole && files(m.root.join("chats")).len() == 1);
        m.cut_chat(at, &["which zebra?\npassword: hunter3", "never saved", "next"]).unwrap();
        assert_eq!(fs::read(&file).unwrap(), start);
        assert_eq!((fs::metadata(&file).unwrap().permissions().mode() & 0o777, files(m.root.join("chats")).len()), (0o600, 1));
        let name = m.chat.trim_end_matches(".jsonl").to_string();
        let mut other = Memory::open(m.root.clone());
        assert!(other.find_chats("zebra").is_empty() && other.find_chats("gearbox").len() == 1 && other.chats()[0].turns == 1);
        // the first question: an empty chat is not listed, and the next turn goes into the same file
        m.cut_chat(0, &["plan the rover wheels"]).unwrap();
        assert!(other.chats().is_empty() && other.resume(&name).is_err());
        m.save_turn("new start", "x", &[]).unwrap();
        assert_eq!((other.chats()[0].name.as_str(), other.chats()[0].title.as_str()), (name.as_str(), "new start"));
        fs::remove_file(&file).unwrap();
        assert_eq!(m.cut_chat(at, &[]), Ok(()), "deleted by the user");
        m.new_chat();
    }

    #[test]
    fn a_file_that_cannot_be_written_stays_whole() {
        let m = mem("cutfail");
        m.save_turn("q", "x", &[]).unwrap();
        // in the place of the temporary file
        let file = m.root.join("chats").join(&m.chat);
        fs::create_dir(file.with_extension("tmp")).unwrap();
        let before = fs::read(&file).unwrap();
        assert!(m.cut_chat(0, &["q"]).is_err() && fs::read(&file).unwrap() == before);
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
