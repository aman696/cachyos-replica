//! kestrel's own skills, for coding. They are part of the program and were read by its makers, so they are on by default and
//! are not a stranger's text: opening one brings no questions. Nothing in a folder can take the place of one (`find.rs`
//! refuses their names). `/skills off NAME` turns one off. Sources and licences: `own/SOURCES.md`.

use super::front;

/// The start of the text of one that the user chose for a question.
pub(super) const MARK: &str = "\n\n[kestrel: its own skill ";

const TEXTS: [&str; 5] =
    [include_str!("own/fix-bug.md"), include_str!("own/build-feature.md"), include_str!("own/refactor.md"), include_str!("own/write-tests.md"), include_str!("own/review-code.md")];

#[derive(Clone, Debug, PartialEq)]
pub struct Own {
    pub name: String,
    pub about: String,
    /// Without the head.
    text: &'static str,
}

pub fn all() -> Vec<Own> {
    let one = |t: &&'static str| {
        let head = front::parse(t).ok()?;
        let text = t.splitn(3, "---\n").nth(2)?.trim();
        Some(Own { name: head.name?, about: head.description?, text })
    };
    TEXTS.iter().filter_map(one).collect()
}

pub fn named(name: &str) -> Option<Own> {
    all().into_iter().find(|o| o.name.eq_ignore_ascii_case(name))
}

impl Own {
    pub fn bytes(&self) -> u64 {
        self.text.len() as u64
    }

    pub(super) fn opened(&self) -> String {
        format!("kestrel's own skill {}. Work through it step by step for this task. The user's words come first.\n\n{}", self.name, self.text)
    }

    pub(super) fn in_message(&self) -> String {
        format!("{}{} for this question.]\n{}", MARK, self.name, self.text)
    }
}

/// The part of the system prompt.
pub(super) fn prompt(on: &[Own]) -> String {
    if on.is_empty() {
        return String::new();
    }
    let lines: String = on.iter().map(|o| format!("- {}: {}\n", o.name, o.about)).collect();
    format!("\n\nkestrel's own skills for work on code. When a task fits one, open it with the tool skill before you begin, and work by it. Not for a question that needs no work on files.\n{}", lines)
}
