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

/// Messages with a refused repetition: from the second on Qwen reads LAST_CHANCE, and after the last one the tools are over.
const WARN_AT: u32 = 2;
const END_AT: u32 = 4;
/// Steps in a row without news, whatever their calls look like: Qwen can search for the same thing with another number each
/// time. A result that was there before counts 3, a command that worked and printed nothing 1: it may have changed a file.
const STALE_MAX: u32 = 60;
const STALE: u32 = 3;
/// How many calls taking turns are noticed: edit, test, edit back, test.
const CYCLE_MAX: usize = 4;
/// What a refusal of this guard starts with.
const REFUSED: &str = "Error: not run. You already made exactly this call";
const LAST_CHANCE: &str = "Error: not run. You already made exactly this call, and you were told that it gives the same result every time. Asking again changes nothing. ";
const OR_ANSWER: &str = " Or answer now: say what you know and what is still open. If you go on repeating calls, there will be no more tools for this question.";
/// Asks for the note with which a fresh start begins; `{}` is the last call.
pub(super) const NOTE_ASK: &str = "(kestrel: you are going round in circles. Your last steps, such as {}, gave nothing new. They are removed now, and you get a fresh \
    start with the user's task and a note. Write this note, for yourself. Use these headings: Parts of the task (every single part that the user asked for, each with \
    done, half done or not started); Files changed (and what in them); Facts found (causes, paths with line numbers, commands that work); Answered already (what you \
    kept looking up, and its answer, or that there is none); Next step (one concrete action that brings the task forward, not a search you did before). Only what is \
    in the chat, no guesses. At most 600 words. Do not call tools and do not answer the user now.)";
pub(super) const NO_NOTE: &str = "(There is no note. Look at the files as they are now, once, and see which parts of the task are done.)";
/// Stands behind the user's task after a fresh start.
pub(super) fn fresh_start(n: u32, max: u32, note: &str) -> String {
    format!(
        "\n\n(kestrel: you have worked on this already, and then you went round in circles. This is fresh start {} of {}. Your note from before:\n\n{}\n\nThe files are as you left them. \
         Do not look up again what the note answers. Go on with its next step, do every part that is not done, check it, and then answer. Do not mention this remark.)",
        n, max, note
    )
}
/// For Qwen, when the tools are over.
pub(super) const LOOP_ENDED: &str = "(kestrel: you kept repeating calls that give nothing new, so there are no more tools for this question. Answer now with what the results \
    above show. Say plainly what is done, what is not done, and what stopped you. Claim nothing that no result shows.)";

/// Is this result a refusal of a repeated call?
pub(super) fn is_refusal(result: &str) -> bool {
    result.starts_with(REFUSED)
}

/// What Qwen can do instead of this call.
fn instead(tool: &str) -> &'static str {
    match tool {
        "wait_for" | WAIT_CHANGE | "pty_read" | "pty_send" => "To wait longer, wait inside one call: bash with sleep 60, or the longest wait that the tool takes. If nothing comes, look for the reason in another way.",
        "get_app_state" | "list_windows" | READ_OCR | SEE => "The window has not changed. Act on it (click, type_text, press_key), or look at another window.",
        t if acts_on_window(t) => "This action has no effect. Read the window with get_app_state, and take another element or another way.",
        "edit" | "write" => "Read the lines of the file as they are now, and copy them exactly into a different edit.",
        "read" | "glob" | "grep" | "symbols" | "find" | "open" | "search" | "links" | "recall" => "The result is above in this chat: use it. If it is not enough, ask for something else: another path, pattern, offset or page.",
        _ => "Change something first (the arguments, a file, the command), or take another tool.",
    }
}

/// One call that ran, for finding calls that take turns.
struct Ran {
    key: (String, String),
    result: u64,
    limit: u32,
}

/// Notices when Qwen makes the same call again and again although nothing changes.
pub(super) struct LoopGuard {
    /// Repetitions end the use of tools, and calls that take turns are noticed. Off with KESTREL_ERRORS=short.
    ends: bool,
    /// The last calls that ran.
    ran: Vec<Ran>,
    /// Messages with a refused call; a message with something new takes one off, a change all.
    strikes: u32,
    /// In the message that runs now: a call was refused, one found something new.
    refused: bool,
    fresh: bool,
    /// (tool, arguments) -> its last result, and how often in a row that came.
    seen: HashMap<(String, String), (u64, u32)>,
    /// Hash of the last good result of a command, times included; 0 if only the times changed.
    timed: HashMap<(String, String), u64>,
    /// Calls inside the row of actions that runs now, see `note_step`.
    row: HashSet<(String, String)>,
    /// All results so far, and how much came since the last new one, see STALE_MAX.
    results: HashSet<u64>,
    stale: u32,
}

impl Default for LoopGuard {
    fn default() -> Self {
        Self::new(true)
    }
}

