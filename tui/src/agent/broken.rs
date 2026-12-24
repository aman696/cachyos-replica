//! Does a source file still parse after `write` or `edit`? Qwen hears at once which line does not, instead of finding out
//! with the next command or never. Nothing is run: only tree-sitter and kestrel's own JSON reader look at the text.

use crate::syntax;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tree_sitter::{Node, ParseOptions, Parser};

const TIME: Duration = Duration::from_millis(400);
/// Larger files are not looked at.
const TEXT_MAX: u64 = 300 * 1024;
const LINE_CHARS: usize = 100;

/// The first place that does not parse: its line from 1, and what is there.
fn first_error(name: &str, text: &str, cancel: &AtomicBool) -> Option<(usize, String)> {
    let lang = syntax::language(name)?;
    let src = text.to_string();
    let row = syntax::limited(src.len(), Instant::now() + TIME, cancel, move |stop| {
        let mut p = Parser::new();
        p.set_language(&lang).ok()?;
        let mut go_on = |_: &tree_sitter::ParseState| if stop.load(Ordering::SeqCst) { std::ops::ControlFlow::Break(()) } else { std::ops::ControlFlow::Continue(()) };
        let mut read = |at: usize, _| src.as_bytes().get(at..).unwrap_or_default();
        let tree = p.parse_with_options(&mut read, None, Some(ParseOptions::new().progress_callback(&mut go_on)))?;
        find(tree.root_node())
    })??;
    let line = text.lines().nth(row).unwrap_or("").trim();
    Some((row + 1, line.chars().take(LINE_CHARS).collect()))
}

/// Depth first, without recursion: a broken text can be nested deeply.
fn find(root: Node) -> Option<usize> {
    let mut walk = root.walk();
    loop {
        let n = walk.node();
        if n.is_missing() || n.is_error() {
            return Some(n.start_position().row);
        }
        if n.has_error() && walk.goto_first_child() {
            continue;
        }
        while !walk.goto_next_sibling() {
            if !walk.goto_parent() {
                return None;
            }
        }
    }
}

/// What to tell Qwen about the file it has just changed; None: nothing. `before`: its text until then. Where that did not
/// parse either, the grammar may lack something that is right (macros), so nothing is said.
pub(super) fn note(path: &Path, before: Option<&str>, cancel: &AtomicBool) -> Option<String> {
    let now = text_of(path)?;
    let name = path.to_string_lossy();
    if name.ends_with(".json") {
        let bad = |t: &str| crate::json::parse(t).is_err();
        return (bad(&now) && !before.is_some_and(bad)).then(|| "[kestrel: this file is not valid JSON now. Fix it before you go on.]".into());
    }
    let (row, line) = first_error(&name, &now, cancel)?;
    if before.is_some_and(|b| first_error(&name, b, cancel).is_some()) {
        return None;
    }
    Some(format!("[kestrel: this file does not parse now. The first problem is at or before line {}: {}\nFix it before you go on, unless you know that it is right.]", row, crate::sanitize::clean(&line)))
}

/// The text of a file that is small enough to be looked at.
pub(super) fn text_of(path: &Path) -> Option<String> {
    let looked_at = path.extension().is_some_and(|e| e == "json") || syntax::language(&path.to_string_lossy()).is_some();
    let small = path.metadata().is_ok_and(|m| m.is_file() && m.len() <= TEXT_MAX);
    if looked_at && small { std::fs::read_to_string(path).ok() } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_an_edit_broke_is_named_with_its_line() {
        let d = std::env::temp_dir().join(format!("kestrel-broken-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let after = |name: &str, before: Option<&str>, now: &str| {
            std::fs::write(d.join(name), now).unwrap();
            note(&d.join(name), before, &AtomicBool::new(false))
        };
        for (name, good, bad, line) in [
            ("a.rs", "fn a() -> i32 {\n    1\n}\n", "fn a() -> i32 {\n    1 +\n}\n", 2),
            ("a.py", "def f(x):\n    return x\n", "def f(x):\n    return (x\n", 2),
            ("a.c", "int f(void) {\n  return 1;\n}\n", "int f(void) {\n  return 1\n}\n", 2),
            ("a.js", "const a = [1, 2];\n", "const a = [1, 2;\n", 1),
            ("a.ts", "let a: number = 1;\n", "let a: number = ;\n", 1),
        ] {
            assert_eq!(after(name, None, good), None, "{}", name);
            let told = after(name, Some(good), bad).unwrap_or_else(|| panic!("{}: not noticed", name));
            assert!(told.contains(&format!("line {}:", line)), "{}: {}", name, told);
            assert_eq!(after(name, Some(bad), bad), None, "{}: it was so before", name);
        }
        assert!(after("a.json", Some("{}"), "{\"a\":}").unwrap().contains("not valid JSON") && after("a.json", None, "{\"a\":1}").is_none());
        for name in ["a.txt", "a.md", "Makefile"] {
            assert_eq!(after(name, None, "fn ("), None);
        }
        std::fs::remove_dir_all(&d).unwrap();
    }
}
