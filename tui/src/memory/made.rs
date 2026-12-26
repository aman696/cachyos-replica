//! The files that Qwen made in a saved chat, and deleting a chat with or without them.
//!
//! Each turn in a chat file lists what `write` made new, with a mark of its content, and later changes by `write` or `edit`
//! to such a file. It is a key of its own (`files`), which search, recall and Qwen never get. A file that was there before,
//! or that somebody else has changed, is never on offer: when in doubt it stays. One exception: what
//! `bash` moved or removed before `write` made a file of that name counts as not there.

use super::chats::{title, turn_lines};
use super::secrets::redact;
use super::Memory;
use crate::json::{self, escape_str, Val};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// Larger files get no mark: Qwen writes none, and they are not read only to be compared.
const MAX_BYTES: u64 = 16 * 1024 * 1024;
const GONE: &str = "not there any more";

/// One successful `write` or `edit`.
#[derive(Debug, Clone, PartialEq)]
pub struct Wrote {
    /// Without links in it.
    pub path: PathBuf,
    /// The mark before; None: there was no such file.
    pub before: Option<String>,
    pub now: String,
}

/// What a chat has on its list.
#[derive(Debug, Clone)]
pub struct Made {
    pub path: PathBuf,
    mark: String,
    /// Why it cannot be deleted with the chat.
    pub why: Option<String>,
}

impl Made {
    pub fn is_gone(&self) -> bool {
        self.why.as_deref() == Some(GONE)
    }
}

/// A saved chat, as asked for before it is deleted.
#[derive(Debug)]
pub struct ChatFiles {
    pub name: String,
    pub title: String,
    /// Of the whole chat file: another one means that the chat has changed since.
    pub mark: String,
    /// Turns, and those of them that have a list: older kestrels wrote none.
    pub turns: usize,
    pub listed: usize,
    /// An answer shows a page or a drawing as code, which goes with the chat unless it is also in a file.
    pub code: bool,
    pub files: Vec<Made>,
}

/// FNV-1a. Not `DefaultHasher`: it may be another one in the next kestrel.
pub(super) fn hash(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3))
}

/// Length and hash of the content.
pub(super) fn mark_of(data: &[u8]) -> String {
    format!("{}-{:016x}", data.len(), hash(data))
}

/// Does this answer have a code block of a kind that the side panel can show?
fn shows_page(answer: &str) -> bool {
    answer.lines().filter_map(|l| l.trim_start_matches([' ', '>']).strip_prefix("```")).any(|l| {
        let lang = l.trim_start_matches('`').split_whitespace().next().unwrap_or("").to_lowercase();
        matches!(lang.as_str(), "html" | "htm" | "svg")
    })
}

/// None: no regular file, too large, or not readable.
pub fn mark(p: &Path) -> Option<String> {
    fs::metadata(p).ok().filter(|m| m.is_file() && m.len() <= MAX_BYTES)?;
    fs::read(p).ok().map(|d| mark_of(&d))
}

/// All lists of a chat file as one, by path: the last mark counts.
pub(super) fn listed(data: &[u8]) -> BTreeMap<String, String> {
    let lines = data.split(|b| *b == b'\n').filter_map(|l| json::parse(&String::from_utf8_lossy(l)).ok());
    let files = lines.flat_map(|v| v.get("files").and_then(Val::as_arr).map(<[Val]>::to_vec).unwrap_or_default());
    files.filter_map(|f| Some((f.get_str("path")?.to_string(), f.get_str("mark")?.to_string()))).collect()
}

