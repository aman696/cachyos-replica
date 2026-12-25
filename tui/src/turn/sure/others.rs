//! Questions that neither a test, a calculation nor a quote can check: three independent answers are compared, and only if
//! they differ one more round looks at the difference. That finds chance errors, not those that the model always makes.

use super::numbers::{only_number, Value};
use super::report::{count, line, marked, Report};
use super::Sure;

const ANSWERS: usize = 3;
const MARK: &str = "SHORT";
const REMARK: &str = "Answer only what is asked, in a few sentences. What a program can settle (a number, a comparison, a date, what code does), settle with bash and not from memory; look up what you do not know for certain. \
    Change nothing on the laptop. End with one line, \
    exactly in this form:\nSHORT: the answer in at most 12 words";
const JUDGE: &str = "You get a question and numbered answers to it. Which of them say the same? Wording and extra details do not matter; another choice, number, name, date or yes instead of no does. \
    Reply with the groups of numbers only, separated by |, such as: 1 3 | 2";
/// Characters of an answer without the line that was asked for.
const SHOWN: usize = 500;

/// The answer in a few words, or else its start.
pub(super) fn short(text: &str) -> String {
    // a calculation without a number to compare ends with a RESULT line instead
    let last = |mark: &str| text.lines().rev().find_map(|l| marked(l, mark)).filter(|s| !s.is_empty());
    let marked = last(MARK).or_else(|| last(super::numbers::MARK));
    line(&marked.map_or_else(|| text.chars().take(SHOWN).collect(), str::to_string))
}

/// Without that line.
pub(super) fn long(text: &str) -> String {
    let rest = text.lines().filter(|l| marked(l, MARK).is_none()).collect::<Vec<_>>().join("\n").trim().to_string();
    if rest.is_empty() { short(text) } else { rest }
}

fn plain(s: &str) -> Vec<String> {
    const SMALL: [&str; 8] = ["the", "a", "an", "it", "is", "its", "about", "approximately"];
    s.to_lowercase().split(|c: char| !c.is_alphanumeric() && !matches!(c, '.' | '%' | '-')).map(|w| w.trim_matches(['.', '-'])).filter(|w| !w.is_empty() && !SMALL.contains(w)).map(str::to_string).collect()
}

/// The group of each answer, from the judge's reply. None: it named not each answer once.
fn groups(reply: &str, n: usize) -> Option<Vec<usize>> {
    let mut of = vec![None; n];
    let l = reply.lines().rev().find(|l| l.contains(|c: char| c.is_ascii_digit()))?;
    for (g, part) in l.split('|').enumerate() {
        for i in part.split(|c: char| !c.is_ascii_digit()).filter(|w| !w.is_empty()) {
            let i = i.parse::<usize>().ok().filter(|i| (1..=n).contains(i))?;
            if of[i - 1].replace(g).is_some() {
                return None;
            }
        }
    }
    of.into_iter().collect()
}

impl Sure<'_, '_> {
    /// Which of these short answers say the same: a group number for each. The same words are the same, one number each is
    /// compared by kestrel, and only for the rest Qwen is asked. An answer that it does not place stands alone.
    pub(super) fn same_answers(&self, shorts: &[String]) -> Result<Vec<usize>, String> {
        let words: Vec<Vec<String>> = shorts.iter().map(|s| plain(s)).collect();
        if words.iter().all(|w| *w == words[0]) {
            return Ok(vec![0; shorts.len()]);
        }
        let list: String = shorts.iter().enumerate().map(|(i, s)| format!("{}. {}\n", i + 1, s)).collect();
        let reply = self.ask(JUDGE, &format!("Question:\n{}\n\nAnswers:\n{}", self.question.chars().take(4000).collect::<String>(), list), 700, Some(500))?;
        let mut of = groups(&reply, shorts.len()).unwrap_or_else(|| (0..shorts.len()).collect());
        let numbers: Vec<Option<Value>> = shorts.iter().map(|s| only_number(s)).collect();
        for i in 1..of.len() {
            // the judge can overlook a number
            let differs = (0..i).any(|j| of[j] == of[i] && matches!((&numbers[i], &numbers[j]), (Some(a), Some(b)) if !a.same(b)));
            if differs {
                of[i] = shorts.len() + i;
            }
        }
        Ok(of)
    }

