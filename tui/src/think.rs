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

/// What auto did in a long chat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LongChat {
    /// The question asks for more thinking than it gets.
    Kept,
    /// The effort changed, so the engine reads the whole chat again.
    ReadAgain,
}

// Started from the words of the Pi effort router (pi-integration/src/effort.ts). A `*` at the end also takes longer words.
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
/// Pure formatting: off, unless `needs_thought`. Reading, extracting and summarising are not here: they get low.
const FORMAT: &[&str] = &[
    "format*", "reformat", "prett*", "lint", "capitaliz*", "capitalis*",
    "uppercas*", "lowercas*", "organiz*", "organis*", "recogniz*", "recognis*", "standardiz*", "standardis*",
    "tabular", "csv", "json to", "to json", "yaml", "xml", "boilerplate text", "list the functions", "count the lines",
];
/// Visual design: normal.
const VISUAL: &[&str] = &[
    "redesign", "re-design", "visual design", "visually", "ui design", "ux design", "design system",
    "landing page layout", "page layout", "dashboard layout", "settings modal", "colour token*", "color token*",
    "layout and colour", "layout and color", "color palette", "colour palette", "color scheme", "colour scheme",
    "typography", "spacing and hierarchy", "wireframe", "mockup", "mock-up", "figma", "style guide",
    "brand identity",
];
/// Proofs and hard maths: high, the only words that give it.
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

/// Large work on a program: high. Three of these words in a task that is longer than a few lines.
const BIG_WORK: &[&str] = &[
    "implement*", "build", "toolchain", "library", "project", "repository", "codebase", "test suite", "tests", "regression test*",
    "pipeline", "spec", "specification", "requirements", "issues", "bug reports", "performance", "public api*", "from scratch",
];
const BIG_WORK_CHARS: usize = 400;

/// Words that make a calculation of a prompt that also has a number in it.
const CALC: &[&str] = &[
    "sum", "sums", "average*", "mean of", "median", "total*", "add up", "multipl*", "divid*", "subtract*", "calculat*",
    "compute", "percent*", "square root", "sqrt", "squared", "cubed", "how many", "how much",
];
/// What can join two numbers.
const OPERATORS: &[&str] = &["+", "-", "*", "/", "^", "×", "÷", "−", "x", "plus", "minus", "times"];

/// Endings that make a word a file name.
const EXTENSIONS: &[&str] = &[
    "rs", "py", "js", "mjs", "ts", "tsx", "jsx", "c", "h", "cc", "cpp", "hpp", "go", "java", "kt", "rb", "php", "lua", "sh",
    "fish", "zsh", "sql", "html", "htm", "css", "scss", "json", "jsonl", "toml", "yaml", "yml", "xml", "csv", "tsv", "ini",
    "cfg", "conf", "env", "service", "desktop", "lock", "md", "txt", "rst", "tex", "log", "diff", "patch", "pdf", "doc",
    "docx", "xls", "xlsx", "ods", "odt", "ppt", "pptx", "epub", "ipynb", "png", "jpg", "jpeg", "gif", "svg", "webp", "mp3",
    "mp4", "mkv", "wav", "zip", "tar", "gz", "xz", "zst", "7z", "iso", "img", "qcow2", "db", "sqlite", "gguf", "bak",
];
/// First folders that make a path of `a/b` without a file ending.
const FOLDERS: &[&str] = &[
    "src", "lib", "bin", "test", "tests", "doc", "docs", "scripts", "etc", "usr", "var", "home", "tmp", "opt", "mnt", "target",
];
const DOTFILES: &[&str] = &[".env", ".bashrc", ".zshrc", ".profile", ".gitignore", ".config", ".ssh"];

/// A short prompt that starts like this goes on with the task before it.
const FOLLOW_UP: &[&str] = &["continue", "go", "yes", "yeah", "yep", "ok", "okay", "sure", "again", "retry", "proceed", "next", "do", "no"];

/// From this many characters of chat on, auto keeps the effort: it stands at the start of the prompt, so a change makes
/// the engine read the whole chat again.
const KEEP_CHARS: usize = 40_000;

