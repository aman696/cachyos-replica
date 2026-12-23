//! Memory that lasts between sessions (laptop mode only): one note per Markdown file in `memory/`, and every
//! finished chat in `chats/`. Plain files the user can read, edit and delete. Lines that look like passwords or keys
//! are never written. `dossiers/` holds research the user chose to keep: web text, so it never gets into the notes
//! index or `recall`.

mod chats;
mod dossiers;
mod recall;
pub(crate) mod secrets;
mod store;

use crate::engine::ToolCall;
use crate::json::{self, Val};
use crate::sanitize;
use secrets::secret_like;
use std::fs;
use std::path::{Path, PathBuf};
use store::{slug, Note};

const INDEX_CAP: usize = 6000;

#[derive(Clone)]
pub struct Memory {
    root: PathBuf,
    /// This session's file in `chats/`.
    chat: String,
    /// The notes' first lines, as given to Qwen. Read once per chat: a changed prompt start would make the engine
    /// read the whole chat again.
    pub index: String,
}

pub fn tool_defs() -> Vec<Val> {
    let v = json::parse(
        r#"[
 {"type":"function","function":{"name":"remember","description":"Save one lasting fact, preference or decision of the user or their projects for later sessions. 'name' is a short title; an existing name is replaced. Never passwords or keys.","parameters":{"type":"object","properties":{"name":{"type":"string"},"text":{"type":"string"}},"required":["name","text"]}}},
 {"type":"function","function":{"name":"recall","description":"Search saved notes and all earlier chats by words. Returns the best matches with dates; without words the newest chats.","parameters":{"type":"object","properties":{"query":{"type":"string"}},"required":["query"]}}},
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
        let mut m = Memory { root, chat: String::new(), index: String::new() };
        m.new_chat();
        m
    }

    /// Read the index again, for a new chat.
    fn refresh(&mut self) {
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
            "remember" => self.remember(&what, &s("text")),
            _ => self.forget(&what),
        };
        match res {
            Ok(r) => (label, r),
            Err(e) => (format!("{} ✗", label), format!("Error: {}", e)),
        }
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
        Ok(format!("Saved as {}.", slug(name)))
    }

    pub fn forget(&self, name: &str) -> Result<String, String> {
        fs::remove_file(self.note_path(name)?).map_err(|_| format!("no note named {}", slug(name)))?;
        Ok(format!("Deleted {}.", slug(name)))
    }

    pub fn show(&self, name: &str) -> Result<String, String> {
        fs::read_to_string(self.note_path(name)?).map_err(|_| format!("no note named {}", slug(name)))
    }

    /// For `/memory`.
    pub fn list(&self) -> String {
        self.notes().iter().map(|n| format!("{}  {}  {}\n", n.date, n.name, cut(n.text.lines().next().unwrap_or(""), 100))).collect()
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
    format!("- {}: {}\n", n.name, cut(n.text.lines().next().unwrap_or(""), 160))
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
    fn notes_saved_in_this_chat_are_known() {
        let mut m = mem("added");
        m.remember("old", "From before.").unwrap();
        m.refresh();
        assert_eq!(m.added(), "");
        m.remember("units", "Wants kelvin.").unwrap();
        assert_eq!(m.added(), "- units: Wants kelvin.\n");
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
