//! `/see [FILE] [QUESTION]`: which image, and what the user asks about it.

use super::{Action, App, Block};
use crate::turn::{See, ToolScope};
use std::path::{Path, PathBuf};

/// A path at the start of `arg`, and the rest. A path has a slash or the ending of an image; with spaces it needs quotes.
fn parse(arg: &str) -> See {
    let (first, rest) = match arg.chars().next().filter(|c| matches!(c, '"' | '\'')) {
        Some(q) => arg[1..].split_once(q).unwrap_or((&arg[1..], "")),
        None => arg.split_once(char::is_whitespace).unwrap_or((arg, "")),
    };
    let low = first.to_lowercase();
    let is_path = first.starts_with(['/', '~', '.']) || [".png", ".jpg", ".jpeg", ".gif", ".bmp", ".webp"].iter().any(|e| low.ends_with(e));
    let (path, question) = if is_path { (Some(expand(first)), rest) } else { (None, arg) };
    let question = question.trim();
    See { path, question: if question.is_empty() { "What is in this image?" } else { question }.into() }
}

fn expand(p: &str) -> PathBuf {
    match (p.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => Path::new(&home).join(rest),
        _ => super::saved::cwd().join(p),
    }
}

impl App {
    pub(super) fn see(&mut self, arg: &str) -> Action {
        let why = if !self.cfg.chat {
            "/see works in laptop mode only (/mode chat)."
        } else if self.cfg.tools != ToolScope::Full {
            "/see does not work with --tools web, readonly or none."
        } else {
            return Action::See(Box::new(parse(arg)));
        };
        self.push(Block::Error(why.into()));
        Action::None
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::{app, enter, is_error};
    use super::*;

    #[test]
    fn see_takes_a_file_or_the_clipboard() {
        let p = |a: &str| parse(a);
        assert_eq!(p(""), See { path: None, question: "What is in this image?".into() });
        assert_eq!(p("what is R3?"), See { path: None, question: "what is R3?".into() });
        assert_eq!(p("/a/b.png  why?"), See { path: Some("/a/b.png".into()), question: "why?".into() });
        assert_eq!(p("\"/a/b c.png\" why?"), See { path: Some("/a/b c.png".into()), question: "why?".into() });
        assert!(p("Shot.PNG").path.is_some_and(|x| x.is_absolute() && x.ends_with("Shot.PNG")));
    }

    #[test]
    fn see_is_for_laptop_mode_with_all_tools() {
        let mut a = app(false, true, "see");
        for c in ["/see what?", "/paste-img what?"] {
            assert!(matches!(enter(&mut a, c), Action::See(s) if s.question == "what?" && s.path.is_none()));
        }
        a.cfg.tools = ToolScope::Web;
        assert!(enter(&mut a, "/see") == Action::None && is_error(&a));
        let mut a = app(false, false, "seevm");
        assert!(enter(&mut a, "/see") == Action::None && is_error(&a));
    }
}