pub(crate) fn has(text: &str, words: &[&str]) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    words.iter().any(|w| {
        let (w, stem) = w.strip_suffix('*').map_or((*w, false), |w| (w, true));
        text.match_indices(w).any(|(i, _)| {
            !text[..i].chars().next_back().is_some_and(word) && (stem || !text[i + w.len()..].chars().next().is_some_and(word))
        })
    })
}

/// End of the number that starts at `i` (digits with `.` and `,` inside), or `i` if there is none.
fn number_end(t: &str, i: usize) -> usize {
    let n = t[i..].bytes().take_while(|b| b.is_ascii_digit() || matches!(b, b'.' | b',')).count();
    if t[i..].starts_with(|c: char| c.is_ascii_digit()) { i + t[i..i + n].trim_end_matches(['.', ',']).len() } else { i }
}

/// End of the date (2026-12-22, 22/12/2026) that starts with the number `i..end`.
fn date_end(t: &str, i: usize, end: usize) -> Option<usize> {
    let sep = t[end..].chars().next().filter(|c| matches!(c, '-' | '/'))?;
    let b = number_end(t, end + 1);
    let c = t[b..].starts_with(sep).then(|| number_end(t, b + 1))?;
    matches!((end - i, b - end - 1, c - b - 1), (4, 1..=2, 1..=2) | (1..=2, 1..=2, 2 | 4)).then_some(c)
}

/// Does an operator and a second number come right after a number? `rest` starts behind the first one.
fn joined(rest: &str) -> bool {
    let after = rest.trim_start_matches(['%', ')', ' ', '\t']);
    if rest.starts_with('%') && after.starts_with("of ") {
        return true;
    }
    OPERATORS.iter().filter_map(|o| after.strip_prefix(o)).any(|r| {
        r.trim_start_matches([' ', '\t', '*', '(', '$', '€', '£', '₹', '-']).starts_with(|c: char| c.is_ascii_digit())
    })
}

/// Numbers joined by an operator, "15% of 80", or a word like "average" along with a number that is not just a year.
/// Dates and 24/7 do not count. `t` is in lower case.
fn has_calculation(t: &str) -> bool {
    let (mut i, mut numbers, mut only_year) = (0, 0, true);
    while let Some(n) = t[i..].find(|c: char| c.is_ascii_digit()) {
        let start = i + n;
        let mut end = number_end(t, start);
        // the digits of a name (usb4, x86) are not a number
        if !t[..start].chars().next_back().is_some_and(|c| c.is_alphabetic() || c == '_') {
            if let Some(e) = date_end(t, start, end) {
                end = e;
            } else if t[start..].starts_with("24/7") {
                end = start + 4;
            } else if joined(&t[end..]) {
                return true;
            } else {
                numbers += 1;
                let s = &t[start..end];
                only_year &= s.len() == 4 && (s.starts_with("19") || s.starts_with("20"));
            }
        }
        i = end;
    }
    (numbers > 1 || (numbers == 1 && !only_year)) && has(t, CALC)
}

/// /etc/x, ~/x, ./x, src/main.rs, src/, config.yaml, c:\x; not and/or, tcp/ip, </b>. `t` is in lower case.
pub(crate) fn has_path(t: &str) -> bool {
    let quote = |c: char| matches!(c, '"' | '\'' | '`' | '(' | ')' | '[' | ']' | '{' | '}');
    t.contains(":\\") || t.split(|c: char| c.is_whitespace() || quote(c) || matches!(c, ',' | ';' | ':' | '=' | '|')).any(|w| {
        let w = w.trim_end_matches(['.', '?', '!']);
        if !w.chars().all(|c| c.is_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | '~' | '+' | '@' | '*' | '#' | '%')) {
            return false;
        }
        if let Some(r) = w.strip_prefix('/') {
            return r.starts_with(|c: char| c.is_alphanumeric() || matches!(c, '.' | '_'));
        }
        if ["~/", "./", "../"].iter().any(|p| w.starts_with(p)) || DOTFILES.contains(&w) {
            return true;
        }
        let (first, name) = (w.split('/').next().unwrap_or(""), w.rsplit('/').next().unwrap_or(""));
        let folder = first.len() < w.len() && first.starts_with(char::is_alphanumeric);
        (folder && (name.is_empty() || FOLDERS.contains(&first)))
            || name.rsplit_once('.').is_some_and(|(stem, ext)| !stem.is_empty() && EXTENSIONS.contains(&ext))
    })
}

