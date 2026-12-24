//! Postal addresses and birth dates in a text, by the words that stand around them. The town stays readable: it helps to
//! see which person is meant.

use super::sensitive::{Kind, Span};
use std::ops::Range;

const ADDRESS: &str = "[address: street and number hidden]";
const POSTCODE: &str = "[postal code hidden]";
const BIRTH: &str = "[birth date hidden]";

/// A street with one of these is one also in small letters.
const STREETS: [&str; 22] = [
    "street", "road", "avenue", "lane", "boulevard", "marg", "nagar", "colony", "society", "strasse", "straße", "chowk", "gali", "highway", "terrace", "crescent",
    "apartments", "residency", "enclave", "vihar", "bagh", "peth",
];
const SHORT_STREETS: [&str; 24] = [
    "st", "rd", "ave", "ln", "dr", "blvd", "ct", "court", "drive", "way", "place", "pl", "close", "square", "sq", "layout", "cross", "main", "rue", "via", "calle", "weg", "platz", "allee",
];
const UNITS: [&str; 19] = [
    "flat", "plot", "apartment", "apt", "house", "door", "sector", "block", "floor", "wing", "room", "villa", "unit", "suite", "bungalow", "building", "phase", "h.no", "postfach",
];
const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];

struct Word<'a> {
    at: Range<usize>,
    text: &'a str,
    low: String,
}

/// The words of a line without the signs around them; `at` counts in the whole text.
fn words(line: &str, base: usize) -> Vec<Word<'_>> {
    let mut out = Vec::new();
    for w in line.split(|c: char| c.is_whitespace() || ",;|()[]:\"“”".contains(c)) {
        let t = w.trim_matches(|c: char| !c.is_alphanumeric());
        if !t.is_empty() {
            let from = base + (t.as_ptr() as usize - line.as_ptr() as usize);
            out.push(Word { at: from..from + t.len(), text: t, low: t.to_lowercase() });
        }
    }
    out
}

/// "12", "12-B", "4/7", "B-12"
fn is_number(w: &Word) -> bool {
    w.text.len() <= 8 && w.text.contains(|c: char| c.is_ascii_digit()) && w.text.chars().all(|c| c.is_ascii_alphanumeric() || "-/".contains(c)) && w.text.chars().filter(|c| c.is_ascii_alphabetic()).count() <= 2
}

fn is_year(w: &Word) -> bool {
    w.text.len() == 4 && matches!(w.text.parse::<u32>(), Ok(1900..=2099))
}

fn has_capital(w: &Word) -> bool {
    w.text.starts_with(|c: char| c.is_uppercase() || c.is_ascii_digit())
}

fn is_street(w: &Word) -> bool {
    STREETS.contains(&w.low.as_str()) || (w.text.starts_with(char::is_uppercase) && SHORT_STREETS.contains(&w.low.as_str())) || w.low.len() > 7 && (w.low.ends_with("straße") || w.low.ends_with("strasse"))
}

/// The street parts of one line.
fn streets(line: &str, base: usize) -> Vec<Range<usize>> {
    let ws = words(line, base);
    let mut out: Vec<Range<usize>> = Vec::new();
    for i in 0..ws.len() {
        let w = &ws[i];
        if is_street(w) {
            // the number before it, as in "12 Rose Street"
            let strong = STREETS.contains(&w.low.as_str());
            let before = (i.saturating_sub(5)..i).rev().find(|j| is_number(&ws[*j])).filter(|j| {
                let between = &ws[j + 1..i];
                let named = !between.is_empty() && between.iter().all(has_capital);
                named || (strong && (1..=2).contains(&between.len()) && !is_year(&ws[*j]))
            });
            if let Some(j) = before {
                out.push(ws[j].at.start..w.at.end);
            }
            // or after it, as in "Hauptstraße 12"
            if let Some(n) = ws[i + 1..].iter().take(2).find(|n| is_number(n) && !is_year(n)) {
                let first = (i.saturating_sub(4)..i).rev().take_while(|j| has_capital(&ws[*j])).last().unwrap_or(i);
                out.push(ws[first].at.start..n.at.end);
            }
        }
        let after = &ws[i + 1..];
        let po = w.low == "box" && i > 0 && ["po", "p.o"].contains(&ws[i - 1].low.as_str());
        if po || UNITS.contains(&w.low.as_str()) {
            let gap = if after.first().is_some_and(|n| ["no", "number", "nr"].contains(&n.low.as_str())) { 1 } else { 0 };
            if let Some(n) = after.get(gap).filter(|n| is_number(n) && (po || !is_year(n))) {
                out.push(if po { ws[i - 1].at.start } else { w.at.start }..n.at.end);
            }
        }
    }
    out
}

