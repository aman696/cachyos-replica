//! Memory that lasts between sessions (laptop mode only): one note per Markdown file in `memory/`, and every
//! finished chat in `chats/`. Plain files the user can read, edit and delete. Lines that look like passwords or keys
//! are never written. `dossiers/` holds research the user chose to keep: web text, so it never gets into the notes
//! index or `recall`. `memory.db` is only an index of these files (index.rs).

mod chats;
mod dossiers;
mod embedder;
mod index;
mod made;
pub(crate) mod meaning;
#[cfg(test)]
mod meaning_tests;
mod recall;
pub(crate) mod secrets;
mod store;
mod vectors;
mod words;

pub use chats::{Chat, IMAGE};
pub use made::{mark, Made, Wrote};

use crate::engine::ToolCall;
use crate::json::{self, Val};
use crate::sanitize;
use meaning::Meaning;
use secrets::secret_like;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use store::{slug, Note};
use words::search_words;

const INDEX_CAP: usize = 6000;

#[derive(Clone)]
pub struct Memory {
    root: PathBuf,
    /// This session's file in `chats/`.
    chat: String,
    /// The notes' first lines, as given to Qwen. Read once per chat: a changed prompt start would make the engine
    /// read the whole chat again.
    pub index: String,
    /// What the newest chats were about, read at the same time.
    pub recent: String,
    db: index::Shared,
    /// For the search by meaning; None: by words alone.
    meaning: Option<Arc<Meaning>>,
    /// What Qwen changed in the notes since kestrel started, so that a question that is cut off can take it back.
    changes: Arc<Mutex<Vec<Change>>>,
}

/// A note before and after a change; None: it was not there.
struct Change {
    name: String,
    before: Option<String>,
    after: Option<String>,
}

pub fn tool_defs() -> Vec<Val> {
    let v = json::parse(
        r#"[
 {"type":"function","function":{"name":"remember","description":"Save one lasting fact, preference or decision of the user or their projects for later sessions. 'name' is a short title; an existing name is replaced. If the fact makes a note with another name out of date, give that name in 'replaces'. Never passwords or keys.","parameters":{"type":"object","properties":{"name":{"type":"string"},"text":{"type":"string"},"replaces":{"type":"string"}},"required":["name","text"]}}},
 {"type":"function","function":{"name":"recall","description":"Search saved notes and all earlier chats by words, best with rare ones: names, parts, files, error texts. Returns the best matches with dates; without words the newest chats. If nothing fits, try once more with 2 or 3 synonyms or other terms before you say that you do not know.","parameters":{"type":"object","properties":{"query":{"type":"string"}},"required":["query"]}}},
 {"type":"function","function":{"name":"forget","description":"Delete one saved note by its name.","parameters":{"type":"object","properties":{"name":{"type":"string"}},"required":["name"]}}}
]"#,
    )
    .expect("static tool defs");
    v.as_arr().unwrap().to_vec()
}

/// Only the tool that changes nothing, for runs without the user.
pub fn readonly_tool_defs() -> Vec<Val> {
    tool_defs().into_iter().filter(|d| d.get("function").and_then(|f| f.get_str("name")) == Some("recall")).collect()
}

pub fn is_memory_tool(name: &str) -> bool {
    matches!(name, "remember" | "recall" | "forget")
}

impl Memory {
    pub fn open(root: PathBuf) -> Self {
        let mut m = Memory { root, chat: String::new(), index: String::new(), recent: String::new(), db: Default::default(), meaning: Meaning::real(), changes: Default::default() };
        m.new_chat();
        m
    }

    /// Read the index again, for a new chat.
    fn refresh(&mut self) {
        self.recent = self.titles();
        self.index.clear();
        for n in self.notes() {
            let line = index_line(&n);
            if self.index.len() + line.len() > INDEX_CAP {
                self.index.push_str("- (more: use recall)\n");
                break;
            }
            self.index.push_str(&line);
        }
    }

    /// Notes saved or changed since the index was read, so Qwen does not save them again.
    pub fn added(&self) -> String {
        self.notes().iter().map(index_line).filter(|l| !self.index.contains(l.as_str())).take(20).collect()
    }

    pub fn folder(&self) -> &Path {
        &self.root
    }

