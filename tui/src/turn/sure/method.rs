//! Which method checks the answer: rules on the words of the question first, and one small question to Qwen only where
//! they cannot tell.

use crate::think::{calculates, has, has_path};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Method {
    /// A change of files, and the user's tests decide.
    Code,
    /// A change of files without a known test command.
    Change,
    /// Numbers, computed in two ways.
    Maths,
    /// An answer from documents or the web that rests on quotes.
    Documents,
    /// A text or a plan, against a list of requirements.
    Writing,
    /// Independent answers that are compared.
    Others,
}

pub(super) const ASK: &str = "Say which kind of request this is. Reply with one word only:\n\
    maths - its answer is one or more numbers that have to be worked out\n\
    facts - it needs facts from a file, a document or the web\n\
    writing - it asks for a text, a letter or a plan\n\
    change - it asks to create or change files, code or settings on the laptop\n\
    other - everything else, such as an explanation, a choice or a yes-or-no question";

const CHANGE: &[&str] = &[
    "fix", "implement", "add", "repair", "refactor*", "rename", "change", "make", "update", "remove", "correct", "debug", "extend", "solve", "create", "replace", "port", "optimise", "optimize",
];
/// What makes a change one of code. "Fix the grammar of this sentence" is none.
const CODE: &[&str] = &[
    "test", "tests", "bug", "bugs", "function", "functions", "method", "code", "class", "module", "project", "program", "script", "compile*", "build", "crate", "parser", "failing", "pytest", "cargo", "api",
    "repo", "app", "library",
];
/// A question about something is no order to change it.
const QUESTIONS: &[&str] = &["how", "why", "what", "which", "who", "when", "where", "is", "are", "does", "do", "did", "explain", "should"];

const WRITE: &[&str] = &["write", "draft", "compose", "rewrite", "rephrase", "plan", "prepare", "formulate"];
const TEXTS: &[&str] = &[
    "letter", "email", "e-mail", "mail", "essay", "plan", "report", "paragraph", "text", "speech", "post", "proposal", "story", "poem", "abstract", "message", "application", "schedule", "itinerary", "agenda",
    "checklist", "article", "summary", "introduction", "review", "description", "statement", "timetable", "outline", "words",
];

const DOCUMENTS: &[&str] = &[
    "according to", "search the web", "search online", "look up", "look it up", "on the web", "online", "latest", "newest", "news", "in the document", "in this document", "the pdf", "datasheet", "data sheet",
    "the manual", "the readme", "the article", "the paper", "the report say*", "wikipedia", "with sources", "cite", "release date",
];
const DOCUMENT_ENDS: &[&str] = &[".md", ".txt", ".pdf", ".rst", ".tex", ".csv", ".log", ".html", ".docx"];

/// Words that ask for a number together with numbers in the question.
const FIND: &[&str] = &["what", "find", "how", "calculate", "determine", "compute", "convert", "solve", "evaluate", "needed", "required"];
const MATHS: &[&str] = &[
    "probability", "chance", "odds", "expected value", "how many ways", "permutation*", "combination*", "integral", "integrate", "derivative", "determinant", "eigenvalue*", "standard deviation", "variance",
    "solve for", "convert",
];
const UNITS: &[&str] = &[
    "v", "mv", "kv", "volt", "volts", "a", "ma", "µa", "ua", "amp", "amps", "ampere", "w", "mw", "kw", "watt", "watts", "ω", "kω", "mω", "ohm", "ohms", "kohm", "hz", "khz", "mhz", "ghz", "f", "pf", "nf", "µf", "uf",
    "mf", "mh", "µh", "uh", "h", "s", "ms", "µs", "us", "ns", "min", "minutes", "seconds", "hours", "days", "m", "mm", "cm", "km", "kg", "g", "mg", "n", "j", "kj", "kwh", "wh", "mah", "ah", "pa", "kpa", "bar", "l",
    "ml", "°c", "c", "k", "db", "rpm", "rad", "%", "percent", "km/h", "m/s", "miles", "bits", "bytes", "kb", "mb", "gb",
];

/// The numbers of the question, and how many of them have a unit.
fn numbers(t: &str) -> (usize, usize) {
    let words: Vec<&str> = t.split(|c: char| c.is_whitespace() || "()[],;?!:=".contains(c)).map(|w| w.trim_end_matches('.')).filter(|w| !w.is_empty()).collect();
    let (mut all, mut with_unit) = (0, 0);
    for (i, w) in words.iter().enumerate() {
        if !w.starts_with(|c: char| c.is_ascii_digit()) {
            continue;
        }
        all += 1;
        let unit = w.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.' || c == ',').trim_start_matches('-');
        let next = words.get(i + 1).copied().unwrap_or("");
        with_unit += usize::from(UNITS.contains(&unit) || (unit.is_empty() && UNITS.contains(&next)));
    }
    (all, with_unit)
}