    /// `first`: an answer that is there already.
    pub(super) fn others(&mut self, first: Option<String>) -> Result<Report, String> {
        let (mut texts, mut looked) = (Vec::from_iter(first), 0);
        while texts.len() < ANSWERS {
            self.working(&format!("answer {} of {}…", texts.len() + 1, ANSWERS));
            let r = self.round(REMARK)?;
            looked += r.steps.iter().filter(|s| s.worked()).count();
            texts.push(r.text);
            if texts.len() == 1 {
                self.best = Some(Report::new(&long(&texts[0])).unsure("it is a single answer that nothing was compared with"));
            }
        }
        self.working("comparing the answers…");
        let mut shorts: Vec<String> = texts.iter().map(|t| short(t)).collect();
        let of = self.same_answers(&shorts)?;
        let by_look = if looked > 0 { format!(", with {}", count(looked, "look-up")) } else { ", from its memory only".into() };
        let checked = format!("no test is possible here; Qwen answered {} times independently{}", ANSWERS, by_look);
        if of.iter().all(|g| *g == of[0]) {
            return Ok(Report::new(&long(&texts[0])).checked(&checked).agreed(&format!("{} of {} answers: {}", ANSWERS, ANSWERS, shorts[0])).clean("the same model can make the same mistake each time"));
        }
        // the largest group, the earlier one if there are two
        let size = |of: &[usize], g: usize| of.iter().filter(|x| **x == g).count();
        let most = (0..ANSWERS).rev().max_by_key(|i| size(&of, of[*i])).unwrap_or(0);
        let differ = |shorts: &[String], of: &[usize], g: usize| {
            let rest: Vec<&str> = shorts.iter().zip(of).filter(|(_, x)| **x != g).map(|(s, _)| s.as_str()).collect();
            rest.join(" / ")
        };
        self.best = Some(Report::new(&long(&texts[most])).checked(&checked).agreed(&format!("{} of {} answers", size(&of, of[most]), ANSWERS)).unsure(&format!("other answers were: {}", differ(&shorts, &of, of[most]))));

        self.working("the answers differ, looking at the difference…");
        let list: String = shorts.iter().map(|s| format!("- {}\n", s)).collect();
        let last = self.round(&format!("Independent answers to this did not agree:\n{}Any of them can be wrong, also one that came twice. Look only at the point where they differ, and settle it with a tool where one can. {}", list, REMARK))?;
        texts.push(last.text);
        shorts.push(short(&texts[ANSWERS]));
        let of = self.same_answers(&shorts)?;
        let (g, n) = (of[ANSWERS], size(&of, of[ANSWERS]));
        let agreed = if n > 1 { format!("{} of {} answers: {}", n, ANSWERS + 1, shorts[ANSWERS]) } else { "no".into() };
        let others = differ(&shorts, &of, g);
        Ok(Report::new(&long(&texts[ANSWERS])).checked(&format!("{}, and once more where they differ", checked)).agreed(&agreed).unsure(&if others.is_empty() { "the first comparison saw a difference in the wording only".into() } else { format!("other answers were: {}", others) }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_short_line_is_read_and_not_shown() {
        let t = "A proton is lighter.\n**SHORT:** the neutron";
        assert_eq!((short(t), long(t)), ("the neutron".into(), "A proton is lighter.".into()));
        assert_eq!(short("So.\nRESULT: r = [1, 3]"), "r = [1, 3]");
        assert_eq!((short("No mark."), long("No mark."), long("SHORT: yes")), ("No mark.".into(), "No mark.".into(), "yes".into()));
    }

    #[test]
    fn groups_need_each_answer_once() {
        assert_eq!(groups("1 3 | 2", 3), Some(vec![0, 1, 0]));
        assert_eq!(groups("They say:\n1, 2, 3\n", 3), Some(vec![0, 0, 0]));
        for bad in ["1 | 2", "1 2 | 2 3", "1 2 4", "", "same"] {
            assert_eq!(groups(bad, 3), None, "{}", bad);
        }
    }

    #[test]
    fn small_words_and_capitals_do_not_count() {
        assert_eq!(plain("It is the Neutron."), plain("neutron"));
        assert_ne!(plain("a neutron"), plain("a proton"));
    }
}