/// The rest of the line, at most 300 bytes of it.
fn line_from(text: &str, from: usize) -> &str {
    let mut to = text.len().min(from + 300);
    while !text.is_char_boundary(to) {
        to -= 1;
    }
    text[from..to].split('\n').next().unwrap_or("")
}

/// From here to the end of the line, up to the last part between commas that is still a street or a house.
fn more(text: &str, mut end: usize) -> usize {
    let mut at = end;
    let stop = postcodes(text, end).first().map_or(text.len(), |r| r.start);
    for part in line_from(text, end).split_inclusive(',').take(8) {
        let ws = words(part, at);
        at += part.len();
        let house = |w: &Word| w.at.start < stop && (is_street(w) || UNITS.contains(&w.low.as_str()) || (is_number(w) && !is_postcode(w.text)));
        if let Some(last) = ws.iter().rposition(house) {
            end = ws[last].at.end;
        }
    }
    end
}

fn is_postcode(w: &str) -> bool {
    (5..=6).contains(&w.len()) && w.bytes().all(|b| b.is_ascii_digit())
}

/// Postal codes that follow an address.
fn postcodes(text: &str, from: usize) -> Vec<Range<usize>> {
    let to = text[from..].char_indices().take(70).last().map_or(from, |(i, c)| from + i + c.len_utf8());
    let ws = words(&text[from..to], from);
    let mut out = Vec::new();
    for (i, w) in ws.iter().enumerate() {
        let next = ws.get(i + 1);
        let digits = |t: &str, n: usize| t.len() == n && t.bytes().all(|b| b.is_ascii_digit());
        let outward = w.text.len() <= 4 && w.text.len() >= 2 && w.text.starts_with(|c: char| c.is_ascii_uppercase()) && w.text.contains(|c: char| c.is_ascii_digit());
        // the end of the part that was looked at can cut a word
        let whole = |r: Range<usize>| r.start..r.end + text[r.end..].bytes().take_while(u8::is_ascii_alphanumeric).count();
        if is_postcode(w.text) {
            out.push(whole(w.at.clone()));
        } else if let Some(n) = next.filter(|n| (digits(w.text, 3) && digits(n.text, 3)) || (outward && n.text.len() == 3 && n.text.starts_with(|c: char| c.is_ascii_digit()))) {
            out.push(whole(w.at.start..n.at.end));
        }
    }
    out
}

/// "Address: …" and the like: the start of what follows.
fn labelled(low: &str) -> Vec<usize> {
    let mut out = Vec::new();
    for label in ["address:", "address -", "adresse:", "anschrift:", "residence:", "lives at ", "living at ", "residing at ", "resident of ", "resides at ", "r/o "] {
        for (i, _) in low.match_indices(label) {
            let before = low[..i].trim_end();
            let other = ["email", "e-mail", "mail", "ip", "mac", "web", "url", "http"].iter().any(|w| before.ends_with(w));
            if !other && !low[..i].ends_with(|c: char| c.is_alphanumeric()) {
                out.push(i + label.len());
            }
        }
    }
    out
}

pub fn addresses(text: &str) -> Vec<Span> {
    let mut parts: Vec<Range<usize>> = Vec::new();
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        parts.extend(streets(line, at).into_iter().map(|r| r.start..more(text, r.end).max(r.end)));
        at += line.len();
    }
    for from in labelled(&text.to_ascii_lowercase()) {
        let start = from + text[from..].len() - text[from..].trim_start().len();
        let line = line_from(text, start);
        let first = line.split(',').next().unwrap_or("");
        if first.contains('@') || line.starts_with("http") || line.starts_with('[') || first.trim().is_empty() {
            continue;
        }
        let end = more(text, start);
        if end > start {
            parts.push(start..end);
        } else if line.contains(',') {
            parts.push(start..start + first.trim_end().len()); // the name of a house
        }
    }
    parts.sort_by_key(|r| (r.start, r.end));
    parts.dedup();
    let mut out: Vec<Span> = Vec::new();
    for r in parts {
        // what lies in the one before adds nothing
        if out.last().is_some_and(|l| r.end <= l.at.end) {
            continue;
        }
        let codes = postcodes(text, r.end);
        out.push(Span { at: r, kind: Kind::Address, shown: ADDRESS.into(), typed: false });
        out.extend(codes.into_iter().map(|at| Span { at, kind: Kind::Address, shown: POSTCODE.into(), typed: false }));
    }
    out
}

