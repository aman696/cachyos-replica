//! Is this page about the person? Rules, not the model: only what stands in the text counts, and the reason is said.

use super::query::Query;
use super::sensitive::{self, same_phone, Span};
use std::ops::Range;

/// Characters between the name and a word about the person: on a long list both can stand far apart, for two people.
const NEAR: usize = 1500;
/// Characters of a quote, if nothing that is masked makes it longer.
const QUOTE: usize = 320;

#[derive(Clone, Debug, PartialEq)]
pub struct Rated {
    /// false: maybe somebody of the same name.
    pub likely: bool,
    pub reason: String,
    /// What the quote shows.
    pub at: Range<usize>,
}

struct Word {
    at: Range<usize>,
    low: String,
}

fn words(text: &str) -> Vec<Word> {
    let part = |c: char| c.is_alphanumeric() || (!c.is_ascii() && !c.is_whitespace() && !c.is_control() && !"–—“”„‘’«»…·•‹›、。，（）".contains(c));
    let (mut out, mut start) = (Vec::new(), None);
    for (i, c) in text.char_indices().chain([(text.len(), ' ')]) {
        match (part(c), start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                out.push(Word { at: s..i, low: text[s..i].to_lowercase() });
                start = None;
            }
            _ => {}
        }
    }
    out
}

/// Where these words stand one after the other, in one line. `initials`: a single letter may stand between them.
fn phrase(text: &str, ws: &[Word], want: &[Word], initials: bool) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let Some(first) = want.first() else { return out };
    'next: for i in (0..ws.len()).filter(|i| ws[*i].low == first.low) {
        let mut j = i;
        for w in &want[1..] {
            j += 1;
            if initials && ws.get(j).is_some_and(|x| x.low.chars().count() == 1 && w.low.chars().count() > 1) {
                j += 1;
            }
            let near = ws.get(j).is_some_and(|x| x.low == w.low && x.at.start - ws[j - 1].at.end <= 4 && !text[ws[j - 1].at.end..x.at.start].contains(['\n', ';', '|']));
            if !near {
                continue 'next;
            }
        }
        out.push(ws[i].at.start..ws[j].at.end);
    }
    out
}

/// The full name, also as "Example, Jane" and with or without an initial.
fn names(text: &str, ws: &[Word], name: &str) -> Vec<Range<usize>> {
    let mut parts = words(name);
    if parts.iter().filter(|p| p.low.chars().count() > 1).count() >= 2 {
        parts.retain(|p| p.low.chars().count() > 1);
    }
    let comma = |r: &Range<usize>| text[r.clone()].contains(',');
    let mut out: Vec<_> = phrase(text, ws, &parts, true).into_iter().filter(|r| !comma(r)).collect();
    if parts.len() >= 2 {
        parts.rotate_right(1);
        out.extend(phrase(text, ws, &parts, true).into_iter().filter(comma));
    }
    out.sort_by_key(|r| r.start);
    out
}

/// The username as a whole word, not as a part of an email.
pub fn handle_at(text: &str, handle: &str) -> Vec<Range<usize>> {
    let (low, h) = (text.to_ascii_lowercase(), handle.to_ascii_lowercase());
    let part = |c: char| c.is_alphanumeric() || "_-".contains(c);
    let free = |i: usize| {
        let (before, after) = (&text[..i], &text[i + h.len()..]);
        let mut next = after.chars();
        let n = next.next();
        let joined = |c: Option<char>, d: Option<char>| c.is_some_and(part) || (c == Some('.') && d.is_some_and(char::is_alphanumeric));
        let mut back = before.chars().rev();
        let b = back.next();
        !joined(b, back.next()) && !joined(n, next.next()) && n != Some('@')
    };
    low.match_indices(&h).map(|x| x.0).filter(|i| free(*i)).map(|i| i..i + h.len()).collect()
}