    /// Run one tool call: (activity line, result). `from_web`: pages were read in this turn and the user did not ask to
    /// remember anything, so a page could be behind the request.
    pub fn run(&self, call: &ToolCall, from_web: bool) -> (String, String) {
        let args = json::parse(&call.arguments).unwrap_or(Val::Null);
        let s = |k: &str| args.get_str(k).unwrap_or("").to_string();
        let what = if call.name == "recall" { s("query") } else { s("name") };
        let label = format!("◆ {} {}", call.name, cut(&sanitize::clean(&what).replace('\n', " "), 70));
        let res = match call.name.as_str() {
            "recall" => Ok(self.recall(&what)),
            _ if from_web => Err("web pages were read in this chat, so memory is not changed. Ask the user whether to remember this".into()),
            "remember" => self.noting(&[&what, &s("replaces")], || self.remember(&what, &s("text")).map(|r| r + &self.outdated(&what, &s("text"), &s("replaces")))),
            _ => self.noting(&[&what], || self.forget(&what)),
        };
        match res {
            Ok(r) => (label, r),
            Err(e) => (format!("{} ✗", label), format!("Error: {}", e)),
        }
    }

    /// Do something with these notes and keep how they were.
    fn noting<T>(&self, names: &[&str], work: impl FnOnce() -> T) -> T {
        let now = || names.iter().map(|n| self.show(n).ok()).collect::<Vec<_>>();
        let before = now();
        let done = work();
        let changed = names.iter().zip(before.into_iter().zip(now())).filter(|(_, (b, a))| b != a);
        let changed = changed.map(|(n, (before, after))| Change { name: slug(n), before, after });
        self.changes.lock().unwrap_or_else(PoisonError::into_inner).extend(changed);
        done
    }

    /// How many changes there are, for `take_back`.
    pub fn changes(&self) -> usize {
        self.changes.lock().unwrap_or_else(PoisonError::into_inner).len()
    }

    /// Undo the changes from this one on, the newest first: their questions are gone from the chat. A note that somebody
    /// changed since then stays. Returns the names of the notes that are as before again.
    pub fn take_back(&self, from: usize) -> Vec<String> {
        let mut all = self.changes.lock().unwrap_or_else(PoisonError::into_inner);
        let from = from.min(all.len());
        let mut names: Vec<String> = Vec::new();
        for c in all.drain(from..).rev() {
            let Ok(file) = self.note_path(&c.name) else { continue };
            if self.show(&c.name).ok() != c.after {
                continue;
            }
            let done = match &c.before {
                Some(text) => self.replace("memory", &file, text).is_ok(),
                None => fs::remove_file(&file).is_ok(),
            };
            if done && !names.contains(&c.name) {
                names.push(c.name);
            }
        }
        if !names.is_empty() {
            self.reindex();
            self.embed_later();
        }
        names
    }

    pub fn remember(&self, name: &str, text: &str) -> Result<String, String> {
        let file = self.note_path(name)?;
        let text = sanitize::clean(text);
        if text.trim().is_empty() {
            return Err("nothing to remember: \"text\" is empty".into());
        }
        if text.lines().any(secret_like) || secret_like(name) {
            return Err("this looks like a password or key; those are never saved".into());
        }
        if let Some(n) = self.notes().iter().find(|n| n.text.trim() == text.trim()) {
            return Ok(format!("This is already saved as {}.", n.name));
        }
        self.replace("memory", &file, &format!("{}\n", text.trim()))?;
        self.reindex();
        self.embed_later();
        Ok(format!("Saved as {}.", slug(name)))
    }

    /// After a note was saved: delete the one it replaces, or point out one that looks like the same subject.
    fn outdated(&self, name: &str, text: &str, replaces: &str) -> String {
        let (new, old) = (slug(name), slug(replaces));
        if !old.is_empty() && old != new {
            // the text may have been there already, under the very name that should go
            if self.show(&new).map_or(true, |t| t.trim() != sanitize::clean(text).trim()) {
                return format!(" The note {} was kept.", old);
            }
            return match self.forget(&old) {
                Ok(_) => format!(" The outdated note {} is deleted.", old),
                Err(_) => format!(" There is no note {} to replace.", old),
            };
        }
        let notes = self.notes();
        // nearly every note is about what the user wants
        const COMMON: &[&str] = &["user", "users", "prefer", "prefers", "want", "wants", "like", "likes", "use", "uses", "always", "never"];
        let own = |n: &Note| search_words(&format!("{} {}", n.name, n.text));
        let Some(this) = notes.iter().find(|n| n.name == new).map(own) else { return String::new() };
        let telling: Vec<String> = this.iter().filter(|w| !COMMON.contains(&w.as_str())).cloned().collect();
        let shared = self.indexed(|c| index::notes_with(c, &telling)).unwrap_or_default();
        let alike = notes.iter().filter(|n| n.name != new).find(|n| {
            let both = shared.get(&n.name).copied().unwrap_or(0);
            both >= 2 && both * 2 >= this.len().min(own(n).len())
        });
        alike.map_or(String::new(), |n| {
            format!(" The note {} ({}) looks similar: \"{}\". If the new one makes it wrong, delete it with forget; if both are true, leave it.", n.name, n.date, cut(n.text.lines().next().unwrap_or(""), 160))
        })
    }

