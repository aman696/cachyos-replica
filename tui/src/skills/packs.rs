//! Packs: the user's own short notes for a subject, one Markdown file each in `packs/`. `/pack NAME` loads one for a chat.
//! At the start of the chat it goes into the system prompt; later it comes with the next question, because a changed start
//! would make the engine read the whole chat again.

use super::find::{is_name, one_line, seen, text_file};
use super::state::write_private;
use std::fs;
use std::path::{Path, PathBuf};

/// Tokens from which a pack gets a warning, and from which it is not loaded.
pub const LONG: usize = 3000;
pub const MOST: usize = 12_000;
/// `/pack` has its own meaning for these.
const WORDS: [&str; 3] = ["off", "new", "list"];

/// How a pack begins that comes with a question.
pub(super) const MARK: &str = "\n\n[kestrel: the user loaded the pack ";

/// How the remark begins that a pack is gone.
pub(super) const GONE: &str = "\n\n[kestrel: the user took out of this chat the pack ";

/// Qwen's earlier answers still follow the pack, and it would copy them.
pub(super) fn gone(name: &str) -> String {
    format!("{}{}. Its notes no longer apply: do not follow them, also where your earlier answers did.]", GONE, name)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    /// In the system prompt.
    Start,
    /// It comes with the next question.
    Next,
    /// It came with a question of this chat.
    Sent,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pack {
    pub name: String,
    text: String,
    pub place: Place,
}

/// Roughly, as `compact::est_tokens`.
pub fn tokens(text: &str) -> usize {
    (text.len() * 2).div_ceil(7)
}

fn count(n: usize) -> String {
    if n < 1000 { n.to_string() } else { format!("{},{:03}", n / 1000, n % 1000) }
}

fn file(data: &Path, name: &str) -> Result<PathBuf, String> {
    match is_name(name) && !WORDS.contains(&name) {
        true => Ok(data.join("packs").join(format!("{}.md", name))),
        false => Err("The name of a pack has only a-z, 0-9, - and _, and is not off, new or list.".into()),
    }
}

/// What `/pack new` writes.
fn template(name: &str) -> String {
    format!("# {}\n\n## Versions and pins\n\n- \n\n## Rules\n\n- \n\n## Example\n\n", name)
}

pub fn new(data: &Path, name: &str) -> Result<PathBuf, String> {
    let f = file(data, name)?;
    if f.symlink_metadata().is_ok() {
        return Err(format!("There is a pack {} already: {}", name, f.display()));
    }
    write_private(&f, template(name).as_bytes()).map(|()| f)
}

pub fn load(data: &Path, name: &str, place: Place) -> Result<Pack, String> {
    let f = file(data, name)?;
    let text = text_file(&f).map_err(|why| match why.as_str() {
        "is not there" => format!("There is no pack {}. /pack lists them, /pack new {} makes one.", name, name),
        _ => format!("The pack {} {}.", name, why),
    })?;
    if text.trim().is_empty() || text == template(name) {
        return Err(format!("The pack {} is still empty. Fill it in first: {}", name, f.display()));
    }
    let n = tokens(&text);
    if n > MOST {
        return Err(format!("The pack {} is too long: about {} tokens, and {} is the most. Keep only what Qwen cannot know.", name, count(n), count(MOST)));
    }
    Ok(Pack { name: name.into(), text: seen(&text).trim().to_string(), place })
}

/// Name, first line and tokens of every pack.
pub fn list(data: &Path) -> Vec<(String, String, usize)> {
    let mut v: Vec<_> = fs::read_dir(data.join("packs"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_str()?.strip_suffix(".md")?.to_string();
            file(data, &name).ok()?;
            let text = text_file(&e.path()).unwrap_or_default();
            let first = text.lines().map(|l| l.trim_start_matches(['#', ' '])).find(|l| !l.trim().is_empty()).unwrap_or("");
            Some((name, one_line(first).chars().take(80).collect(), tokens(&text)))
        })
        .collect();
    v.sort();
    v
}

impl Pack {
    pub fn tokens(&self) -> usize {
        tokens(&self.text)
    }

    /// A remark for the user, if it is long.
    pub fn warning(&self) -> String {
        let n = self.tokens();
        if n > LONG { format!(" It is long (about {} tokens): Qwen follows short notes better, and each question has less room.", count(n)) } else { String::new() }
    }

    /// The end of the system prompt.
    pub(super) fn at_start(&self) -> String {
        format!("\n\nThe user's own notes for this chat, pack {} (what the user says in the chat comes first):\n{}", self.name, self.text)
    }

    pub(super) fn in_message(&self) -> String {
        format!("{}{} here: their own notes for this chat. What they say in the chat comes first.]\n{}", MARK, self.name, self.text)
    }

    /// Is it in this prompt of the chat?
    pub fn is_in(&self, prompt: &str) -> bool {
        prompt.contains(&self.in_message())
    }

    /// The prompt without it.
    pub fn taken_out(&self, prompt: &str) -> String {
        prompt.replace(&self.in_message(), "")
    }
}