fn wants_a_number(q: &str, t: &str) -> bool {
    let (all, with_unit) = numbers(t);
    calculates(q) || (with_unit > 0 && all > 1 && has(t, FIND)) || ((all > 0 || t.contains('=')) && has(t, MATHS))
}

/// The question without a polite start.
fn first_word(t: &str) -> &str {
    let polite = ["please", "can", "could", "you", "would", "hey", "hi", "kestrel", "now", "then"];
    t.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).find(|w| !polite.contains(w)).unwrap_or("")
}

/// None: the words do not tell. `attached`: files came with the question. `tests`: a test command is known.
pub(super) fn by_rules(q: &str, attached: bool, tests: bool) -> Option<Method> {
    let t = q.to_lowercase();
    let order = !QUESTIONS.contains(&first_word(&t));
    let document = DOCUMENT_ENDS.iter().any(|e| t.split(|c: char| c.is_whitespace() || "\"'`(),;:?!".contains(c)).any(|w| w.trim_end_matches('.').ends_with(e)));
    let source = has_path(&t) && !document;
    if order && has(&t, CHANGE) && (has(&t, CODE) || source) {
        return Some(if tests { Method::Code } else { Method::Change });
    }
    let texts = order && has(&t, WRITE) && has(&t, TEXTS);
    if (attached || document || t.contains("http://") || t.contains("https://") || has(&t, DOCUMENTS)) && !texts {
        return Some(Method::Documents);
    }
    if texts {
        return Some(Method::Writing);
    }
    wants_a_number(q, &t).then_some(Method::Maths)
}

/// The word that Qwen chose.
pub(super) fn from_reply(reply: &str) -> Method {
    let low = reply.to_lowercase();
    let word = low.split(|c: char| !c.is_alphabetic()).find(|w| !w.is_empty()).unwrap_or("");
    match word {
        "maths" | "math" => Method::Maths,
        "facts" | "fact" => Method::Documents,
        "writing" => Method::Writing,
        "change" => Method::Change,
        _ => Method::Others,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_words_choose_the_method() {
        use Method::*;
        for (q, want) in [
            ("fix the failing tests", Some(Code)),
            ("Please implement median() in stats.py", Some(Code)),
            ("can you add a function that parses dates to utils.py? tests: pytest -q", Some(Code)),
            ("A 12 V battery drives 220 ohm and 330 ohm in series. What is the current?", Some(Maths)),
            ("what is the cutoff of an RC filter with R=1.6k and C=100nF, in hz? f = 1/(2*pi*R*C)", Some(Maths)),
            ("What is the probability of at least one six in 4 rolls?", Some(Maths)),
            ("how much is 17*23 + 44?", Some(Maths)),
            ("convert 5 miles to km", Some(Maths)),
            ("How long does a 2000 mAh battery last at 35 mA?", Some(Maths)),
            ("what does datasheet.pdf say about the maximum voltage?", Some(Documents)),
            ("What is the latest stable Rust version?", Some(Documents)),
            ("what does https://a.org/x say?", Some(Documents)),
            ("write an email to my professor, under 100 words", Some(Writing)),
            ("Plan a text for the poster", Some(Writing)),
            ("Is a mutex needed here?", None),
            ("Which is heavier, a neutron or a proton?", None),
            ("Fix the grammar: he go home", None),
            ("why does this function fail?", None),
        ] {
            assert_eq!(by_rules(q, false, true), want, "{}", q);
        }
        assert_eq!(by_rules("fix the failing tests", false, false), Some(Change));
        assert_eq!(by_rules("which revision needs 3.3 V?", true, true), Some(Documents));
        assert_eq!(by_rules("fix the bug @a.py", true, true), Some(Code));
    }

    #[test]
    fn the_word_of_qwen_or_else_others() {
        for (r, want) in [("maths", Method::Maths), ("**Facts**\n", Method::Documents), ("Writing.", Method::Writing), ("change - it", Method::Change), ("other", Method::Others), ("", Method::Others), ("I think", Method::Others)] {
            assert_eq!(from_reply(r), want, "{}", r);
        }
    }
}