pub(super) fn list_json(files: &BTreeMap<String, String>) -> String {
    let one = |(p, m): (&String, &String)| format!(r#"{{"path":{},"mark":{}}}"#, escape_str(p), escape_str(m));
    format!("[{}]", files.iter().map(one).collect::<Vec<_>>().join(","))
}

/// What of this belongs on the list of a chat that has `known` on it already.
pub(super) fn own(mut known: BTreeMap<String, String>, wrote: &[Wrote]) -> BTreeMap<String, String> {
    let mut new = BTreeMap::new();
    for w in wrote {
        // a name that looks like a password is never written
        let Some(p) = w.path.to_str().filter(|p| redact(p).0 == *p) else { continue };
        // a change counts only on top of what Qwen left there; else the old mark stays, and with it the file
        if w.before.is_none() || w.before.as_ref() == known.get(p) {
            known.insert(p.into(), w.now.clone());
            new.insert(p.to_string(), w.now.clone());
        }
    }
    new
}

impl Memory {
    /// The name of the open chat.
    pub fn chat_name(&self) -> String {
        self.chat.trim_end_matches(".jsonl").into()
    }

    pub fn is_open(&self, name: &str) -> bool {
        self.chat.strip_suffix(".jsonl") == Some(name)
    }

    /// Also of the open chat, which "" stands for.
    fn chat_data(&self, name: &str) -> Result<(PathBuf, Vec<u8>), String> {
        let file = self.root.join("chats").join(format!("{}.jsonl", name));
        let data = if name.contains('/') { None } else { fs::read(&file).ok() };
        data.map(|d| (file, d)).ok_or("There is no such saved chat.".into())
    }

    /// What a chat has made, each file with the reason if it must stay.
    pub fn chat_files(&self, name: &str) -> Result<ChatFiles, String> {
        let name = if name.is_empty() { self.chat.trim_end_matches(".jsonl") } else { name };
        let (_, data) = self.chat_data(name)?;
        let turns: Vec<_> = turn_lines(&data).collect();
        if turns.is_empty() {
            return Err("There is no such saved chat.".into());
        }
        let has_list = |at: usize| data[at..].split(|b| *b == b'\n').next().and_then(|l| json::parse(&String::from_utf8_lossy(l)).ok()).is_some_and(|v| v.get("files").is_some());
        let lists = turns.iter().filter(|t| has_list(t.0)).count();
        let mut files: Vec<Made> = listed(&data).into_iter().map(|(p, mark)| Made { path: p.into(), mark, why: None }).collect();
        let others = self.others(name);
        for f in &mut files {
            f.why = self.must_stay(f, others.as_ref());
        }
        let turns: Vec<_> = turns.into_iter().map(|t| t.1).collect();
        let code = turns.iter().any(|t| shows_page(&t.assistant));
        Ok(ChatFiles { name: name.into(), title: title(&turns), mark: mark_of(&data), turns: turns.len(), listed: lists, code, files })
    }

    /// The files on the lists of all other chats. None: one of them could not be read.
    pub fn others(&self, name: &str) -> Option<BTreeSet<String>> {
        let own = format!("{}.jsonl", name);
        let mut v = BTreeSet::new();
        for e in fs::read_dir(self.root.join("chats")).ok()? {
            let e = e.ok()?;
            if e.file_name() != own.as_str() && e.path().extension().is_some_and(|x| x == "jsonl") {
                let data = fs::read(e.path()).ok()?;
                // a chat without turns is what an edited first question left: nobody can open or delete it
                if turn_lines(&data).next().is_some() {
                    v.extend(listed(&data).into_keys());
                }
            }
        }
        Some(v)
    }

    /// Why this file may not be deleted, as it is at this moment. `others`: see there.
    pub fn must_stay(&self, f: &Made, others: Option<&BTreeSet<String>>) -> Option<String> {
        let p = &f.path;
        let why = match fs::symlink_metadata(p) {
            Err(e) if e.kind() == ErrorKind::NotFound => GONE,
            Err(_) => "cannot be read",
            Ok(m) if !m.is_file() => "not a regular file any more",
            // a folder above it was replaced by a link
            _ if p.canonicalize().ok().as_ref() != Some(p) => "its folder leads somewhere else now",
            _ if crate::agent::is_private_path(p, &self.root) => "in a private place",
            _ if others.is_none_or(|o| p.to_str().is_none_or(|p| o.contains(p))) => "another chat made it, too",
            _ if mark(p).as_ref() != Some(&f.mark) => "changed since then",
            _ => return None,
        };
        Some(why.into())
    }

    /// Only the chat, for good: its file, and what the index has of it. Err: nothing has changed.
    pub fn delete_chat(&self, name: &str, mark: &str) -> Result<(), String> {
        let (file, data) = self.chat_data(name)?;
        if mark_of(&data) != mark {
            return Err("This chat has changed meanwhile, so nothing was deleted. Look at it again.".into());
        }
        fs::remove_file(&file).map_err(|e| format!("The chat could not be deleted, so nothing was changed: {}", e))?;
        let _ = fs::remove_file(file.with_extension("tmp")); // of a cut that did not end
        self.reindex();
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::testutil::*;
    use super::*;
    use std::os::unix::fs::symlink;

    /// An empty folder outside of the memory.
    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("kestrel-made-{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d.canonicalize().unwrap()
    }
    /// As `write` does it.
    fn write(p: &Path, text: &str) -> Wrote {
        let before = p.exists().then(|| mark(p).unwrap());
        fs::write(p, text).unwrap();
        Wrote { path: p.into(), before, now: mark(p).unwrap() }
    }
    fn whys(m: &Memory, name: &str) -> Vec<(String, Option<String>)> {
        let c = m.chat_files(name).unwrap();
        c.files.into_iter().map(|f| (f.path.file_name().unwrap().to_string_lossy().into_owned(), f.why)).collect()
    }
    fn why(m: &Memory) -> String {
        let v = whys(m, "");
        assert_eq!(v.len(), 1, "{:?}", v);
        v[0].1.clone().unwrap_or_default()
    }

    #[test]
    fn only_new_files_and_their_changes_are_listed() {
        let (m, d) = (mem("madelist"), dir("list"));
        let (new, old) = (d.join("new.txt"), d.join("old.txt"));
        fs::write(&old, "of the user").unwrap();
        m.save_turn_with("one", "a", &[], &[write(&new, "1"), write(&old, "x"), write(&new, "2")]).unwrap();
        assert_eq!(whys(&m, ""), [("new.txt".into(), None)], "a file that was there before is not on the list");
        // a later turn
        m.save_turn_with("two", "a", &[], &[write(&new, "3")]).unwrap();
        assert_eq!(whys(&m, ""), [("new.txt".into(), None)]);
        // the user changed it, then Qwen: the work of the user is in it
        fs::write(&new, "3 and mine").unwrap();
        m.save_turn_with("three", "a", &[], &[write(&new, "3 and mine and 4")]).unwrap();
        assert_eq!(why(&m), "changed since then");
        // a name that looks like a password is never written
        let odd = d.join("password=hunter2222");
        m.save_turn_with("four", "a", &[], &[write(&odd, "x")]).unwrap();
        let all = String::from_utf8(m.chat_data(m.chat.trim_end_matches(".jsonl")).unwrap().1).unwrap();
        assert!(!all.contains("hunter2222") && whys(&m, "").len() == 1, "{}", all);
    }

    #[test]
    fn what_is_not_surely_qwens_stays() {
        let (m, d) = (mem("madestay"), dir("stay"));
        fs::create_dir(d.join("sub")).unwrap();
        let f = d.join("sub/a.txt");
        m.save_turn_with("q", "a", &[], &[write(&f, "text")]).unwrap();
        assert_eq!(why(&m), "");
        fs::write(&f, "TEXT").unwrap();
        assert_eq!(why(&m), "changed since then", "also with the same length");
        fs::remove_file(&f).unwrap();
        assert_eq!(why(&m), GONE);
        // a link to the very same content
        fs::write(d.join("mine.txt"), "text").unwrap();
        symlink(d.join("mine.txt"), &f).unwrap();
        assert_eq!(why(&m), "not a regular file any more");
        fs::remove_file(&f).unwrap();
        fs::create_dir(&f).unwrap();
        assert_eq!(why(&m), "not a regular file any more");
        // the folder above it is a link now
        fs::remove_dir_all(d.join("sub")).unwrap();
        fs::create_dir(d.join("other")).unwrap();
        fs::write(d.join("other/a.txt"), "text").unwrap();
        symlink(d.join("other"), d.join("sub")).unwrap();
        assert_eq!(why(&m), "its folder leads somewhere else now");
    }

    #[test]
    fn a_chat_without_turns_claims_no_files() {
        let (m, d) = (mem("madeorphan"), dir("orphan"));
        let w = write(&d.join("a.txt"), "text");
        m.save_turn_with("q", "a", &[], std::slice::from_ref(&w)).unwrap();
        let line = format!("{{\"files\":{}}}\n", list_json(&[(w.path.to_str().unwrap().to_string(), w.now.clone())].into()));
        fs::write(m.root.join("chats/2020-01-01-000000.jsonl"), &line).unwrap();
        assert_eq!(why(&m), "", "it was left by an edited first question");
        fs::write(m.root.join("chats/2020-01-01-000000.jsonl"), format!("{{\"user\":\"q\",\"assistant\":\"a\"}}\n{}", line)).unwrap();
        assert_eq!(why(&m), "another chat made it, too");
    }

    #[test]
    fn private_places_and_files_of_two_chats_stay() {
        let (mut m, d) = (mem("madeprivate"), dir("private"));
        fs::create_dir_all(m.root.join("memory")).unwrap();
        let below = m.root.canonicalize().unwrap().join("memory/plan.md");
        let shared = d.join("shared.txt");
        m.save_turn_with("q", "a", &[], &[write(&d.join(".env"), "x"), write(&below, "x"), write(&shared, "x")]).unwrap();
        let place = || Some("in a private place".to_string());
        let mut all = whys(&m, "");
        all.sort();
        assert_eq!(all, [(".env".into(), place()), ("plan.md".into(), place()), ("shared.txt".into(), None)]);
        let first = m.chat.trim_end_matches(".jsonl").to_string();
        m.new_chat();
        fs::remove_file(&shared).unwrap();
        m.save_turn_with("q", "a", &[], &[write(&shared, "x")]).unwrap();
        for name in [first.as_str(), ""] {
            assert!(whys(&m, name).contains(&("shared.txt".into(), Some("another chat made it, too".into()))), "{}", name);
        }
        // a chat that cannot be read may have any of them
        let c = m.chat_files(&first).unwrap();
        assert!(c.files.iter().all(|f| m.must_stay(f, None).is_some()));
    }

    #[test]
    fn the_list_is_kept_by_a_cut_and_told_to_nobody() {
        let (mut m, d) = (mem("madecut"), dir("cut"));
        m.save_turn("one", "a", &[]).unwrap();
        let at = m.chat_size();
        m.save_turn_with("two", "a", &["✎ write clock".into()], &[write(&d.join("zebra.html"), "x")]).unwrap();
        assert!(m.recall("zebra").starts_with("Nothing") && m.find_chats("zebra").is_empty());
        for _ in 0..2 {
            m.cut_chat(at, &["two"]).unwrap();
            assert_eq!((whys(&m, ""), m.turn_places().len()), (vec![("zebra.html".into(), None)], 1), "it is still on the disk");
        }
        // asked again: the file is there now, and still Qwen's
        m.save_turn_with("two", "b", &[], &[write(&d.join("zebra.html"), "y")]).unwrap();
        assert_eq!(whys(&m, ""), [("zebra.html".into(), None)]);
        let name = m.chat.trim_end_matches(".jsonl").to_string();
        m.new_chat();
        let (turns, _) = m.resume(&name).unwrap();
        assert!(turns.len() == 2 && !format!("{:?}", turns).contains("zebra"));
        assert!(m.recall("two").contains("Qwen: b") && !m.recall("two").contains("zebra"));
    }

    #[test]
    fn an_old_chat_has_no_list() {
        let m = mem("madeold");
        let chats = m.root.join("chats");
        fs::create_dir_all(&chats).unwrap();
        let line = "{\"time\":\"2026-01-01 10:00\",\"user\":\"q\",\"assistant\":\"a\",\"tools\":\"\"}\n";
        fs::write(chats.join("old.jsonl"), line).unwrap();
        let c = m.chat_files("old").unwrap();
        assert_eq!((c.turns, c.listed, c.files.len(), c.title.as_str()), (1, 0, 0, "q"));
        fs::write(chats.join("both.jsonl"), format!("{}{}", line, line.replace("}\n", ",\"files\":[]}\n"))).unwrap();
        let c = m.chat_files("both").unwrap();
        assert_eq!((c.turns, c.listed, c.code), (2, 1, false));
        for (answer, code) in [("Here:\\n```html\\n<b>x</b>\\n```", true), ("> ```SVG x\\n> <svg/>", true), ("```python\\nhtml\\n```\\nhtml", false)] {
            fs::write(chats.join("code.jsonl"), line.replace("\"a\"", &format!("\"{}\"", answer))).unwrap();
            assert_eq!(m.chat_files("code").unwrap().code, code, "{}", answer);
        }
        for bad in ["", "nope", "../memory/x", "../chats/old", "old\0"] {
            assert!(m.chat_files(bad).is_err(), "{}", bad);
        }
    }

    #[test]
    fn a_deleted_chat_is_not_found_any_more() {
        let mut m = mem("madedelete");
        m.save_turn("the zanzibar rover", "Motor pin 17.", &[]).unwrap();
        m.save_summary("gearboxes");
        m.remember("editor", "Uses helix.").unwrap();
        let name = m.chat.trim_end_matches(".jsonl").to_string();
        m.new_chat();
        m.save_turn("other", "a", &[]).unwrap();
        fs::write(m.root.join("chats").join(format!("{}.tmp", name)), "left over").unwrap();
        let mark = m.chat_files(&name).unwrap().mark;
        // another kestrel went on with it
        let file = m.root.join("chats").join(format!("{}.jsonl", name));
        let before = fs::read(&file).unwrap();
        fs::write(&file, [&before[..], b"{}\n"].concat()).unwrap();
        assert!(m.delete_chat(&name, &mark).unwrap_err().contains("nothing was deleted") && file.exists());
        fs::write(&file, &before).unwrap();
        assert!(m.recall("zanzibar").contains("pin 17"));
        m.delete_chat(&name, &mark).unwrap();
        assert_eq!(files(m.root.join("chats")).len(), 1);
        assert!(m.recall("zanzibar").starts_with("Nothing") && m.find_chats("gearboxes").is_empty() && m.resume(&name).is_err());
        let db = fs::read(m.root.join("memory.db")).unwrap();
        assert!(!db.windows(8).any(|w| w.eq_ignore_ascii_case(b"zanzibar")));
        assert!(m.show("editor").is_ok() && m.delete_chat(&name, &mark).is_err());
    }
}