/// Words of questions about code that BUGFIX does not have. No "class" or "function" alone: people and maths have them too.
const CODING: &[&str] = &[
    "code", "refactor*", "compil*", "unit test*", "pytest", "cargo", "script*", "python", "rust", "javascript", "typescript",
    "java", "c++", "sql", "api", "stack trace", "segfault*", "regex*", "git",
];

/// Is this a question about code: its words, code in it, or the name of a source file?
pub(crate) fn about_code(prompt: &str) -> bool {
    let t = prompt.to_lowercase();
    let source = |w: &str| {
        let w = w.trim_matches(|c: char| !c.is_alphanumeric() && c != '.').trim_end_matches('.');
        w.rsplit_once('.').is_some_and(|(stem, end)| !stem.is_empty() && SOURCES.contains(&end))
    };
    t.contains("```") || has(&t, CODING) || has(&t, BUGFIX) || t.split_whitespace().any(source)
}

/// Endings of source files.
const SOURCES: &[&str] = &["rs", "py", "js", "mjs", "ts", "tsx", "jsx", "c", "h", "cc", "cpp", "hpp", "go", "java", "kt", "rb", "php", "lua", "sh", "sql"];

/// Auto never answers these without thinking: a web address, a calculation, a file path.
fn needs_thought(prompt: &str) -> bool {
    let t = prompt.to_lowercase();
    ["http://", "https://", "file://"].iter().any(|u| t.contains(u)) || has_path(&t) || has_calculation(&t)
}

/// Does this question ask for a number to be worked out?
/// Stricter than `needs_thought`: each yes costs the user a wait.
pub fn calculates(prompt: &str) -> bool {
    let t = prompt.to_lowercase();
    // the 1/ of 1/(2*pi) looks like a folder
    if has_path(&t.replace("/(", " (")) || has(&t, PROGRAMS) {
        return false;
    }
    if t.contains('=') || has(&t, CALC) || has(&t, &["what is", "what's"]) {
        return has_calculation(&t.split_whitespace().filter(|w| !is_code_number(w)).collect::<Vec<_>>().join(" "));
    }
    has_calculation(&t.split_whitespace().filter(|w| !is_code_number(w) && !is_range(w)).collect::<Vec<_>>().join(" "))
}

/// Questions about a program with numbers in it, not about the numbers.
const PROGRAMS: &[&str] = &["write a", "write me a", "implement", "script", "python", "changelog"];

/// 192.168.1.10/24, 7.3.8-1
fn is_code_number(w: &str) -> bool {
    w.starts_with(|c: char| c.is_ascii_digit()) && w.trim_end_matches(['.', '?', '!', ',']).split(['-', '/']).any(|p| p.matches('.').count() > 1 && p.chars().all(|c| c.is_ascii_digit() || c == '.'))
}

/// 3-5, 1920x1080, 1/2: a range, a size or a part as often as a calculation.
fn is_range(w: &str) -> bool {
    let w = w.trim_matches(|c: char| !c.is_ascii_digit());
    let mut parts = w.split(['-', '/', 'x']);
    let number = |p: Option<&str>| p.is_some_and(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit() || c == '.'));
    number(parts.next()) && number(parts.next()) && parts.next().is_none()
}

/// Do the words of this question alone ask for the most thinking (proofs, hard maths)?
pub fn is_hard(prompt: &str) -> bool {
    pick(prompt) == Think::High
}

