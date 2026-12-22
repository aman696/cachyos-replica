//! How much Qwen thinks before it answers in laptop mode: a fixed level, or picked from the words of each question.

use crate::compact;
use crate::harness::Turn;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Think {
    #[default]
    Auto,
    Off,
    Low,
    Normal,
    High,
}

// The words of the Pi effort router (pi-integration/src/effort.ts). A `*` at the end also takes longer words.
/// Fixing something: low, also when it is about a page or layout, unless a redesign is asked for.
const BUGFIX: &[&str] = &[
    "fix", "fixed", "fixes", "fixing", "bug", "bugs", "bugfix", "debug", "handler", "handlers", "listener",
    "listeners", "onclick", "onchange", "onsubmit", "onkeyup", "onkeydown", "broken", "breaks", "breaking",
    "regression",
];
/// Outranks BUGFIX.
const REDESIGN: &[&str] = &[
    "redesign", "re-design", "restyling",
];
/// Extracting and formatting: off.
const FORMAT: &[&str] = &[
    "extract", "scrape", "transcribe", "format*", "reformat", "prett*", "lint", "capitaliz*", "capitalis*",
    "uppercas*", "lowercas*", "organiz*", "organis*", "recogniz*", "recognis*", "standardiz*", "standardis*",
    "summariz*", "summaris*", "tabular", "csv", "json to", "to json", "yaml", "xml", "boilerplate text",
    "summarize this file", "summarise this file", "list the functions", "count the lines",
];
/// Visual design: high.
const VISUAL: &[&str] = &[
    "redesign", "re-design", "visual design", "visually", "ui design", "ux design", "design system",
    "landing page layout", "page layout", "dashboard layout", "settings modal", "colour token*", "color token*",
    "layout and colour", "layout and color", "color palette", "colour palette", "color scheme", "colour scheme",
    "typography", "spacing and hierarchy", "wireframe", "mockup", "mock-up", "figma", "style guide",
    "brand identity",
];
/// Proofs and hard maths: high.
const DERIVATION: &[&str] = &[
    "proof", "prove", "theorem", "lemma", "corollary", "derivation", "derive", "mathematical", "calculus",
    "integral", "differentiation", "differential equation", "linear algebra", "combinatorics", "number theory",
    "topology", "graph theory", "tricky", "nontrivial", "non-trivial", "hard math",
];

/// Hard engineering questions: normal. Not from Pi. They outrank FORMAT ("refactor the xml parser").
const SYSTEMS: &[&str] = &[
    "architect*", "concurren*", "deadlock*", "race condition*", "threat model*", "security audit*", "security review*",
    "refactor*", "state machine*", "protocol*", "memory safety", "thread safety", "tradeoff*", "trade-off*",
];

/// A short prompt that starts like this goes on with the task before it.
const FOLLOW_UP: &[&str] = &["continue", "go", "yes", "yeah", "yep", "ok", "okay", "sure", "again", "retry", "proceed", "next", "do", "no"];

/// From this many characters of chat on, auto keeps the level: it stands at the start of the prompt, so a change makes
/// the engine read the whole chat again.
const KEEP_CHARS: usize = 40_000;

fn has(text: &str, words: &[&str]) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    words.iter().any(|w| {
        let (w, stem) = w.strip_suffix('*').map_or((*w, false), |w| (w, true));
        text.match_indices(w).any(|(i, _)| {
            !text[..i].chars().next_back().is_some_and(word) && (stem || !text[i + w.len()..].chars().next().is_some_and(word))
        })
    })
}

fn pick(prompt: &str) -> Think {
    let t = prompt.to_lowercase();
    let systems = has(&t, SYSTEMS);
    if has(&t, BUGFIX) && !has(&t, REDESIGN) {
        Think::Low
    } else if has(&t, FORMAT) && !systems {
        Think::Off
    } else if has(&t, VISUAL) || (has(&t, &["design*"]) && has(&t, &["ui"])) || has(&t, DERIVATION) {
        Think::High
    } else if systems {
        Think::Normal
    } else {
        Think::Low
    }
}

fn is_follow_up(prompt: &str) -> bool {
    let low = prompt.to_lowercase();
    let mut words = low.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty());
    words.next().is_some_and(|w| FOLLOW_UP.contains(&w)) && words.count() < 4
}