/// A date among these words: "12.05.1990", "12 May 1990", "May 12th, 1990", "1990".
fn date(ws: &[Word]) -> Option<Range<usize>> {
    let digit = |w: &Word| w.text.starts_with(|c: char| c.is_ascii_digit());
    let month = |w: &Word| MONTHS.iter().any(|m| w.low.starts_with(m)) && w.low.len() <= 9;
    let first = ws.iter().position(|w| digit(w) || (month(w) && w.text.starts_with(char::is_uppercase)))?;
    let len = ws[first..].iter().take(3).take_while(|w| digit(w) || month(w) || w.low == "of").count();
    Some(ws[first].at.start..ws[first + len - 1].at.end)
}

pub fn births(text: &str) -> Vec<Span> {
    let low = text.to_ascii_lowercase();
    let mut out = Vec::new();
    for label in ["born", "birth", "dob", "d.o.b", "b. ", "geboren", "bday", "b-day"] {
        for (i, _) in low.match_indices(label) {
            if low[..i].ends_with(|c: char| c.is_alphanumeric()) {
                continue;
            }
            let from = i + label.len();
            let to = text[from..].char_indices().take(50).last().map_or(from, |(j, c)| from + j + c.len_utf8());
            let after = words(&text[from..to], from);
            let near = &after[..after.len().min(if label == "b. " { 1 } else { 6 })];
            // not cut at the end of that part
            let whole = |r: Range<usize>| r.start..r.end + text[r.end..].bytes().take_while(u8::is_ascii_alphanumeric).count();
            let found = date(near).map(|r| date(&after[near.iter().position(|w| w.at.start == r.start).unwrap_or(0)..]).unwrap_or(r)).map(whole).or_else(|| {
                let start = text[..i].char_indices().rev().take(25).last().map_or(i, |(j, _)| j);
                let before = words(&text[start..i], start);
                (0..before.len()).rev().take(3).rev().find_map(|j| date(&before[j..]).filter(|_| label != "b. "))
            });
            out.extend(found.map(|at| Span { at, kind: Kind::Birth, shown: BIRTH.into(), typed: false }));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::query::Query;
    use super::super::sensitive::mask;

    fn m(t: &str) -> String {
        mask(t, &Query::parse("someone_else").unwrap())
    }

    #[test]
    fn a_street_is_hidden_and_the_town_stays() {
        const A: &str = "[address: street and number hidden]";
        for (text, want) in [
            ("I live at 12 Rose Street, Pune", format!("I live at {}, Pune", A)),
            ("12 rose street, Pune", format!("{}, Pune", A)),
            ("Flat 3, Rose Society, MG Road, Pune 411001", format!("{}, Pune [postal code hidden]", A)),
            ("Hauptstraße 12, 10115 Berlin", format!("{}, [postal code hidden] Berlin", A)),
            ("MG Road 14", A.to_string()),
            ("10 Downing St, London SW1A 2AA.", format!("{}, London [postal code hidden].", A)),
            ("4 Main Road, London N1 2AB", format!("{}, London [postal code hidden]", A)),
            ("P.O. Box 1234, Pune", format!("{}, Pune", A)),
            ("Address: Rose Villa, Pune", format!("Address: {}, Pune", A)),
            ("Address:\nPlot No 12-B, Sector 7, Pune\n411 001", format!("Address:\n{}, Pune\n[postal code hidden]", A)),
        ] {
            assert_eq!(m(text), want, "{}", text);
        }
        for same in ["Address: Pune", "IP address: 192.0.2.1 is a sample", "the top 10 street foods", "She took the road in 2019", "Jane Example, Pune", "a road to nowhere"] {
            assert_eq!(m(same), same);
        }
    }

    #[test]
    fn birth_dates_are_hidden() {
        const B: &str = "[birth date hidden]";
        for (text, want) in [
            ("Born 12 May 1990 in Pune", format!("Born {} in Pune", B)),
            ("Date of birth: 12.05.1990", format!("Date of birth: {}", B)),
            ("DOB 1990-05-12, Pune", format!("DOB {}, Pune", B)),
            ("born on May 12th, 1990", format!("born on {}", B)),
            ("Jane (b. 1990) paints", format!("Jane (b. {}) paints", B)),
            ("12 May, her birthday", format!("{}, her birthday", B)),
        ] {
            assert_eq!(m(text), want, "{}", text);
        }
        for same in ["Airborne 2020", "born in Pune", "It was born of need", "on 12 May 1990 we met"] {
            assert_eq!(m(same), same);
        }
    }
}