impl LoopGuard {
    pub(super) fn new(ends: bool) -> Self {
        LoopGuard { ends, ran: Vec::new(), strikes: 0, refused: false, fresh: false, seen: HashMap::new(), timed: HashMap::new(), row: HashSet::new(), results: HashSet::new(), stale: 0 }
    }

    /// As new, with the same setting.
    pub(super) fn reset(&mut self) {
        *self = Self::new(self.ends);
    }

    /// What Qwen is told instead of the result of a call that `blocks`.
    pub(super) fn refuse(&mut self, c: &engine::ToolCall) -> String {
        self.refused = true;
        if self.ends && self.strikes + 1 >= WARN_AT { format!("{}{}{}", LAST_CHANCE, instead(&c.name), OR_ANSWER) } else { REPEATED.into() }
    }

    /// All calls of a message have their results. Several refusals in one message count once: Qwen had not read the first.
    /// Returns whether it brought something new.
    pub(super) fn end_message(&mut self) -> bool {
        let news = !self.refused && self.stale == 0;
        match (std::mem::take(&mut self.refused), std::mem::take(&mut self.fresh)) {
            (true, _) => self.strikes += 1,
            (_, true) => self.strikes = self.strikes.saturating_sub(1),
            _ => {}
        }
        news
    }

    /// Qwen goes round in circles, whatever it is told.
    pub(super) fn ended(&self) -> bool {
        self.ends && (self.strikes >= END_AT || self.stale >= STALE_MAX)
    }

    /// Counts the steps that bring no news. Waiting, and acting on a window, have limits of their own.
    fn note_news(&mut self, c: &engine::ToolCall, result: &str, h: u64) {
        if c.name == crate::goal::TOOL || acts_on_window(&c.name) || self.limit(c) == SAME_MAX_LOOSE {
            return;
        }
        let changed = matches!(c.name.as_str(), "write" | "edit") && !result.starts_with("Error");
        if self.results.insert(h) || changed {
            self.stale = 0;
        } else {
            self.stale += if result.starts_with("(no output)") { 1 } else { STALE };
        }
    }