/// Is it a part of the path, as in the address of a profile?
pub fn in_path(url: &str, handle: &str) -> bool {
    let path = url.split("://").nth(1).and_then(|r| r.split_once('/')).map_or("", |x| x.1);
    path.split(['/', '?', '#', '=', '&']).any(|p| p.trim_start_matches(['@', '~']).eq_ignore_ascii_case(handle))
}

/// All places where the person stands in a text: what the user gave, and the name.
pub fn mentions(text: &str, spans: &[Span], q: &Query) -> Vec<Range<usize>> {
    let ws = words(text);
    let mut out: Vec<Range<usize>> = spans.iter().filter(|s| s.typed).map(|s| s.at.clone()).collect();
    out.extend(q.handles.iter().flat_map(|h| handle_at(text, h)));
    out.extend(q.name.iter().flat_map(|n| names(text, &ws, n)));
    out.sort_by_key(|r| r.start);
    out
}

/// None: the person does not stand there at all.
pub fn rate(text: &str, title: &str, url: &str, q: &Query) -> Option<Rated> {
    let top = {
        let start = text.len() - text.trim_start().len();
        start..start + text[start..].find('\n').unwrap_or(text.len() - start)
    };
    let mut why: Vec<String> = Vec::new();
    let mut at = None;
    if let Some((r, _)) = sensitive::emails(text).into_iter().find(|(_, m)| q.emails.iter().any(|e| e.eq_ignore_ascii_case(m))) {
        why.push("the exact email".into());
        at = at.or(Some(r));
    }
    if let Some(r) = q.phone.as_deref().and_then(|p| sensitive::phones(text).into_iter().find(|r| same_phone(p, &text[r.clone()]))) {
        why.push("the exact phone number".into());
        at = at.or(Some(r));
    }
    for h in &q.handles {
        if let Some(r) = handle_at(text, h).into_iter().next() {
            why.push(format!("the username {}", h));
            at = at.or(Some(r));
        } else if in_path(url, h) {
            why.push(format!("the username {} (in the address)", h));
            at = at.or(Some(top.clone()));
        }
    }
    let ws = words(text);
    let found = q.name.as_deref().map(|n| (names(text, &ws, n), !names(title, &words(title), n).is_empty())).unwrap_or_default();
    let name = found.0.first().cloned().or(found.1.then(|| top.clone()));
    if !why.is_empty() {
        if name.is_some() {
            why.push("the full name".into());
        }
        let (last, rest) = why.split_last()?;
        let list = if rest.is_empty() { last.clone() } else { format!("{} and {}", rest.join(", "), last) };
        return Some(Rated { likely: true, reason: format!("{} on the page", list), at: at? });
    }
    let name = name?;
    for a in &q.about {
        let places = phrase(text, &ws, &words(a), false);
        let near = |n: &Range<usize>| places.iter().any(|p| p.start.abs_diff(n.start) <= NEAR);
        if let Some(n) = found.0.iter().find(|n| near(n)).cloned().or((found.1 && !places.is_empty()).then(|| top.clone())) {
            return Some(Rated { likely: true, reason: format!("the full name together with \"{}\"", a), at: n });
        }
    }
    Some(Rated { likely: false, reason: "only the name: this can be somebody else".into(), at: name })
}

/// The lines around `at`, as a part of the text that cuts nothing that has to be masked.
pub fn quote(text: &str, spans: &[Span], at: Range<usize>) -> Range<usize> {
    let mut start = text[..at.start].rfind('\n').map_or(0, |i| i + 1);
    let mut end = text[at.end..].find('\n').map_or(text.len(), |i| at.end + i);
    if end - start > QUOTE {
        let space = |i: usize| text[..i].char_indices().rev().take(QUOTE / 3).find(|(_, c)| c.is_whitespace()).map(|(j, c)| j + c.len_utf8());
        let back = text[..at.start].char_indices().rev().take(QUOTE / 3).last().map_or(at.start, |x| x.0);
        start = start.max(if back > start { text[back..at.start].find(char::is_whitespace).map_or(back, |i| back + i) } else { start });
        let on = text[at.end..].char_indices().take(QUOTE / 2).last().map_or(at.end, |(i, c)| at.end + i + c.len_utf8());
        if on < end {
            end = space(on).filter(|i| *i > at.end).unwrap_or(on);
        }
    } else {
        while end - start < QUOTE / 3 && end < text.len() {
            let next = text[end + 1..].find('\n').map_or(text.len(), |i| end + 1 + i);
            if next - start > QUOTE {
                break;
            }
            end = next;
        }
    }
    let r = sensitive::whole(spans, start..end);
    let t = &text[r.clone()];
    let from = r.start + t.len() - t.trim_start().len();
    from..from.max(r.start + t.trim_end().len())
}