    pub fn forget(&self, name: &str) -> Result<String, String> {
        fs::remove_file(self.note_path(name)?).map_err(|_| format!("no note named {}", slug(name)))?;
        self.reindex();
        Ok(format!("Deleted {}.", slug(name)))
    }

    pub fn show(&self, name: &str) -> Result<String, String> {
        fs::read_to_string(self.note_path(name)?).map_err(|_| format!("no note named {}", slug(name)))
    }

    /// For `/memory`.
    pub fn list(&self) -> String {
        self.notes().iter().map(|n| format!("{}  {}  {}\n", n.date, n.name, cut(n.text.lines().next().unwrap_or(""), 100))).collect()
    }

    /// Name and first line of each note, newest first.
    pub fn note_names(&self) -> Vec<(String, String)> {
        self.notes().into_iter().map(|n| (n.name, cut(n.text.lines().next().unwrap_or(""), 100))).collect()
    }

    fn note_path(&self, name: &str) -> Result<PathBuf, String> {
        match slug(name) {
            s if s.is_empty() => Err("the note needs a \"name\"".into()),
            s => Ok(self.root.join("memory").join(format!("{}.md", s))),
        }
    }

    /// All notes, newest first.
    fn notes(&self) -> Vec<Note> {
        self.md_files("memory")
    }
}

fn index_line(n: &Note) -> String {
    format!("- {} ({}): {}\n", n.name, n.date, cut(n.text.lines().next().unwrap_or(""), 160))
}

fn cut(s: &str, n: usize) -> String {
    if s.chars().count() > n {
        format!("{}…", s.chars().take(n).collect::<String>())
    } else {
        s.to_string()
    }
}

#[cfg(test)]
mod testutil {
    use super::Memory;
    use std::path::PathBuf;