    /// Would this call begin the next round of 2 to 4 calls that took turns with the same results each time?
    fn in_a_cycle(&self, key: &(String, String)) -> bool {
        self.ends && (2..=CYCLE_MAX).any(|n| {
            let Some(last) = self.ran.len().checked_sub(n).map(|i| &self.ran[i..]) else { return false };
            let long = n * last.iter().map(|r| r.limit).max().unwrap_or(0) as usize;
            let Some(all) = self.ran.len().checked_sub(long).map(|i| &self.ran[i..]) else { return false };
            last.iter().any(|r| r.key == *key) && all.iter().zip(&all[n..]).all(|(a, b)| a.key == b.key && a.result == b.result)
        })
    }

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
        [Self::key(c), Self::step_key(c)].iter().any(|k| self.seen.get(k).is_some_and(|s| s.1 >= self.limit(c))) || self.in_a_cycle(&Self::key(c))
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
        self.ran.push(Ran { key: key.clone(), result: h, limit: self.limit(c) });
        self.note_news(c, result, h);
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
        let looks = matches!(c.name.as_str(), "search" | "open" | "find" | "read" | "crop_image" | crate::agent::LOOK | "glob" | "grep" | "symbols" | "recall" | "pty_read" | READ_OCR | SEE | WAIT_CHANGE | crate::goal::TOOL) || (c.name == "wait_for" && !self.seen.contains_key(&key));
        self.fresh |= !result.starts_with("Error");
        if !looks && (runs(&c.name) || !result.starts_with("Error")) {
            // (a command can be a mere look: only a change that is sure takes away the strikes)
            if !runs(&c.name) {
                self.strikes = 0;
            }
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

    /// Runs or refuses each call as a message of its own, until the tools are over; how many ran and what was refused.
    fn play(g: &mut LoopGuard, calls: &[(engine::ToolCall, &str)], rounds: usize) -> (usize, Vec<String>) {
        let (mut ran, mut no) = (0, Vec::new());
        for (c, result) in (0..rounds).flat_map(|_| calls) {
            if g.ended() {
                break;
            }
            if g.blocks(c) {
                no.push(g.refuse(c));
            } else {
                ran += 1;
                g.note(c, result);
            }
            g.end_message();
        }
        (ran, no)
    }

    #[test]
    fn a_repetition_is_refused_then_warned_then_ended() {
        let look = call("get_app_state", r#"{"window_id":7}"#);
        let mut g = LoopGuard::new(true);
        let (ran, no) = play(&mut g, &[(look.clone(), "button")], 30);
        assert_eq!((ran, no.len()), (SAME_MAX as usize, END_AT as usize));
        assert!(no[0] == REPEATED && no.iter().all(|r| is_refusal(r)) && g.ended());
        assert!(no[1..].iter().all(|r| r.contains("Act on it (click") && r.contains("no more tools for this question")), "{:?}", no);
    }

    #[test]
    fn the_same_search_with_another_number_each_time_is_a_loop() {
        // seen in a real run: about 900 times
        let search = |i: usize| call("bash", &format!(r#"{{"command":"grep -n top main.py -B{}0000 | tail -1"}}"#, i));
        let mut g = LoopGuard::default();
        let ran = (0..100).take_while(|i| play(&mut g, &[(search(*i), "785: type=")], 1).0 == 1).count();
        assert!(ran == 1 + (STALE_MAX / STALE) as usize && g.ended(), "{}", ran);
        // something new in between, or a change: work
        for new in [call("read", r#"{"path":"a"}"#), call("edit", r#"{"path":"a"}"#)] {
            let mut g = LoopGuard::default();
            for i in 0..100 {
                let text = if new.name == "edit" { "Edited a".to_string() } else { format!("1 line {}", i) };
                let other = if i % 15 == 0 { (new.clone(), text.as_str()) } else { (search(i), "785: type=") };
                assert_eq!(play(&mut g, &[other], 1).0, 1, "{} {}", new.name, i);
            }
        }
        // silent commands change files, so many of them are fine
        let mut g = LoopGuard::default();
        let quiet: Vec<_> = (0..50).map(|i| (call("bash", &format!(r#"{{"command":"cp a b{}"}}"#, i)), "(no output)")).collect();
        assert_eq!(play(&mut g, &quiet, 1).0, 50);
        // so is a build that is waited for
        let waits: Vec<_> = (0..50).map(|i| (call("bash", &format!(r#"{{"command":"sleep {}; tail -1 log"}}"#, i)), "building")).collect();
        assert_eq!(play(&mut LoopGuard::default(), &waits, 1).0, 50);
        // off: as before, without an end
        let look = call("get_app_state", r#"{"window_id":7}"#);
        let mut g = LoopGuard::new(false);
        let (ran, no) = play(&mut g, &[(look, "button")], 30);
        assert!(ran == 3 && no.len() == 27 && no.iter().all(|r| r == REPEATED));
    }

    #[test]
    fn many_refusals_in_one_message_count_once() {
        let ls = call("bash", r#"{"command":"ls"}"#);
        let mut g = LoopGuard::new(true);
        (0..3).for_each(|_| g.note(&ls, "a"));
        (0..9).for_each(|_| assert_eq!(g.refuse(&ls), REPEATED));
        g.end_message();
        assert!(g.strikes == 1 && !g.ended());
        // something new takes one off, a change all of them
        g.strikes = 3;
        g.note(&call("read", r#"{"path":"b"}"#), "1 x");
        g.end_message();
        assert_eq!(g.strikes, 2);
        g.note(&call("edit", r#"{"path":"b"}"#), "Edited b");
        g.end_message();
        assert_eq!(g.strikes, 0);
    }

    #[test]
    fn calls_that_take_turns_are_noticed() {
        let edit = |old: &str, new: &str| call("edit", &format!(r#"{{"path":"a","old":"{}","new":"{}"}}"#, old, new));
        let test = call("bash", r#"{"command":"make test"}"#);
        // there and back: every edit "works", and the test says something else than before each time
        let mut g = LoopGuard::new(true);
        let turns = [(edit("x", "y"), "Edited a"), (test.clone(), "Error: 1\n[exit code 1]"), (edit("y", "x"), "Edited a"), (test.clone(), "Error: 2\n[exit code 1]")];
        let (ran, no) = play(&mut g, &turns, 20);
        assert!(ran == 12 && g.ended() && !no.is_empty(), "{} {:?}", ran, no);
        // other edits before the same test are work
        let mut g = LoopGuard::new(true);
        for i in 0..20 {
            let work = [(edit("x", &i.to_string()), "Edited a"), (test.clone(), "Error: 1\n[exit code 1]")];
            assert_eq!(play(&mut g, &work, 1), (2, vec![]), "round {}", i);
        }
        // two waits that take turns may go on longer
        let mut g = LoopGuard::new(true);
        let waits = [(call("bash", r#"{"command":"sleep 60"}"#), "(no output)"), (call("pty_read", r#"{"id":1,"wait":30}"#), "building")];
        let (ran, _) = play(&mut g, &waits, 9);
        assert_eq!(ran, 18);
    }

    #[test]
    fn waiting_for_a_build_is_no_loop() {
        let poll = call("bash", r#"{"command":"sleep 100; tail -1 build.log"}"#);
        let mut g = LoopGuard::new(true);
        // the log moves now and then
        for i in 0..40 {
            assert_eq!(play(&mut g, &[(poll.clone(), &format!("step {}", i / 8))], 1), (1, vec![]), "{}", i);
        }
        let mut g = LoopGuard::new(true);
        let (ran, no) = play(&mut g, &[(poll, "step 1")], 40);
        assert_eq!((ran, no.len()), (SAME_MAX_LOOSE as usize, END_AT as usize));
        let (_, no) = play(&mut LoopGuard::new(true), &[(call("pty_read", r#"{"id":1}"#), "")], 40);
        assert!(no[1].contains("wait inside one call"));
    }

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
