//! Texts and plans: a list of what the user asked for, a draft, a reading by a fresh call that knows only the list and the
//! draft, and one correction, which is kept only if it leaves fewer points open. kestrel itself can count words, no more.

use super::report::{count, marked, Report};
use super::Sure;

const LIST: &str = "List what the user's request asks of the text or plan, as short points that somebody can check by reading it: length, form, language, tone, what must be in it, what must not. Only \
    what the request says or clearly means, at most 10 points. One point per line, each starting with \"- \", nothing else.";
const CRITIC: &str = "You check a text against a numbered list of points. For each point reply with one line: its number and OK, or its number and OPEN: and what is missing, in at most 15 words. Quote the \
    words that break a point. A point is open only if a reader would agree that it is not met. Add nothing else.";
const DRAFT: &str = "Write what the user asks for, complete and ready to use, without remarks about it. Where a fact is missing, put a placeholder in [brackets] and invent nothing.";

/// A number of words that the request sets.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Words {
    least: usize,
    most: usize,
}

/// "under 100 words", "at least 50 words", "150-200 words", "about 80 words"
fn words_wanted(q: &str) -> Option<Words> {
    let q = q.to_lowercase().replace(['–', '—'], "-").replace("-word ", " words ");
    let all: Vec<&str> = q.split_whitespace().collect();
    let at = all.iter().position(|w| w.trim_matches(|c: char| !c.is_alphanumeric()) == "words").filter(|i| *i > 0)?;
    let number = |w: &str| w.trim_matches(|c: char| !c.is_ascii_digit()).parse::<usize>().ok().filter(|n| *n > 4);
    let before = all[at.saturating_sub(5)..at - 1].join(" ");
    if let Some((a, b)) = all[at - 1].split_once('-') {
        return Some(Words { least: number(a)?, most: number(b)? });
    }
    let n = number(all[at - 1])?;
    let says = |list: &[&str]| list.iter().any(|w| before.contains(w));
    if let Some(a) = all[..at - 1].iter().rev().take(2).find_map(|w| number(w)).filter(|_| says(&["between", " to", " and"])) {
        return Some(Words { least: a, most: n });
    }
    Some(if says(&["least", "minimum", "more than", "over"]) && !says(&["no more", "not more"]) {
        Words { least: n, most: usize::MAX }
    } else if says(&["under", "most", "max", "more than", "fewer", "less than", "up to", "within", "below"]) {
        Words { least: 0, most: n }
    } else {
        Words { least: n - n / 6, most: n + n / 6 } // "about", or only the number
    })
}

fn words_in(text: &str) -> usize {
    text.split_whitespace().filter(|w| w.contains(char::is_alphanumeric)).count()
}

/// What is wrong with the number of words.
fn length_fault(text: &str, w: Option<Words>) -> Option<String> {
    let (n, w) = (words_in(text), w?);
    if n > w.most {
        Some(format!("it has {} words, at most {} were asked for", n, w.most))
    } else if n < w.least {
        Some(format!("it has {} words, at least {} were asked for", n, w.least))
    } else {
        None
    }
}

/// The points that the critic calls open. None: it did not go through the list.
fn open_points(reply: &str, points: &[String]) -> Option<Vec<String>> {
    let mut open = Vec::new();
    let mut seen = 0;
    for l in reply.lines() {
        let l = l.trim_start_matches(|c: char| !c.is_ascii_digit());
        let end = l.find(|c: char| !c.is_ascii_digit()).unwrap_or(l.len());
        let Some(point) = l[..end].parse::<usize>().ok().and_then(|n| points.get(n.checked_sub(1)?)) else { continue };
        let rest = l[end..].trim_start_matches(['.', ')', ':', ' ', '-']);
        seen += 1;
        if let Some(why) = marked(rest, "OPEN") {
            open.push(format!("{} ({})", point, why));
        }
    }
    (seen >= points.len()).then_some(open)
}

