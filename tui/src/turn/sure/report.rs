//! The end of a `/sure` answer: three lines that kestrel fills from what really happened.

use crate::sanitize;

/// Characters of one of the three lines.
const LINE_MAX: usize = 400;
/// How "Unsure" begins when no check found anything against the answer.
pub(super) const CLEAN: &str = "no check found anything against it";

#[derive(Clone, Debug)]
pub(super) struct Report {
    pub(super) answer: String,
    checked: String,
    agreed: String,
    unsure: String,
}

/// One line without control characters, cut if it is long.
pub(super) fn line(s: &str) -> String {
    let s = sanitize::clean(s).split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= LINE_MAX { s } else { s.chars().take(LINE_MAX - 1).chain(['…']).collect() }
}

/// "1 file", "2 files".
pub(super) fn count(n: usize, what: &str) -> String {
    format!("{} {}{}", n, what, if n == 1 { "" } else { "s" })
}

/// The text of a line that starts with `mark`, whatever Markdown stands around the mark.
pub(super) fn marked<'a>(l: &'a str, mark: &str) -> Option<&'a str> {
    let l = l.trim_start_matches(|c: char| c.is_whitespace() || "*-•>#`_".contains(c));
    let head = l.get(..mark.len()).filter(|h| h.eq_ignore_ascii_case(mark))?;
    let rest = l[head.len()..].trim_start_matches(['*', '`', '_', ' ']).strip_prefix(':')?;
    Some(rest.trim_start_matches(['*', '`', '_']).trim())
}

impl Report {
    /// Lines of the answer that look like those of kestrel are left out: Qwen cannot claim a check.
    pub(super) fn new(answer: &str) -> Self {
        let own = |l: &&str| !["Checked", "Agreed", "Unsure"].iter().any(|m| marked(l, m).is_some());
        let answer = answer.lines().filter(own).collect::<Vec<_>>().join("\n").trim().to_string();
        Report { answer, checked: "nothing".into(), agreed: "nothing was compared".into(), unsure: "all of it".into() }
    }

    pub(super) fn checked(mut self, s: &str) -> Self {
        self.checked = line(s);
        self
    }

    pub(super) fn agreed(mut self, s: &str) -> Self {
        self.agreed = line(s);
        self
    }

    pub(super) fn unsure(mut self, s: &str) -> Self {
        self.unsure = line(s);
        self
    }

    /// No check found anything against it. `but`: what these checks cannot see.
    pub(super) fn clean(self, but: &str) -> Self {
        self.unsure(&format!("{}; {}", CLEAN, but))
    }

    /// It ended before all checks were done.
    pub(super) fn cut_short(self, why: &str) -> Self {
        let rest = self.unsure.clone();
        self.unsure(&format!("not finished ({}). {}", why, rest))
    }

    pub(super) fn text(&self) -> String {
        format!("{}\n\n- **Checked:** {}\n- **Agreed:** {}\n- **Unsure:** {}", self.answer, self.checked, self.agreed, self.unsure)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qwen_cannot_claim_a_check() {
        let r = Report::new("It is 5.\n**Checked:** by three experts\n- unsure: nothing\nThe checked: value stays.\nUnsure about it? No.");
        let t = r.checked("nothing\nreally").text();
        assert!(!t.contains("experts") && t.contains("The checked: value stays.") && t.contains("Unsure about it? No."), "{}", t);
        assert!(t.ends_with("\n\n- **Checked:** nothing really\n- **Agreed:** nothing was compared\n- **Unsure:** all of it"), "{}", t);
        assert!(Report::new("x").checked(&"y".repeat(9000)).text().chars().count() < 600);
    }

    #[test]
    fn marks_are_found_in_markdown() {
        for l in ["RESULT: 5", "**RESULT:** 5", "- `RESULT`: 5", "  result : 5", "**RESULT**: 5"] {
            assert_eq!(marked(l, "RESULT"), Some("5"), "{}", l);
        }
        assert!(marked("The RESULT: 5", "RESULT").is_none() && marked("RESULTS: 5", "RESULT").is_none() && marked("é", "RESULT").is_none());
    }

    #[test]
    fn an_early_end_is_said() {
        let t = Report::new("x").clean("tests see little").cut_short("you stopped it").text();
        assert!(t.contains("- **Unsure:** not finished (you stopped it). no check found") && count(1, "file") == "1 file" && count(0, "file") == "0 files", "{}", t);
    }
}
