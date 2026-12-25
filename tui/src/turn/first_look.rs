//! The first look at the desktop, before Qwen is asked: nearly every task in a window began with the same request, "read this
//! window", and each request is a pause of about two seconds. It is only done when the user speaks of the screen, and the
//! reading runs as a call like Qwen's own, with the same checks and marks.

use crate::engine::ToolCall;
use crate::mcp::Mcp;
use std::sync::atomic::AtomicBool;

/// The call that kestrel makes by itself.
pub(super) const ID: &str = "look0";
/// Words with which people speak of the screen, and nearly nothing else.
const SCREEN: [&str; 13] = ["window", "windows", "click", "button", "screen", "desktop", "dialog", "checkbox", "popup", "dropdown", "toolbar", "taskbar", "slider"];
/// These also stand in questions about code, so they only count together with the name of a program that is open.
const MAYBE: [&str; 11] = ["press", "type", "fill", "select", "tick", "scroll", "field", "form", "tab", "menu", "enter"];
/// Parts of a program's id that many have.
const GROUPS: [&str; 10] = ["org", "com", "net", "gnome", "kde", "github", "desktop", "app", "browser", "client"];
/// Words of a title that say nothing about which window is meant.
const COMMON: [&str; 18] = [
    "the", "and", "for", "with", "from", "new", "tab", "window", "home", "desktop", "file", "files", "app", "this", "your", "you", "page", "untitled",
];

fn words(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
}

/// The window the user means, if that is clear: by its id, else by the name of its program, else (`titles`) by words of its
/// title.
fn meant(said: &[String], windows: &[(u64, &str, &str)], titles: bool) -> Option<u64> {
    // "window 7", "window_id 7", "window id 7"
    let id = said.iter().enumerate().filter(|(_, w)| *w == "window").find_map(|(i, _)| said[i + 1..].iter().find(|w| *w != "id")?.parse::<u64>().ok());
    if let Some(id) = id {
        return windows.iter().any(|w| w.0 == id).then_some(id);
    }
    let only = |fits: &dyn Fn(&(u64, &str, &str)) -> bool| {
        let mut found = windows.iter().filter(|w| fits(w));
        found.next().filter(|_| found.next().is_none()).map(|w| w.0)
    };
    let named = |s: &str, common: &[&str]| words(s).iter().any(|w| w.len() >= 3 && !common.contains(&w.as_str()) && said.contains(w));
    only(&|w| named(w.1, &GROUPS)).or_else(|| only(&|w| titles && named(w.2, &COMMON)))
}

/// What to do first: read the window that is meant, or only list the windows. Nothing if the user does not speak of the
/// screen. `asked`: the user's own words.
pub(super) fn calls(m: &mut Mcp, asked: &str, cancel: &AtomicBool) -> Vec<ToolCall> {
    let said = words(asked);
    let says = |list: &[&str]| said.iter().any(|w| list.contains(&w.as_str()));
    if !m.is_tool(super::steps::LOOK) || !m.is_tool("list_windows") || !(says(&SCREEN) || says(&MAYBE)) {
        return Vec::new();
    }
    m.refresh_windows(cancel);
    let sure = says(&SCREEN);
    let (name, arguments) = match meant(&said, &m.windows(), sure) {
        Some(id) => (super::steps::LOOK, format!("{{\"window_id\":{}}}", id)),
        None if !sure => return Vec::new(),
        None => ("list_windows", "{}".to_string()),
    };
    vec![ToolCall { id: ID.into(), name: name.into(), arguments }]
}

#[cfg(test)]
mod tests {
    use super::super::stop_mcp;
    use super::super::testutil::*;
    use super::*;
    use crate::engine::testutil::mock_server_log;
    use std::fs;

    #[test]
    fn the_window_that_is_meant() {
        let w = [(7, "zen", "Shop - Zen Browser"), (8, "org.gnome.Calculator", "Calculator"), (9, "org.gnome.TextEditor", "notes.txt"), (10, "foot", "build"), (11, "foot", "logs")];
        for (said, id) in [
            ("in the zen window (window_id 7) press Buy", Some(7)), ("window 9: type hello", Some(9)), ("click 3 in the calculator", Some(8)), ("add a line in notes in the window", Some(9)),
            ("press Return in the logs window", Some(11)), ("window 99, click OK", None), ("click in foot", None), ("click OK in gnome", None), ("click on it", None),
            ("in zen and the calculator click 1", None),
        ] {
            assert_eq!(meant(&words(said), &w, true), id, "{}", said);
        }
    }

    #[test]
    fn the_first_request_shows_the_window_already() {
        let Some(d) = isolated("first_look", "the_first_request_shows_the_window_already") else { return };
        script(&d.join("bin/computer-use-linux"), FAKE_GUI);
        fs::write(d.join("screen"), "2 files").unwrap();
        fs::write(d.join("windows"), r#"{"8":"zen"}"#).unwrap();
        let ask = |prompt: &str, more: Vec<Vec<(String, u64)>>| {
            let (port, reqs) = mock_server_log(more.into_iter().chain([done("a", 0)]).collect());
            let (_, asked) = talk(&gui_cfg(port), prompt, &[], Some(true));
            let reqs = reqs.lock().unwrap().clone();
            (reqs, asked)
        };
        let (reqs, _) = ask("press Go in the files window", vec![]);
        assert!(reqs.len() == 1 && reqs[0].contains("2 files") && reqs[0].contains("untrusted"), "{:?}", reqs);
        // not about the screen, or not clear which: no window is read
        for q in ["what are files in Linux?", "what type has App in main.rs?"] {
            let (reqs, _) = ask(q, vec![]);
            assert!(!reqs[0].contains("2 files") && !reqs[0].contains("look0"), "{:?}", reqs);
        }
        let (reqs, _) = ask("type hello into zen", vec![]);
        assert!(reqs[0].contains("look0"), "{:?}", reqs);
        let (reqs, _) = ask("click on OK", vec![]);
        assert!(!reqs[0].contains("2 files") && reqs[0].contains("org.files"), "{:?}", reqs);
        // a browser: what was read counts as web text, so the first step is asked, once and with all steps
        let go = tool("steps", r#"{"window_id":8,"steps":[{"do":"click","target":"Go"},{"do":"click","target":"Go"}]}"#, 0);
        let (reqs, asked) = ask("press Go in zen, in its window", vec![go]);
        assert!(reqs.len() == 2 && asked.len() == 1 && asked[0].contains("1. Click Go (2 times)"), "{:?} {:?}", asked, reqs);
        assert_eq!(fs::read_to_string(d.join("log")).unwrap().matches("click\n").count(), 2);
        stop_mcp();
    }
}