impl Think {
    /// Name, the engine's own effort word (part of the prompt), most thinking tokens per reply.
    fn row(self) -> (&'static str, &'static str, u64) {
        match self {
            Think::Auto => ("auto", "low", 6144),
            Think::Off => ("off", "off", 0),
            Think::Low => ("low", "low", 6144),
            Think::Normal => ("normal", "high", 6144),
            Think::High => ("high", "high", 16_000),
        }
    }
    pub fn parse(s: &str) -> Option<Think> {
        [Think::Auto, Think::Off, Think::Low, Think::Normal, Think::High].into_iter().find(|t| t.name() == s)
    }
    pub fn name(self) -> &'static str {
        self.row().0
    }
    pub fn effort(self) -> &'static str {
        self.row().1
    }
    pub fn budget(self) -> u64 {
        self.row().2
    }

    /// The level for this prompt. Goes through the chat from its start, so nothing has to be remembered between turns.
    pub fn resolve(self, prompt: &str, history: &[Turn], deep: bool) -> Think {
        if self != Think::Auto {
            return self;
        }
        let (mut level, mut size) = (Think::Low, 0);
        for (user, answer) in history.iter().map(|h| (h.user.as_str(), h.assistant.len())).chain([(prompt, 0)]) {
            if size < KEEP_CHARS && user != compact::MARK {
                let new = pick(user);
                if new != Think::Low || !is_follow_up(user) {
                    level = new;
                }
            }
            size += user.len() + answer;
        }
        if deep && level == Think::Off { Think::Low } else { level }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(user: &str, assistant: &str) -> Turn {
        Turn { user: user.into(), assistant: assistant.into() }
    }

    #[test]
    fn levels() {
        for (name, effort, budget) in [("off", "off", 0), ("low", "low", 6144), ("normal", "high", 6144), ("high", "high", 16_000)] {
            let t = Think::parse(name).unwrap();
            assert_eq!((t.name(), t.effort(), t.budget()), (name, effort, budget));
            assert_eq!(t.resolve("prove the theorem", &[], false), t, "a fixed level stays");
        }
        assert_eq!(Think::default(), Think::parse("auto").unwrap());
        assert!(Think::parse("max").is_none());
    }

    /// The cases of the Pi router's own tests (pi-integration/test/effort.test.ts).
    #[test]
    fn auto_picks_like_the_pi_router() {
        let cases = [
            ("off", "extract all the TODO comments from src/"),
            ("off", "reformat this file with prettier"),
            ("off", "convert the config.yaml into json"),
            ("off", "list the functions in effort.ts"),
            ("off", "Extract the CSV"),
            ("off", "capitalise the headings"),
            ("off", "summarise this file"),
            ("off", "Extract the event names from the log"),
            ("low", "fix a button click handler bug"),
            ("low", "add pagination to the orders endpoint"),
            ("low", "write unit tests for the tokenizer"),
            ("low", "hmm"),
            ("low", ""),
            ("low", "Improve error handling in the login API"),
            ("low", "Fix the information panel click handler"),
            ("low", "Fix the onClick handler that breaks the page layout"),
            ("low", "Fix the broken submit handler on the settings modal"),
            ("low", "Close the modal when Escape is pressed"),
            ("low", "fix the prefix parser"),
            ("high", "REDESIGN the LANDING PAGE LAYOUT and COLOUR PALETTE"),
            ("high", "improve the typography and spacing on the settings screen"),
            ("high", "Design a visually polished dashboard UI with charts and spacing"),
            ("high", "design the UI for the billing screen"),
            ("high", "fix the click handler and redesign the whole landing page layout"),
            ("high", "prove that this reduction ordering terminates"),
            ("high", "solve the integral step by step"),
        ];
        for (want, task) in cases {
            assert_eq!(Think::Auto.resolve(task, &[], false).name(), want, "{}", task);
        }
    }

    #[test]
    fn engineering_questions_think_more() {
        let cases = [
            ("normal", "Propose an architecture for the sync service"),
            ("normal", "Review the CONCURRENCY model of the job queue"),
            ("normal", "can these two locks deadlock?"),
            ("normal", "is there a race condition in this cache"),
            ("normal", "write a threat model for the relay"),
            ("normal", "do a security audit of gate.py"),
            ("normal", "refactoring the xml parser into modules"),
            ("normal", "turn the login flow into a state machine"),
            ("normal", "design a wire protocol for the scouts"),
            ("normal", "explain memory safety in this unsafe block"),
            ("normal", "what are the trade-offs of sqlite here"),
            ("normal", "tradeoffs between polling and epoll"),
            ("high", "prove that the protocol cannot deadlock"),
            ("high", "redesign the page layout and refactor the css"),
            ("low", "fix the race condition in the cache"),
            ("low", "debug the deadlock"),
            ("low", "write a unit test for the tokenizer"),
            ("off", "extract the csv"),
        ];
        for (want, task) in cases {
            assert_eq!(Think::Auto.resolve(task, &[], false).name(), want, "{}", task);
        }
        let long = [turn("fix the bug", &"x".repeat(KEEP_CHARS))];
        assert_eq!(Think::Auto.resolve("review the architecture", &long, false).name(), "low", "a long chat keeps its level");
        let h = [turn("review the architecture", "a")];
        assert_eq!(Think::Auto.resolve("continue", &h, false).name(), "normal");
    }

    #[test]
    fn follow_ups_keep_the_level() {
        let h = [turn("prove the lemma", "a")];
        for p in ["continue", "Yes, do it", "ok go on", "again"] {
            assert_eq!(Think::Auto.resolve(p, &h, false).name(), "high", "{}", p);
        }
        assert_eq!(Think::Auto.resolve("yes and also fix the bug in the parser please", &h, false).name(), "low");
        assert_eq!(Think::Auto.resolve("extract the csv", &h, false).name(), "off", "a new question gets its own level");
        assert_eq!(Think::Auto.resolve("ok extract the csv", &h, false).name(), "off", "short, but a new task");
        assert_eq!(Think::Auto.resolve("continue", &[], false).name(), "low");
    }

    #[test]
    fn a_long_chat_keeps_its_level() {
        // The level is at the very start of the prompt: a change makes the engine read the whole chat again.
        let h = [turn("fix the bug", &"x".repeat(100_000)), turn("prove the lemma", "a")];
        assert_eq!(Think::Auto.resolve("extract the csv", &h, false).name(), "low");
    }

    #[test]
    fn deep_research_always_thinks() {
        assert_eq!(Think::Auto.resolve("summarise the news on USB4", &[], true).name(), "low");
        assert_eq!(Think::Off.resolve("summarise the news on USB4", &[], true).name(), "off", "a fixed level stays");
    }

    #[test]
    fn a_huge_paste_is_quick() {
        let t0 = std::time::Instant::now();
        assert_eq!(Think::Auto.resolve(&"design ".repeat(60_000), &[], false).name(), "low");
        assert!(t0.elapsed().as_millis() < 1000);
    }
}