impl Sure<'_, '_> {
    /// What is open in `text`: from the list by the critic, and the number of words by kestrel.
    fn open(&self, text: &str, points: &[String], words: Option<Words>) -> Result<Option<Vec<String>>, String> {
        let list: String = points.iter().enumerate().map(|(i, p)| format!("{}. {}\n", i + 1, p)).collect();
        let reply = self.ask(CRITIC, &format!("The request:\n{}\n\nThe points:\n{}\nThe text:\n<<<\n{}\n>>>", self.question, list, text), 1200, Some(600))?;
        Ok(open_points(&reply, points).map(|open| length_fault(text, words).into_iter().chain(open).collect()))
    }

    pub(super) fn writing(&mut self) -> Result<Report, String> {
        self.working("listing what is asked for…");
        let words = words_wanted(&self.question);
        // kestrel counts the words itself
        let points: Vec<String> = self.ask(LIST, &self.question, 1200, Some(500)).or_else(|e| if self.stopped() { Err(e) } else { Ok(String::new()) })?.lines().filter_map(|l| l.trim().strip_prefix("- ")).filter(|p| words.is_none() || !p.to_lowercase().contains("words")).map(|p| p.trim().to_string()).take(10).collect();
        self.working("writing…");
        let draft = self.round(DRAFT)?.text;
        let counted = |t: &str| words.map_or(String::new(), |_| format!("kestrel counted {} words; ", words_in(t)));
        self.best = Some(Report::new(&draft).checked(&format!("{}nothing else", counted(&draft))));
        if points.is_empty() {
            return Ok(Report::new(&draft).checked(&format!("{}nothing else, no list of points could be made", counted(&draft))));
        }

        self.working("reading it against the list…");
        let Some(open) = self.open(&draft, &points, words)? else {
            return Ok(Report::new(&draft).checked(&format!("{}the reading against the list did not work", counted(&draft))));
        };
        let (mut text, mut left, mut corrected) = (draft, open, false);
        if !left.is_empty() {
            self.best = Some(Report::new(&text).checked(&format!("{}{} read by a fresh call", counted(&text), count(points.len(), "point"))).unsure(&format!("open: {}", left.join("; "))));
            self.working("correcting what is open…");
            let new = self.round(&format!("You wrote this draft:\n<<<\n{}\n>>>\nA reader found these points open:\n- {}\nWrite the complete text again with these points met, keep the rest as it is, and add no remarks. {}", text, left.join("\n- "), DRAFT))?.text;
            if let Some(now) = self.open(&new, &points, words)?.filter(|now| now.len() < left.len()) {
                (text, left, corrected) = (new, now, true);
            }
        }
        let all = points.len() + usize::from(words.is_some()); // the length is a point as well
        let read = format!("{}a fresh call read it against {}, which is an opinion and no test{}", counted(&text), count(points.len(), "point"), if corrected { "; corrected once" } else { "" });
        let met = all.saturating_sub(left.len());
        let r = Report::new(&text).checked(&read).agreed(&format!("{} of {}", met, count(all, "point")));
        Ok(if left.is_empty() { r.unsure("facts in the text, and whether it reads well: that is for you to judge") } else { r.unsure(&format!("still open: {}", left.join("; "))) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_number_of_words_that_is_asked_for() {
        let w = |least, most| Some(Words { least, most });
        for (q, want) in [
            ("an email, under 100 words", w(0, 100)), ("at most 80 words please", w(0, 80)), ("no more than 60 words", w(0, 60)), ("at least 200 words", w(200, usize::MAX)), ("more than 50 words", w(50, usize::MAX)),
            ("150-200 words", w(150, 200)), ("between 50 and 70 words", w(50, 70)), ("about 120 words.", w(100, 140)), ("in other words", None), ("write a letter", None), ("three words", None),
        ] {
            assert_eq!(words_wanted(q), want, "{}", q);
        }
        assert!(length_fault("a b c d e f", w(0, 5)).unwrap().contains("6 words") && length_fault("a - b", w(2, 2)).is_none() && length_fault("a", None).is_none());
    }

    #[test]
    fn open_points_need_the_whole_list() {
        let points = ["polite".to_string(), "names the date".into()];
        assert_eq!(open_points("1. OK\n2. OPEN: no date", &points), Some(vec!["names the date (no date)".into()]));
        assert_eq!(open_points("1 OK\n2 OK", &points), Some(vec![]));
        assert_eq!(open_points("All fine", &points), None);
        assert_eq!(open_points("1 OK", &points), None);
    }
}
