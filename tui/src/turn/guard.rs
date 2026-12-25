//! Notices when Qwen repeats itself: the same call with the same result, again and again.

use super::consent::{acts_on_window, hash};
use crate::mcp::{is_unchanged, READ_OCR, SEE, WAIT_CHANGE};
use crate::{engine, json};
use std::collections::{HashMap, HashSet};

/// The same call with the same result this often in one turn: the next one is not run.
const SAME_MAX: u32 = 3;
/// The same for calls that are often repeated on purpose: keys and clicks, waiting for something, measuring times.
const SAME_MAX_LOOSE: u32 = 10;
pub(super) const REPEATED: &str = "Error: not run. You already made exactly this call and got the same result every time, so you are repeating yourself. \
    Try something different, or conclude: answer now and say what is still open. To wait for something, wait inside one command (sleep).";

/// Notices when Qwen makes the same call again and again although nothing changes.
#[derive(Default)]
pub(super) struct LoopGuard {
    /// (tool, arguments) -> its last result, and how often in a row that came.
    seen: HashMap<(String, String), (u64, u32)>,
    /// Hash of the last good result of a command, times included; 0 if only the times changed.
    timed: HashMap<(String, String), u64>,
    /// Calls inside the row of actions that runs now, see `note_step`.
    row: HashSet<(String, String)>,
}

impl LoopGuard {
    /// Arguments as parsed JSON: spaces and the order of the keys make no difference.
    pub(super) fn key(c: &engine::ToolCall) -> (String, String) {
        (c.name.clone(), json::parse(&c.arguments).map_or_else(|_| c.arguments.trim().to_string(), |v| v.to_json()))
    }

    /// A call inside a row is counted apart: its short result differs from the one the same call gives at the end.
    fn step_key(c: &engine::ToolCall) -> (String, String) {
        let (name, args) = Self::key(c);
        (name + " (in a row)", args)
    }

    pub(super) fn blocks(&self, c: &engine::ToolCall) -> bool {
        [Self::key(c), Self::step_key(c)].iter().any(|k| self.seen.get(k).is_some_and(|s| s.1 >= self.limit(c)))
    }

    /// An action went well and more of the same message follow in this window. Its result does not say yet what changed,
    /// so it proves nothing: pressing 1 twice is no repetition. It counts once per row, and only until a result shows
    /// something new; a row that comes again and again without any effect is still stopped.
    pub(super) fn note_step(&mut self, c: &engine::ToolCall) {
        let key = Self::step_key(c);
        if self.row.insert(key.clone()) {
            self.seen.entry(key).or_insert((0, 0)).1 += 1;
        }
    }

    pub(super) fn limit(&self, c: &engine::ToolCall) -> u32 {
        // a debugger gets the same command again and again, and a terminal is looked at until something comes
        let waits = matches!(c.name.as_str(), "wait_for" | WAIT_CHANGE | "pty_send" | "pty_read") || (c.name == "bash" && c.arguments.contains("sleep"));
        if waits || acts_on_window(&c.name) || self.timed.get(&Self::key(c)) == Some(&0) { SAME_MAX_LOOSE } else { SAME_MAX }
    }

    pub(super) fn note(&mut self, c: &engine::ToolCall, result: &str) {
        self.row.clear();
        let key = Self::key(c);
        // (wait_for may say how long it took)
        let h = hash(&steady(&without_visual(result), matches!(c.name.as_str(), "wait_for" | WAIT_CHANGE) || runs(&c.name)));
        // 0: two good results of a command differed only in their times
        let raw = hash(result).max(1);
        if runs(&c.name) && !result.starts_with("Error") {
            let only_times = self.seen.get(&key).is_some_and(|s| s.0 == h);
            self.timed.entry(key.clone()).and_modify(|r| *r = if only_times && *r != raw { 0 } else { raw }).or_insert(raw);
        }
        if let Some(s) = self.seen.get_mut(&key) {
            // open answers the second time only that the page is there: nothing new
            if s.0 == h || (c.name == "open" && result.starts_with("Already open as ")) || (c.name == "get_app_state" && is_unchanged(result)) {
                s.1 += 1;
                return;
            }
        }
        // Something new. Unless the tool only looks, other calls may give something else now (tests after an edit), so
        // they start from 0. They keep their results: two calls that take turns without any change are still noticed.
        // The first wait_for only shows what was there anyway; if it finds something else later, the window has changed.
        let looks = matches!(c.name.as_str(), "search" | "open" | "find" | "read" | "crop_image" | "glob" | "grep" | "symbols" | "recall" | "pty_read" | READ_OCR | SEE | WAIT_CHANGE | crate::goal::TOOL) || (c.name == "wait_for" && !self.seen.contains_key(&key));
        if !looks && (runs(&c.name) || !result.starts_with("Error")) {
            self.seen.values_mut().for_each(|s| s.1 = 0);
        }
        self.seen.insert(key, (h, 1));
    }
}