/// Do these words stand in the text? Only spaces, upper case and the shape of quotes and dashes may differ, as at the gate.
pub fn grounded(quote: &str, text: &str) -> bool {
    let norm = |s: &str| {
        let s: String = s.chars().map(|c| match c {
            '‘' | '’' | '‛' | '′' => '\'',
            '“' | '”' | '„' | '″' => '"',
            '‐' | '‑' | '‒' | '–' | '—' | '−' => '-',
            c => c,
        }).collect();
        s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
    };
    let q = norm(quote);
    !q.is_empty() && norm(text).contains(&q)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(text: &str, q: &str) -> Option<(bool, String)> {
        rate(text, "", "https://a.org/", &Query::parse(q).unwrap()).map(|r| (r.likely, r.reason))
    }

    #[test]
    fn likely_needs_more_than_the_name() {
        const Q: &str = "\"Jane Example\" janex jane@example.com +919876543210 about: Pune, Example School";
        for likely in [
            "By janex.", "write to JANE@example.com", "call 098765 43210", "Jane Example lives in Pune", "Example, Jane\nExample School", "Jane Q. Example of pune",
        ] {
            assert!(r(likely, Q).is_some_and(|x| x.0), "{}: {:?}", likely, r(likely, Q));
        }
        for possible in ["Jane Example won", "EXAMPLE, JANE", "Jane Example of Punette", "Jane Example; not-janex, janex2, janex@example.org, janex.example.org"] {
            assert_eq!(r(possible, Q), Some((false, "only the name: this can be somebody else".into())), "{}", possible);
        }
        for none in ["Jane went to Example School", "Jane\nExample", "Janet Example", "jane2@example.com", "Pune", "Jane, Example", "98765 43211"] {
            assert_eq!(r(none, Q), None, "{}", none);
        }
        let far = format!("Jane Example\n{}\nPune", "word ".repeat(400));
        assert!(r(&far, Q).is_some_and(|x| !x.0), "a list of many people");
        assert!(r("Jane Example lives in Pune", "\"Jane Example\"").is_some_and(|x| !x.0));
        let u = |url: &str| rate("Hello there", "", url, &Query::parse("janex").unwrap());
        assert!(u("https://a.org/users/@JaneX").is_some_and(|r| r.likely) && u("https://a.org/janex2").is_none());
        assert!(r("no such words", "\"ज्योति देवी\"").is_none() && r("यह ज्योति देवी है", "\"ज्योति देवी\"").is_some());
    }

    #[test]
    fn a_quote_is_a_part_of_the_text() {
        let q = Query::parse("janex").unwrap();
        let text = format!("first\n{}janex and doe.jane@example.com {}\nlast é", "wörd ".repeat(100), "tail ".repeat(100));
        let spans = sensitive::find(&text, &q);
        let at = rate(&text, "", "https://a.org", &q).unwrap().at;
        let part = quote(&text, &spans, at);
        let t = &text[part.clone()];
        assert!(t.contains("janex") && t.len() < 500 && grounded(t, &text) && !t.contains("first"), "{}", t);
        assert!(!sensitive::mask_part(&text, &spans, part).contains("doe"));
        assert_eq!(&"a janex\nnext line\n\n"[quote("a janex\nnext line\n\n", &[], 2..7)], "a janex\nnext line");
        assert!(grounded("It’s  A", "so it's a\nday") && !grounded("it is a", "it's a") && !grounded(" ", "a"));
    }
}