    pub(super) fn mem(tag: &str) -> Memory {
        let d = std::env::temp_dir().join(format!("kestrel-mem-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        Memory::open(d)
    }

    pub(super) fn files(d: PathBuf) -> Vec<PathBuf> {
        std::fs::read_dir(d).map(|r| r.map(|e| e.unwrap().path()).collect()).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::testutil::*;
    use super::*;

    #[test]
    fn readonly_defs_only_recall() {
        let defs = readonly_tool_defs();
        let names: Vec<&str> = defs.iter().map(|d| d.get("function").unwrap().get_str("name").unwrap()).collect();
        assert_eq!(names, ["recall"]);
    }

    #[test]
    fn a_note_is_there_in_the_next_session() {
        let m = mem("next");
        m.remember("Answer style!", "Prefers short answers with numbers.").unwrap();
        let next = Memory::open(m.root.clone());
        assert!(next.index.contains("answer-style") && next.index.contains("short answers"), "{}", next.index);
        assert_eq!(next.show("answer-style").unwrap().trim(), "Prefers short answers with numbers.");
        assert!(next.list().contains("answer-style"));
    }

    #[test]
    fn same_name_updates_and_forget_deletes() {
        let m = mem("update");
        m.remember("editor", "Uses nano.").unwrap();
        m.remember("editor", "Uses helix.").unwrap();
        assert_eq!(files(m.root.join("memory")).len(), 1);
        assert!(m.recall("editor").contains("helix") && !m.recall("editor").contains("nano"));
        m.forget("editor").unwrap();
        assert!(m.forget("editor").is_err());
        assert!(!m.recall("editor").contains("helix"));
    }

    #[test]
    fn changes_of_the_notes_can_be_taken_back() {
        let m = mem("takeback");
        let run = |tool: &str, args: &str| m.run(&ToolCall { id: "c".into(), name: tool.into(), arguments: args.into() }, false);
        run("remember", r#"{"name":"planet","text":"Venus"}"#);
        let from = m.changes();
        run("remember", r#"{"name":"planet","text":"Mars"}"#);
        run("remember", r#"{"name":"moon","text":"Io","replaces":"planet"}"#);
        run("remember", r#"{"name":"moon","text":"Io"}"#);
        run("remember", r#"{"name":"sun","text":"hot"}"#);
        m.clone().remember("sun", "changed by the user").unwrap();
        assert!(m.show("planet").is_err());
        let mut back = m.take_back(from);
        back.sort();
        assert_eq!(back, ["moon", "planet"]);
        assert_eq!((m.show("planet").unwrap().trim(), m.show("moon").is_err(), m.show("sun").unwrap().trim()), ("Venus", true, "changed by the user"));
        assert!(m.take_back(from).is_empty() && m.take_back(99).is_empty() && m.changes() == from);
    }

    #[test]
    fn an_outdated_note_does_not_stay_beside_the_new_one() {
        let m = mem("outdated");
        let remember = |args: &str| m.run(&ToolCall { id: "c".into(), name: "remember".into(), arguments: args.into() }, false).1;
        let names = || m.notes().into_iter().map(|n| n.name).collect::<std::collections::BTreeSet<_>>().into_iter().collect::<Vec<_>>();
        assert_eq!(remember(r#"{"name":"rover motor","text":"The rover uses a JGA25 motor."}"#), "Saved as rover-motor.");
        assert_eq!(remember(r#"{"name":"editor","text":"Uses helix."}"#), "Saved as editor.");
        let r = remember(r#"{"name":"drive","text":"The rover now uses a brushless motor."}"#);
        assert!(r.contains("rover-motor (") && r.contains("JGA25") && r.contains("forget") && names().len() == 3, "{}", r);
        let r = remember(r#"{"name":"drive","text":"The rover uses a N20 motor.","replaces":"Rover Motor"}"#);
        assert!(r.contains("rover-motor is deleted") && names() == ["drive", "editor"], "{}", r);
        // nothing is lost by a wrong name
        assert!(remember(r#"{"name":"drive","text":"Four N20.","replaces":"nope"}"#).contains("no note nope"));
        assert!(remember(r#"{"name":"drive","text":"Six N20.","replaces":"drive"}"#).starts_with("Saved as drive.") && names() == ["drive", "editor"]);
        // the same text under another name was not saved, so the old note must stay
        remember(r#"{"name":"wheels","text":"Six N20.","replaces":"drive"}"#);
        assert_eq!(names(), ["drive", "editor"]);
        assert!(remember(r#"{"name":"x","text":"password: hunter2","replaces":"editor"}"#).starts_with("Error") && names().len() == 2);
    }

    #[test]
    fn a_fact_is_never_lost_by_replacing() {
        let m = mem("lost");
        let remember = |args: &str| m.run(&ToolCall { id: "c".into(), name: "remember".into(), arguments: args.into() }, false).1;
        m.remember("wheels", "Four N20.").unwrap();
        m.remember("drive", "Six N20.").unwrap();
        // the text is only in the note that should go: "wheels" exists, but was not changed
        let r = remember(r#"{"name":"wheels","text":"Six N20.","replaces":"drive"}"#);
        assert!(m.notes().iter().any(|n| n.text.trim() == "Six N20."), "{}", r);
    }

    #[test]
    fn notes_about_the_user_are_not_all_alike() {
        let m = mem("alike");
        m.remember("answer style", "The user prefers short answers.").unwrap();
        let r = m.run(&ToolCall { id: "c".into(), name: "remember".into(), arguments: r#"{"name":"dark mode","text":"The user prefers dark mode."}"#.into() }, false).1;
        assert_eq!(r, "Saved as dark-mode.");
    }

    #[test]
    fn notes_saved_in_this_chat_are_known() {
        let mut m = mem("added");
        m.remember("old", "From before.").unwrap();
        m.refresh();
        assert_eq!(m.added(), "");
        m.remember("units", "Wants kelvin.").unwrap();
        assert_eq!(m.added(), format!("- units ({}): Wants kelvin.\n", &crate::harness::now_iso_utc()[..10]));
        assert!(m.remember("other name", "Wants kelvin.").unwrap().contains("already saved as units"));
        assert_eq!(files(m.root.join("memory")).len(), 2);
        m.refresh();
        assert_eq!(m.added(), "");
    }

    #[test]
    fn index_and_recall_stay_small() {
        let m = mem("small");
        for i in 0..150 {
            m.remember(&format!("note {}", i), &format!("topic number {} {}", i, "x ".repeat(3000))).unwrap();
        }
        let next = Memory::open(m.root.clone());
        assert!(next.index.len() < 7000, "{}", next.index.len());
        assert!(next.recall("topic").len() < 16_000);
    }
}
