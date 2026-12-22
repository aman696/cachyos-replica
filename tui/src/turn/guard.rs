//! Notices when Qwen repeats itself: the same call with the same result, again and again.

use super::consent::{hash, GUI_ACTS};
use crate::{engine, json};
use std::collections::HashMap;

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
}

impl LoopGuard {
    /// Arguments as parsed JSON: spaces and the order of the keys make no difference.
    fn key(c: &engine::ToolCall) -> (String, String) {
        (c.name.clone(), json::parse(&c.arguments).map_or_else(|_| c.arguments.trim().to_string(), |v| v.to_json()))
    }

    pub(super) fn blocks(&self, c: &engine::ToolCall) -> bool {
        self.seen.get(&Self::key(c)).is_some_and(|s| s.1 >= self.limit(c))
    }

    pub(super) fn limit(&self, c: &engine::ToolCall) -> u32 {
        let waits = c.name == "bash" && c.arguments.contains("sleep");
        if waits || GUI_ACTS.contains(&c.name.as_str()) || self.timed.get(&Self::key(c)) == Some(&0) { SAME_MAX_LOOSE } else { SAME_MAX }
    }

    pub(super) fn note(&mut self, c: &engine::ToolCall, result: &str) {
        let key = Self::key(c);
        let h = hash(&steady(result, c.name == "bash"));
        // 0: two good results of a command differed only in their times
        let raw = hash(result).max(1);
        if c.name == "bash" && !result.starts_with("Error") {
            let only_times = self.seen.get(&key).is_some_and(|s| s.0 == h);
            self.timed.entry(key.clone()).and_modify(|r| *r = if only_times && *r != raw { 0 } else { raw }).or_insert(raw);
        }
        if let Some(s) = self.seen.get_mut(&key) {
            // open answers the second time only that the page is there: nothing new
            if s.0 == h || (c.name == "open" && result.starts_with("Already open as ")) {
                s.1 += 1;
                return;
            }
        }
        // Something new. Unless the tool only looks, other calls may give something else now (tests after an edit), so
        // they start from 0. They keep their results: two calls that take turns without any change are still noticed.
        let looks = matches!(c.name.as_str(), "search" | "open" | "find" | "read" | "glob" | "grep" | "recall");
        if !looks && (c.name == "bash" || !result.starts_with("Error")) {
            self.seen.values_mut().for_each(|s| s.1 = 0);
        }
        self.seen.insert(key, (h, 1));
    }
}

/// A result without what differs from run to run: spaces and, in the output of commands, how long something took
/// ("0.36s", "12 ms", "0m0.012s").
fn steady(result: &str, times: bool) -> String {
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
}
