//! Calculations: computed twice in different ways, each with Python, and kestrel compares the numbers. If they differ, one
//! more round looks only at the difference.

use super::numbers::{all_same, list, results, Value, MARK};
use super::report::{count, marked, Report};
use super::{Round, Sure};

const FIRST: &str = "Compute it with python3 in bash, with all the steps in one script. Change no files. Then give the answer with its main steps, short, and end \
    with one line for each number that was asked for, exactly in this form:\nRESULT: name = number unit\nWrite these numbers with 6 significant digits, and counts exactly.";
const LAST_WORDS: &str = "Change no files. Say in one or two sentences how you did it, and end with exactly these lines, with your own numbers in place of the question marks (6 significant digits, counts exactly):";
/// Characters of an earlier calculation that the round about the difference sees.
const SHOWN: usize = 1500;

/// Commands that computed something.
fn computed(r: &Round) -> usize {
    r.steps.iter().filter(|s| s.name == "bash" && s.worked() && ["python", "bc ", "awk", "octave", "node"].iter().any(|p| s.args.contains(p))).count()
}

/// For the user the mark is only a word in bold.
fn shown(text: &str) -> String {
    text.lines().map(|l| marked(l, MARK).map_or(l.to_string(), |r| format!("**Result:** {}  ", r))).collect::<Vec<_>>().join("\n")
}

/// The lines to fill in, without the numbers of the first way: it must not be led by them.
fn form(values: &[Value]) -> String {
    values.iter().map(|v| format!("{}: {} = ? {}", MARK, if v.name.is_empty() { "answer" } else { &v.name }, v.unit).trim_end().to_string()).collect::<Vec<_>>().join("\n")
}

fn by_python(n: usize) -> &'static str {
    if n > 0 { "with Python" } else { "without a program" }
}

impl Sure<'_, '_> {
    pub(super) fn maths(&mut self) -> Result<Report, String> {
        self.working("1 of 2, computing…");
        let first = self.round(FIRST)?;
        let a = results(&first.text);
        if a.is_empty() {
            return self.others(Some(first.text)); // no number to compare, so the answers are
        }
        let once = Report::new(&shown(&first.text)).checked(&format!("computed once, {}", by_python(computed(&first)))).unsure("the second way is missing");
        self.best = Some(once);

        self.working("2 of 2, computing in another way…");
        let remark = format!(
            "Compute it with python3 in bash in another way than the usual formula: put unknowns into the original equations and solve them, simulate it step by step, count all cases, or use another \
             theorem. First write down for each given value what it means and where it acts, from the question alone. At the end check a balance that must hold (energy or power in and out, currents at a node, probabilities that add up to 1). {}\n{}",
            LAST_WORDS, form(&a)
        );
        let second = self.round(&remark)?;
        let b = results(&second.text);
        let ways = format!("computed in 2 ways ({}, {})", by_python(computed(&first)), by_python(computed(&second)));
        if all_same(&a, &b) {
            let r = Report::new(&shown(&first.text)).checked(&format!("{}; kestrel compared the numbers", ways)).agreed(&format!("both ways give {}", list(&a)));
            return Ok(if computed(&first) + computed(&second) == 0 {
                r.unsure("no program computed it, both ways were done in the head")
            } else {
                r.clean("both ways rest on the same reading of the question")
            });
        }
        let differ = format!("way 1 gives {}; way 2 gives {}", list(&a), if b.is_empty() { "no number".into() } else { list(&b) });
        self.best = Some(Report::new(&shown(&first.text)).checked(&ways).agreed("no").unsure(&format!("the two ways differ: {}", differ)));

        self.working("the two ways differ, looking at the difference…");
        let cut = |s: &str| s.chars().take(SHOWN).collect::<String>();
        let remark = format!(
            "Two calculations of this gave different numbers.\nWay 1:\n<<<\n{}\n>>>\nWay 2:\n<<<\n{}\n>>>\nEither can be wrong. Look only at what makes them differ: another reading of the question, a unit, a \
             formula, a rounding, a mistake in the program. Settle it with python3 in bash. {}\n{}",
            cut(&first.text), cut(&second.text), LAST_WORDS, form(&a)
        );
        let third = self.round(&remark)?;
        let c = results(&third.text);
        let checked = format!("computed in 2 ways that differed, then {} about the difference", count(computed(&third), "more calculation"));
        let (text, agreed, other) = if all_same(&a, &c) {
            (&first.text, format!("2 of 3: {}", list(&c)), format!("one way gave something else: {}", if b.is_empty() { "no number".into() } else { list(&b) }))
        } else if all_same(&b, &c) {
            (&third.text, format!("2 of 3: {}", list(&c)), format!("one way gave something else: {}", list(&a)))
        } else {
            (&third.text, "no".into(), format!("three ways gave different numbers: {}; way 3 gives {}", differ, if c.is_empty() { "no number".into() } else { list(&c) }))
        };
        Ok(Report::new(&shown(text)).checked(&checked).agreed(&agreed).unsure(&other))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_second_way_does_not_see_the_first_numbers() {
        let v = results("RESULT: I_total = 21.8 mA\nRESULT: 7");
        assert_eq!(form(&v), "RESULT: I_total = ? mA\nRESULT: answer = ?");
        assert_eq!(shown("So:\n**RESULT:** I = 2 A"), "So:\n**Result:** I = 2 A  ");
    }
}