/// The level from the words alone; `resolve` lifts off to low where it must think.
fn pick(prompt: &str) -> Think {
    let t = prompt.to_lowercase();
    let systems = has(&t, SYSTEMS);
    if has(&t, BUGFIX) && !has(&t, REDESIGN) {
        Think::Low
    } else if has(&t, FORMAT) && !systems {
        Think::Off
    } else if has(&t, DERIVATION) {
        Think::High
    } else if systems || has(&t, VISUAL) || (has(&t, &["design*"]) && has(&t, &["ui"])) {
        Think::Normal
    } else {
        Think::Low
    }
}

/// Is this a large task on a program, and not one fix or question?
fn is_big_work(prompt: &str) -> bool {
    let t = prompt.to_lowercase();
    t.chars().count() >= BIG_WORK_CHARS && BIG_WORK.iter().filter(|w| has(&t, &[w])).count() >= 3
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

    /// The level for this prompt, see `choose`.
    pub fn resolve(self, prompt: &str, history: &[Turn], deep: bool, never_off: bool) -> Think {
        self.choose(prompt, history, deep, never_off).0
    }

    /// The level for this prompt, and what the user should know about it. Goes through the chat from its start, so nothing has to be remembered between turns.
    /// Auto never gives off for a prompt that `needs_thought`, in `deep` research, or with `never_off`: the caller sets
    /// that for the abliterated model with laptop access, which without thinking is more open to prompt injection.
    /// A level the user has set, off too, always stays.
    ///
    /// In a long chat the effort stays, unless a proof or hard maths needs more. Normal and high have the same effort, so
    /// changing between them costs nothing.
    pub fn choose(self, prompt: &str, history: &[Turn], deep: bool, never_off: bool) -> (Think, Option<LongChat>) {
        if self != Think::Auto {
            return (self, None);
        }
        let lift = |l: Think| if (deep || never_off) && l == Think::Off { Think::Low } else { l };
        let (mut level, mut size, mut told) = (Think::Low, 0, None);
        for (user, answer) in history.iter().map(|h| (h.user.as_str(), h.assistant.len())).chain([(prompt, 0)]) {
            let (long, before, mut kept) = (size >= KEEP_CHARS, level, false);
            size += user.len() + answer;
            let user = crate::attach::typed(user); // the words in attached files say nothing about the question
            if user != compact::MARK {
                let new = if is_big_work(user) { Think::High } else { pick(user) };
                if new != Think::Low || !is_follow_up(user) {
                    level = match new {
                        Think::High => new,
                        _ if !long => new,
                        _ if level.effort() == Think::High.effort() => Think::Normal,
                        _ => {
                            kept = new == Think::Normal;
                            level
                        }
                    };
                }
            }
            // Also for a level from an earlier turn, and in a long chat. It then stays low, so that chat is read again only once.
            if level == Think::Off && user != compact::MARK && needs_thought(user) {
                level = Think::Low;
            }
            // the last one, the prompt itself, counts
            told = match long && lift(before).effort() != lift(level).effort() {
                true => Some(LongChat::ReadAgain),
                false => kept.then_some(LongChat::Kept),
            };
        }
        (lift(level), told)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(user: &str, assistant: &str) -> Turn {
        Turn { user: user.into(), assistant: assistant.into() }
    }

    #[test]
    fn questions_about_code() {
        for q in ["refactor the parser", "fix the login", "why does src/main.rs hang?", "what does `ring.c` do", "```\nx = 1\n```", "a Python state machine"] {
            assert!(about_code(q), "{}", q);
        }
        for q in ["review the architecture of the sync service", "compare the trade-offs of LoRa and Zigbee", "design a protocol for two sensors", "read notes.md", "e.g. a class of 30"] {
            assert!(!about_code(q), "{}", q);
        }
    }

    #[test]
    fn levels() {
        for (name, effort, budget) in [("off", "off", 0), ("low", "low", 6144), ("normal", "high", 6144), ("high", "high", 16_000)] {
            let t = Think::parse(name).unwrap();
            assert_eq!((t.name(), t.effort(), t.budget()), (name, effort, budget));
            assert_eq!(t.resolve("prove the theorem", &[], false, false), t, "a fixed level stays");
        }
        assert_eq!(Think::default(), Think::parse("auto").unwrap());
        assert!(Think::parse("max").is_none());
    }

    /// The prompts of the Pi router's own tests (pi-integration/test/effort.test.ts); some levels differ here on purpose.
    #[test]
    fn auto_picks_from_the_words() {
        let cases = [
            ("low", "extract all the TODO comments from src/"),
            ("off", "reformat this file with prettier"),
            ("low", "convert the config.yaml into json"),
            ("low", "list the functions in effort.ts"),
            ("off", "Extract the CSV"),
            ("off", "capitalise the headings"),
            ("low", "summarise this file"),
            ("low", "Extract the event names from the log"),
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
            ("normal", "REDESIGN the LANDING PAGE LAYOUT and COLOUR PALETTE"),
            ("normal", "improve the typography and spacing on the settings screen"),
            ("normal", "Design a visually polished dashboard UI with charts and spacing"),
            ("normal", "design the UI for the billing screen"),
            ("normal", "fix the click handler and redesign the whole landing page layout"),
            ("high", "prove that this reduction ordering terminates"),
            ("high", "solve the integral step by step"),
            ("high", "derive the grid formula for this page layout"),
        ];
        for (want, task) in cases {
            assert_eq!(Think::Auto.resolve(task, &[], false, false).name(), want, "{}", task);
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
            ("normal", "redesign the page layout and refactor the css"),
            ("low", "fix the race condition in the cache"),
            ("low", "debug the deadlock"),
            ("low", "write a unit test for the tokenizer"),
            ("off", "extract the csv"),
        ];
        for (want, task) in cases {
            assert_eq!(Think::Auto.resolve(task, &[], false, false).name(), want, "{}", task);
        }
        let long = [turn("fix the bug", &"x".repeat(KEEP_CHARS))];
        assert_eq!(Think::Auto.resolve("review the architecture", &long, false, false).name(), "low", "a long chat keeps its level");
        let h = [turn("review the architecture", "a")];
        assert_eq!(Think::Auto.resolve("continue", &h, false, false).name(), "normal");
    }

    #[test]
    fn large_work_on_a_program_thinks_most() {
        let level = |p: &str, h: &[Turn]| Think::Auto.resolve(p, h, false, false).name();
        let big = "Work in this checkout of the library. Users filed the three issues below. Fix all of them the way a maintainer would, add regression tests to the test suite, and keep the public API working. ".to_string() + &"The first one is about comments. ".repeat(10);
        assert_eq!(level(&big, &[]), "high");
        assert_eq!(level("go on", &[turn(&big, "half")]), "high", "it stays for what follows");
        // short, or long but about one thing
        assert_eq!(level("Fix the failing tests of this library project", &[]), "low");
        assert_eq!(level(&("Fix this error: ".to_string() + &"at line 7 in main ".repeat(60)), &[]), "low");
        assert!(!is_hard(&big), "only maths is calculated twice");
    }

    #[test]
    fn follow_ups_keep_the_level() {
        let h = [turn("prove the lemma", "a")];
        for p in ["continue", "Yes, do it", "ok go on", "again"] {
            assert_eq!(Think::Auto.resolve(p, &h, false, false).name(), "high", "{}", p);
        }
        assert_eq!(Think::Auto.resolve("yes and also fix the bug in the parser please", &h, false, false).name(), "low");
        assert_eq!(Think::Auto.resolve("extract the csv", &h, false, false).name(), "off", "a new question gets its own level");
        assert_eq!(Think::Auto.resolve("ok extract the csv", &h, false, false).name(), "off", "short, but a new task");
        assert_eq!(Think::Auto.resolve("continue", &[], false, false).name(), "low");
    }

    #[test]
    fn a_long_chat_keeps_its_level() {
        // The effort is at the very start of the prompt: a change makes the engine read the whole chat again.
        let long = |first: &str, more: &[&str]| -> Vec<Turn> {
            [turn(first, &"x".repeat(KEEP_CHARS))].into_iter().chain(more.iter().map(|u| turn(u, "a"))).collect()
        };
        let auto = |p: &str, h: &[Turn]| {
            let (level, told) = Think::Auto.choose(p, h, false, false);
            assert_eq!(Think::Auto.resolve(p, h, false, false), level);
            (level.name(), told)
        };
        let low = long("fix the bug", &[]);
        assert_eq!(auto("extract the csv", &low), ("low", None));
        assert_eq!(auto("now add a test", &low), ("low", None));
        // held back, and said each time it applies
        assert_eq!(auto("review the architecture", &low), ("low", Some(LongChat::Kept)));
        assert_eq!(auto("continue", &long("fix the bug", &["review the architecture"])), ("low", None));
        assert_eq!(auto("review the architecture", &long("reformat the table", &[])), ("off", Some(LongChat::Kept)));
        // a proof is worth reading the chat again, once
        assert_eq!(auto("prove the lemma", &low), ("high", Some(LongChat::ReadAgain)));
        let high = long("fix the bug", &["prove the lemma"]);
        assert_eq!(auto("continue", &high), ("high", None));
        for p in ["now add a test", "extract the csv", "review the architecture"] {
            assert_eq!(auto(p, &high), ("normal", None), "the same effort: {}", p);
        }
        let after = long("fix the bug", &["prove the lemma", "extract the csv"]);
        assert_eq!(auto("continue", &after), ("normal", None));
        assert_eq!(auto("prove the lemma", &after), ("high", None), "nothing is read again");
        // the budget of high is not kept either if the chat began with it
        assert_eq!(auto("now add a test", &long("prove the lemma", &[])), ("normal", None));
        // from off to low is a change, too
        assert_eq!(auto("read /etc/fstab", &long("reformat the table", &[])), ("low", Some(LongChat::ReadAgain)));
        // not for a level the user has set, nor in a short chat; off that is lifted anyway is no change
        assert_eq!(Think::Low.choose("prove the lemma", &low, false, false), (Think::Low, None));
        assert_eq!(auto("prove the lemma", &[turn("fix the bug", "a")]), ("high", None));
        assert_eq!(Think::Auto.choose("read /etc/fstab", &long("reformat the table", &[]), false, true), (Think::Low, None));
        assert_eq!(Think::Auto.choose("review the architecture", &long("reformat the table", &[]), true, false), (Think::Low, Some(LongChat::Kept)));
    }

    /// Only the effort is part of the prompt.
    #[test]
    fn normal_and_high_are_one_prompt_for_the_engine() {
        assert_eq!(Think::Normal.effort(), Think::High.effort());
    }

    #[test]
    fn deep_research_always_thinks() {
        assert_eq!(Think::Auto.resolve("reformat the news as csv", &[], true, false).name(), "low");
        assert_eq!(Think::Off.resolve("reformat the news as csv", &[], true, false).name(), "off", "a fixed level stays");
    }

    #[test]
    fn reading_and_summarising_think_a_little() {
        for p in ["extract the names", "scrape the page", "transcribe this", "summarize it", "summarising the talk", "summarise this file"] {
            assert_eq!(Think::Auto.resolve(p, &[], false, false).name(), "low", "{}", p);
        }
    }

    #[test]
    fn links_sums_and_paths_are_never_off() {
        // every prompt has "csv" in it, so the words alone say off
        let low = [
            "make a csv of https://example.org", "csv from HTTP://EXAMPLE.ORG",
            "12*3 as csv", "csv: 12 + 3", "1,200 / 4 in csv", "csv of 2 ** 8", "csv: $5 x $3", "csv: 7 times 6", "csv: (2.5) × (4)",
            "what is 15% of 80, as csv", "csv with the average of 3, 4 and 5", "csv: multiply 2024 by 3", "csv: square root of 16",
            "total for 12 rows, csv", "csv: 10-3",
            "csv of /etc/passwd", "csv from ~/x", "csv from ./x", "csv from ../x", "csv from src/main.rs", "csv of src/", "csv of src/ui",
            "is data.csv fine?", "tidy `config.yaml`", "csv from (notes.txt).", "csv from main.rs:12", "csv from C:\\Users\\a", "csv of .env",
            "csv from file:///home/a",
        ];
        for p in low {
            assert_eq!(pick(p).name(), "off", "{}", p);
            assert_eq!(Think::Auto.resolve(p, &[], false, false).name(), "low", "{}", p);
            assert_eq!(Think::Off.resolve(p, &[], true, true).name(), "off", "set by the user: {}", p);
        }
        let off = [
            "names and/or ages as csv", "csv for tcp/ip and he/she", "the 2026 list as csv", "the total for 2026 as csv",
            "csv dated 2026-12-22", "csv dated 22/12/2026", "open 24/7, as csv", "csv with 3 columns", "csv for usb4-2 and utf-8",
            "save it as .csv", "e.g. a csv, i.e. a table", "format this xml: <a><b>hi</b><br/></a>", "lowercase the headings", "version 1.2.3 as yaml",
        ];
        for p in off {
            assert_eq!(Think::Auto.resolve(p, &[], false, false).name(), "off", "{}", p);
        }
    }

    #[test]
    fn never_off_also_holds_for_a_carried_level() {
        let h = [turn("reformat the table", "a")];
        assert_eq!(Think::Auto.resolve("continue", &h, false, false).name(), "off");
        assert_eq!(Think::Auto.resolve("continue", &h, false, true).name(), "low");
        assert_eq!(Think::Auto.resolve("reformat the table", &[], false, true).name(), "low");
        assert_eq!(Think::Auto.resolve("prove the lemma", &[], false, true).name(), "high", "only off is lifted");
        for p in ["ok https://a.org", "yes, 3+4", "do ~/x"] {
            assert_eq!(Think::Auto.resolve(p, &h, false, false).name(), "low", "{}", p);
        }
        assert_eq!(Think::Auto.resolve("continue", &[turn("format a.csv", "a")], false, false).name(), "low");

        let long = |user: &str| vec![turn("reformat the table", &"x".repeat(KEEP_CHARS)), turn(user, "a")];
        assert_eq!(Think::Auto.resolve("and now", &long("thanks"), false, false).name(), "off", "a long chat keeps off");
        assert_eq!(Think::Auto.resolve("read /etc/fstab", &long("thanks"), false, false).name(), "low");
        assert_eq!(Think::Auto.resolve("and now", &long("read /etc/fstab"), false, false).name(), "low", "and stays low after that");
    }

    #[test]
    fn a_huge_paste_is_quick() {
        let t0 = std::time::Instant::now();
        assert_eq!(Think::Auto.resolve(&"design ".repeat(60_000), &[], false, false).name(), "low");
        assert!(t0.elapsed().as_millis() < 1000);
        // these go through every check
        for part in ["csv ", "csv 7 ", "csv 2026-12-22 ", "a/b ", "7", "1 ", "<b>csv</b>"] {
            let t0 = std::time::Instant::now();
            Think::Auto.resolve(&format!("csv {}", part.repeat(420_000 / part.len())), &[], false, false);
            assert!(t0.elapsed().as_millis() < 1000, "{:?}: {:?}", part, t0.elapsed());
        }
    }

    #[test]
    fn everyday_numbers_are_no_calculation() {
        for p in [
            "explain lines 3-5 of this file", "summarise pages 10-12", "set an alarm for 6-7 am", "timeout 10-15 seconds", "resize the window to 1920x1080",
            "ping 192.168.1.10/24", "what is 192.168.1.10/24", "call 555-1234", "kernel 7.3.8-1 changelog", "how many lines are in src/main.rs, top 10 only?",
            "write a python function that computes the average of 3 numbers", "thanks, that is it", "remind me on 2026-12-24",
        ] {
            assert!(!calculates(p), "{}", p);
        }
        for p in [
            "how much is 17*23 + 44?", "what is 345x678?", "17 * 23", "calculate 12/7", "15% of 80", "R = 10k and C = 10n, 1/(2*3.14*10000*0.00000001)",
            "calculate the voltage across 4.7k with 12 V",
            "a 12 V supply feeds R1 = 6.8k in series with R2 = 3.3k parallel 4.7k. Calculate the voltage across the parallel pair.", "how many seconds are in 17 days?",
        ] {
            assert!(calculates(p), "{}", p);
        }
    }
}