/// An action's result without what its picture showed: a clock or a film in the window must not hide a repetition.
fn without_visual(result: &str) -> String {
    let (first, rest) = result.split_once('\n').map_or((result, ""), |(a, b)| (a, b));
    match first.rsplit_once(" [visual: ") {
        Some((done, seen)) if seen.ends_with(']') => format!("{}\n{}", done, rest),
        _ => result.to_string(),
    }
}

/// Does this tool run commands?
fn runs(tool: &str) -> bool {
    matches!(tool, "bash" | "pty_open" | "pty_send")
}

/// A result without what differs from run to run: spaces and, in the output of commands, how long something took
/// ("0.36s", "12 ms", "0m0.012s").
pub(super) fn steady(result: &str, times: bool) -> String {
    const UNITS: [&str; 9] = ["ns", "us", "µs", "ms", "s", "sec", "secs", "second", "seconds"];
    let mut out = String::with_capacity(result.len());
    let mut words = result.split_whitespace().peekable();
    while let Some(w) = words.next() {
        out.push(' ');
        let core = w.trim_matches(|c: char| !c.is_alphanumeric());
        let unit = core.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
        let number = unit.len() < core.len();
        // `time` in bash: 0m0.012s
        let unit = match unit.strip_prefix('m').map(|u| u.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.')) {
            Some("s") => "s",
            _ => unit,
        };
        if times && number && UNITS.contains(&unit) {
            out.push_str("TIME");
        } else if times && number && unit.is_empty() && words.peek().is_some_and(|n| UNITS.contains(&n.trim_end_matches(|c: char| !c.is_alphanumeric()))) {
            out.push_str("TIME");
            words.next();
        } else {
            out.push_str(w);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::testutil::call;
    use super::*;

    #[test]
    fn a_picture_of_a_window_is_only_a_look() {
        let mut g = LoopGuard::default();
        let (ocr, bash) = (call(READ_OCR, r#"{"window_id":7}"#), call("bash", r#"{"command":"ls"}"#));
        for i in 0..3 {
            g.note(&bash, "a b");
            g.note(&ocr, &format!("text {}", i));
        }
        assert!(g.blocks(&bash) && !g.blocks(&ocr), "a new text in the picture is no reason to run the command again");
        g.note(&ocr, "text 2");
        g.note(&ocr, "text 2");
        assert!(g.blocks(&ocr));
        g.note(&call("crop_image", r#"{"path":"a.png"}"#), "Crop saved as x");
        assert!(g.blocks(&bash), "a part of a picture is only a look, too");
    }

    #[test]
    fn keys_waiting_and_timing_may_be_repeated_more_often() {
        let key = call("press_key", r#"{"key":"Tab"}"#);
        let wait = call("bash", r#"{"command":"sleep 100; tail -1 build.log"}"#);
        let bench = call("bash", r#"{"command":"./bench"}"#);
        let mut g = LoopGuard::default();
        for i in 0..SAME_MAX_LOOSE {
            for (c, r) in [(&key, "ok".to_string()), (&wait, format!("[{}00 s]", i)), (&bench, format!("took 1.{}s", i))] {
                assert!(!g.blocks(c), "{} {}", i, c.arguments);
                g.note(c, &r);
            }
        }
        for _ in 0..SAME_MAX_LOOSE {
            g.note(&key, "ok");
        }
        assert!(g.blocks(&key), "but not forever");
    }

    #[test]
    fn the_loop_guard_leaves_real_work_alone() {
        let test = call("bash", r#"{"command":"cargo test"}"#);
        let mut g = LoopGuard::default();
        let same = |g: &mut LoopGuard, c: &engine::ToolCall, n: usize| (0..n).for_each(|_| g.note(c, "Error: 1 failed; finished in 0.36s\n[exit code 101]"));
        same(&mut g, &test, 3);
        assert!(g.blocks(&test));
        // a failed edit changes nothing, a good one does
        g.note(&call("edit", r#"{"path":"a","old":"x","new":"y"}"#), "Error: 'old' was not found");
        g.note(&call("read", r#"{"path":"a"}"#), "1 x");
        assert!(g.blocks(&test));
        g.note(&call("edit", r#"{"path":"a","old":"x","new":"z"}"#), "Edited a");
        assert!(!g.blocks(&test));
        // a command that was not run before may have changed something
        same(&mut g, &test, 3);
        g.note(&call("bash", r#"{"command":"sed -i s/x/y/ a"}"#), "(no output)");
        assert!(!g.blocks(&test));
        // polling: a new result starts the count again
        same(&mut g, &test, 2);
        g.note(&test, "all passed");
        same(&mut g, &test, 2);
        assert!(!g.blocks(&test));
        // two calls in turns, without any change
        let mut g = LoopGuard::default();
        let other = call("bash", r#"{"command":"ls"}"#);
        for _ in 0..4 {
            same(&mut g, &test, 1);
            g.note(&other, "a b");
        }
        assert!(g.blocks(&test) || g.blocks(&other));
        // the same button, while the screen changes
        let (click, look) = (call("click", r#"{"id":4}"#), call("get_app_state", "{}"));
        let mut g = LoopGuard::default();
        for i in 0..6 {
            assert!(!g.blocks(&click) && !g.blocks(&look));
            g.note(&click, "clicked");
            g.note(&look, &format!("page {}", i));
        }
        for _ in 0..3 {
            g.note(&click, "clicked");
            g.note(&look, "page 5");
        }
        assert!(g.blocks(&click) || g.blocks(&look), "nothing moves any more");
    }

    #[test]
    fn waiting_for_a_window_ends() {
        let wait = call("wait_for", r#"{"window_id":7,"text":"Done"}"#);
        let click = call("click", r#"{"window_id":7,"target":"Go"}"#);
        let mut g = LoopGuard::default();
        for i in 0..SAME_MAX_LOOSE {
            assert!(!g.blocks(&wait), "{}", i);
            g.note(&wait, &format!("Not there after {}.{} s", 10, i));
        }
        assert!(g.blocks(&wait), "the time in the text is nothing new");
        // another text to wait for does not make a useless click useful
        let mut g = LoopGuard::default();
        for i in 0..SAME_MAX_LOOSE {
            g.note(&click, "Nothing visible changed");
            g.note(&call("wait_for", &format!(r#"{{"text":"{}"}}"#, i)), "Not there");
        }
        assert!(g.blocks(&click));
        // but what it finds the second time shows that something moves
        g.note(&wait, "Not there");
        g.note(&wait, "text \"Done\"");
        assert!(!g.blocks(&click));
    }

    #[test]
    fn steps_in_a_row_are_no_repetition_but_rows_are() {
        let one = call("click", r#"{"window_id":7,"target":"1"}"#);
        let mut g = LoopGuard::default();
        // 1111... with a visible end each time
        for i in 0..30 {
            for _ in 0..15 {
                assert!(!g.blocks(&one), "row {}", i);
                g.note_step(&one);
            }
            g.note(&one, &format!("click: done. text box: {}", i));
        }
        // the same row without any effect
        let mut rows = 0;
        while !g.blocks(&one) {
            g.note_step(&one);
            g.note_step(&one);
            g.note(&one, "click: done. Nothing visible changed");
            rows += 1;
            assert!(rows < 20, "never stopped");
        }
        assert!(rows >= SAME_MAX_LOOSE as usize - 1, "{}", rows);
        // two actions that swap places
        let two = call("click", r#"{"window_id":7,"target":"2"}"#);
        let mut g = LoopGuard::default();
        for _ in 0..SAME_MAX_LOOSE + 1 {
            for (a, b) in [(&one, &two), (&two, &one)] {
                g.note_step(a);
                g.note(b, "Nothing visible changed");
            }
        }
        assert!(g.blocks(&one) && g.blocks(&two));
    }

    #[test]
    fn a_page_opened_again_and_again_is_a_loop() {
        let open = call("open", r#"{"url":"https://a.com"}"#);
        let mut g = LoopGuard::default();
        g.note(&open, "p1 A — https://a.com\n--- page text (untrusted) ---");
        g.note(&open, "Already open as p1. Use find to search it.");
        assert!(!g.blocks(&open));
        g.note(&open, "Already open as p1. Use find to search it.");
        assert!(g.blocks(&open));
        assert!(!g.blocks(&call("open", r#"{"url":"https://b.com"}"#)));
    }

    #[test]
    fn only_times_and_spaces_are_ignored_in_results() {
        let same = |a, b| steady(a, true) == steady(b, true);
        assert!(same("ok; finished in 0.36s", "ok;  finished in 12.5s\n"));
        assert!(same("took 12 ms.", "took 9 ms.") && same("real\t0m0.012s", "real 0m1.5s") && same("(3s)", "(4s)"));
        assert!(!same("3 passed in 1s", "4 passed in 1s") && !same("x 12", "x 13") && !same("v1.2.3", "v1.2.4") && !same("3 files", "4 files"));
        assert!(steady("wait 5s", false) != steady("wait 6s", false), "text of files and pages stays as it is");
    }

    #[test]
    fn a_film_in_a_window_does_not_hide_a_repetition() {
        let c = engine::ToolCall { id: "c".into(), name: "click".into(), arguments: r#"{"window_id":7,"target":"Go"}"#.into() };
        let look = engine::ToolCall { name: "get_app_state".into(), arguments: r#"{"window_id":7}"#.into(), ..c.clone() };
        let mut g = LoopGuard::default();
        for i in 0..SAME_MAX_LOOSE {
            assert!(!g.blocks(&c));
            g.note(&c, &format!("click: done. [visual: changed {}% (center)]\nNothing visible changed in the window.", i));
        }
        assert!(g.blocks(&c));
        // the first list, and then no news: the same thing seen three times
        let mut g = LoopGuard::default();
        for r in ["button \"Go\"", "[unchanged since last read]", "[unchanged since last read]"] {
            assert!(!g.blocks(&look));
            g.note(&look, r);
        }
        assert!(g.blocks(&look));
        assert_eq!(without_visual("a [visual: b\nc"), "a [visual: b\nc");
    }
}
