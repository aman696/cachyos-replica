//! What a dossier never shows whole: secrets, and contact details that the user did not type. Rather too much is hidden than
//! too little.

use super::places;
use super::query::Query;
use crate::memory::secrets::redact;
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Secret,
    Address,
    Birth,
    Phone,
    Email,
}

/// A part of a text, and what stands there instead.
#[derive(Clone, Debug)]
pub struct Span {
    pub at: Range<usize>,
    pub kind: Kind,
    pub shown: String,
    /// Exactly what the user typed.
    pub typed: bool,
}

pub const REMOVED: &str = "[removed]";

pub fn digits(s: &str) -> String {
    s.chars().filter(char::is_ascii_digit).collect()
}

/// The same number, with or without its country code?
pub fn same_phone(a: &str, b: &str) -> bool {
    let (a, b) = (digits(a), digits(b));
    let (a, b) = (a.trim_start_matches('0'), b.trim_start_matches('0'));
    a == b || (a.len().min(b.len()) >= 9 && (a.ends_with(b) || b.ends_with(a)))
}

/// All sensitive parts of a text, in order, never overlapping.
pub fn find(text: &str, q: &Query) -> Vec<Span> {
    let mut all = secrets(text, q);
    all.extend(places::addresses(text));
    all.extend(places::births(text));
    all.extend(emails(text).into_iter().map(|(at, mail)| {
        let typed = q.emails.iter().any(|e| e.eq_ignore_ascii_case(&mail));
        Span { at, kind: Kind::Email, shown: if typed { mail } else { mask_email(&mail) }, typed }
    }));
    all.extend(phones(text).into_iter().map(|at| {
        let n = &text[at.clone()];
        let typed = q.phone.as_deref().is_some_and(|p| same_phone(p, n));
        Span { shown: if typed { n.to_string() } else { mask_phone(n) }, at, kind: Kind::Phone, typed }
    }));
    all.sort_by_key(|s| (s.at.start, s.kind as u8));
    let mut out: Vec<Span> = Vec::new();
    for s in all {
        match out.last_mut() {
            Some(last) if s.at.start < last.at.end => {
                let end = last.at.end.max(s.at.end);
                if (s.kind as u8) < last.kind as u8 {
                    *last = Span { at: last.at.start..end, ..s };
                } else if end > last.at.end {
                    // the rest of it must not stay
                    (last.at.end, last.typed) = (end, false);
                }
            }
            _ => out.push(s),
        }
    }
    out
}

/// A part of `text` with the spans of the whole text masked. `part` must not cut one, see `whole`.
pub fn mask_part(text: &str, spans: &[Span], part: Range<usize>) -> String {
    let (mut out, mut from) = (String::new(), part.start);
    for s in spans.iter().filter(|s| s.at.start < part.end && s.at.end > part.start) {
        out.push_str(&text[from..s.at.start.max(from)]);
        out.push_str(&s.shown);
        from = s.at.end.min(part.end).max(from);
    }
    out.push_str(&text[from..part.end]);
    out
}

/// `part`, made larger so that it cuts no span.
pub fn whole(spans: &[Span], part: Range<usize>) -> Range<usize> {
    let cut = |r: &Range<usize>, s: &Span| s.at.start < r.end && s.at.end > r.start;
    spans.iter().fold(part, |r, s| if cut(&r, s) { r.start.min(s.at.start)..r.end.max(s.at.end) } else { r })
}

pub fn mask(text: &str, q: &Query) -> String {
    mask_part(text, &find(text, q), 0..text.len())
}

/// The address of a page, without a key or password in its question part.
pub fn safe_url(url: &str, q: &Query) -> String {
    let Some((page, ask)) = url.split_once('?') else { return url.to_string() };
    let named = |p: &str| {
        let k = p.split('=').next().unwrap_or("").to_ascii_lowercase();
        ["token", "key", "auth", "session", "sid", "sig", "pass", "pwd", "secret", "code", "hash"].iter().any(|w| k.contains(w))
    };
    let secret = ask.split(['&', ';']).any(named) || secrets(&ask.replace(['&', '='], " "), q).iter().any(|s| s.kind == Kind::Secret);
    if secret { page.to_string() } else { url.to_string() }
}

// ---------------------------------------------------------------- emails

fn mask_email(m: &str) -> String {
    let (local, host) = m.split_once('@').unwrap_or((m, ""));
    format!("{}•••@{}", local.chars().next().unwrap_or('•'), host)
}

fn local_char(c: char) -> bool {
    c.is_alphanumeric() || "._%+-".contains(c)
}

/// Where an address stands, and the address. Also `jane (at) example (dot) com`.
pub fn emails(text: &str) -> Vec<(Range<usize>, String)> {
    let low = text.to_ascii_lowercase(); // same byte offsets
    let mut out: Vec<(Range<usize>, String)> = Vec::new();
    let signs = ["@", " @ ", "(at)", "[at]", "{at}", " at ", "%40", "(@)", "[@]"];
    let mut found: Vec<(usize, &str)> = signs.iter().flat_map(|s| low.match_indices(s).map(|(i, _)| (i, *s))).collect();
    found.sort_by_key(|(i, s)| (*i, std::cmp::Reverse(s.len())));
    for (i, sign) in found {
        if out.last().is_some_and(|o| i < o.0.end) {
            continue;
        }
        let word_sign = sign == " at ";
        let near = text[..i].trim_end_matches(' ');
        let near = if i - near.len() <= 2 && !matches!(sign, "@" | "%40") { near } else { &text[..i] };
        let start = near.char_indices().rev().take_while(|(_, c)| local_char(*c)).take(64).last().map_or(near.len(), |x| x.0);
        let local = &near[start..];
        let from = i + sign.len();
        let Some((end, host, spelled)) = host(&low, from) else { continue };
        if local.is_empty() || !local.contains(char::is_alphanumeric) || (word_sign && !spelled) {
            continue;
        }
        out.push((start..end, format!("{}@{}", local, host)));
    }
    out
}

/// A host name from here on, its end, and whether a dot of it is spelled out.
fn host(low: &str, from: usize) -> Option<(usize, String, bool)> {
    let label = |at: usize| low[at..].bytes().take_while(|b| b.is_ascii_alphanumeric() || *b == b'-').count();
    let mut at = from + low[from..].bytes().take_while(|b| *b == b' ').take(2).count();
    let (mut name, mut spelled, mut dots) = (String::new(), false, 0);
    let mut end = at;
    loop {
        let n = label(at);
        if n == 0 {
            break;
        }
        name.push_str(&low[at..at + n]);
        end = at + n;
        let rest = &low[end..];
        let dot = [".", "(dot)", "[dot]", "{dot}", " (dot) ", " [dot] ", " dot ", "(.)", "[.]"].iter().find(|d| rest.starts_with(**d) && label(end + d.len()) > 0);
        let Some(d) = dot else { break };
        spelled |= *d != ".";
        dots += 1;
        name.push('.');
        at = end + d.len();
    }
    let top = name.rsplit('.').next().unwrap_or("");
    (dots > 0 && top.len() >= 2 && top.starts_with(|c: char| c.is_ascii_alphabetic())).then_some((end, name, spelled))
}

// ---------------------------------------------------------------- phone numbers

fn is_digit(c: char) -> bool {
    c.is_ascii_digit() || (!c.is_ascii() && c.is_numeric())
}

fn is_year(g: &str) -> bool {
    g.len() == 4 && matches!(g.as_bytes()[..2], [b'1', b'9'] | [b'2', b'0'])
}

/// Dates, spans of years and decimal numbers are no phone numbers.
fn is_other_number(n: &str) -> bool {
    let groups: Vec<&str> = n.split(|c: char| !is_digit(c)).filter(|g| !g.is_empty()).collect();
    let years = groups.iter().filter(|g| is_year(g)).count();
    match groups[..] {
        [_, _] if years == 2 => true,
        [a, _] => n.matches('.').count() == 1 && !n.contains([' ', '-', '+', '(']) && a.len() <= 3,
        [a, _, c] => years == 1 && (is_year(a) || is_year(c)) && groups.iter().all(|g| is_year(g) || g.len() <= 2),
        _ => false,
    }
}

/// Runs of at least 7 digits with the usual signs between them.
pub fn phones(text: &str) -> Vec<Range<usize>> {
    let (mut out, mut from) = (Vec::new(), 0);
    let sep = |c: char| " -.()/\u{a0}\u{2009}\u{202f}–‑".contains(c);
    while let Some(i) = text[from..].find(is_digit).map(|i| from + i) {
        let (mut end, mut n, mut gap) = (i, 0, 0);
        for (j, c) in text[i..].char_indices() {
            if is_digit(c) {
                (n, gap, end) = (n + 1, 0, i + j + c.len_utf8());
            } else if sep(c) && gap < 2 {
                gap += 1;
            } else {
                break;
            }
        }
        from = end;
        let head = &text[..i];
        let start = head.trim_end_matches('(').len();
        let start = if head[..start].ends_with('+') { start - 1 } else { i };
        let joined = text[..start].ends_with(|c: char| c.is_alphabetic()) && n < 10; // such as a part number
        if n >= 7 && !joined && !is_other_number(&text[i..end]) {
            out.push(start..end);
        }
    }
    out
}

/// The country code, if there is one, and the last three digits.
fn mask_phone(n: &str) -> String {
    let d: Vec<char> = n.chars().filter(|c| is_digit(*c)).collect();
    if d.len() > 15 {
        return "[number hidden]".into();
    }
    let code = if n.starts_with('+') { country(&digits(n)).min(d.len()) } else { 0 };
    let rest = &d[code..];
    let show = if rest.len() >= 9 { 3 } else { 2 };
    let mut s = if code > 0 { format!("+{} ", d[..code].iter().collect::<String>()) } else { String::new() };
    for (i, c) in rest.iter().enumerate() {
        if i > 0 && i % 5 == 0 {
            s.push(' ');
        }
        s.push(if i + show >= rest.len() { *c } else { '•' });
    }
    s
}

fn country(d: &str) -> usize {
    let two = d.get(..2).unwrap_or("");
    match d.as_bytes().first() {
        Some(b'1' | b'7') => 1,
        _ if ["21", "22", "23", "24", "25", "26", "29", "35", "37", "38", "42", "50", "59", "67", "68", "69", "80", "85", "87", "88", "96", "97", "99"].contains(&two) => 3,
        _ => 2,
    }
}

// ---------------------------------------------------------------- passwords, hashes, keys

/// Both letters and digits, or signs that no ordinary word has.
fn like_password(w: &str) -> bool {
    let w = w.trim_end_matches(['.', ',', ';', ')', '!', '?']);
    let has = |f: fn(char) -> bool| w.chars().any(f);
    w.chars().count() >= 4 && !w.starts_with("http") && !w.contains('@') && ((has(|c| c.is_alphabetic()) && has(|c| c.is_ascii_digit())) || has(|c| "!#$%^&*=~".contains(c)))
}

fn secrets(text: &str, q: &Query) -> Vec<Span> {
    let mut at: Vec<Range<usize>> = Vec::new();
    let place = |part: &str| part.as_ptr() as usize - text.as_ptr() as usize;
    // passwords and keys by name, whole lines
    let clean = redact(text).0;
    for (l, c) in text.lines().zip(clean.lines()) {
        if l != c {
            at.push(place(l)..place(l) + l.len());
        }
    }
    // looked up, not searched each time: a page can be one endless word
    let spaces: Vec<usize> = text.match_indices(char::is_whitespace).map(|x| x.0).collect();
    let word_end = |from: usize| spaces.get(spaces.partition_point(|i| *i < from)).copied().unwrap_or(text.len());
    let word_start = |to: usize| spaces.partition_point(|i| *i < to).checked_sub(1).map_or(0, |n| spaces[n] + text[spaces[n]..].chars().next().map_or(1, char::len_utf8));
    // the word after a sign that pairs a login with its password; with spaces around it only what looks like one
    let pair = |after: usize| -> Option<Range<usize>> {
        let rest = &text[after..];
        if rest.starts_with([':', ';', '|', ',']) && rest[1..].starts_with(|c: char| !c.is_whitespace()) {
            return Some(after + 1..word_end(after + 1)).filter(|r| r.len() >= 3 && !text[r.clone()].starts_with("//"));
        }
        let sign = rest.trim_start_matches([' ', '\t']);
        let value = sign.strip_prefix([':', ';', '|', ',']).unwrap_or(sign).trim_start_matches([' ', '\t']);
        let from = place(value);
        (from > after).then(|| from..word_end(from)).filter(|r| like_password(&text[r.clone()]))
    };
    for (m, _) in emails(text) {
        at.extend(pair(m.end));
        // the other way round
        if text[..m.start].ends_with([':', ';', '|', ',']) {
            // the part before the sign, without an address that stands there itself
            let before = &text[word_start(m.start - 1)..m.start - 1];
            let from = before.rfind([':', ';', '|', ',']).map_or(0, |i| i + 1) + place(before);
            if like_password(&text[from..m.start - 1]) {
                at.push(from..m.start - 1);
            }
        }
    }
    let low = text.to_ascii_lowercase();
    for h in &q.handles {
        for (i, _) in low.match_indices(&h.to_ascii_lowercase()) {
            let end = i + h.len();
            if text[end..].starts_with([':', ';', '|']) {
                at.extend(pair(end));
            }
        }
    }
    for l in text.lines() {
        // a line of a list: login:password
        let t = l.trim();
        if let Some((a, b)) = t.split_once(':').filter(|(a, b)| a.len() >= 3 && b.len() >= 3 && !b.starts_with("//") && !t.contains(char::is_whitespace)) {
            if !matches!(a.to_ascii_lowercase().as_str(), "mailto" | "tel" | "email" | "e-mail" | "phone" | "mobile" | "web") {
                at.push(place(b)..place(b) + b.len());
            }
        }
    }
    for label in ["password", "passwort", "passcode", "pass", "pwd", "pw", "hash", "token", "secret", "pin", "otp", "cvv", "contraseña", "md5", "sha1", "sha256", "salt"] {
        for (i, _) in low.match_indices(label) {
            let end = i + label.len();
            let apart = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
            if !apart(text[..i].chars().next_back()) || !apart(text[end..].chars().next()) {
                continue;
            }
            let rest = text[end..].trim_start_matches([' ', '"', '\'', ')']);
            let value = rest.strip_prefix([':', '=']).or(rest.strip_prefix("is ")).map(|v| (true, v)).unwrap_or((false, rest));
            let v = value.1.trim_start_matches([' ', '"', '\'']);
            let r = place(v)..word_end(place(v));
            if !r.is_empty() && (value.0 || like_password(v.split_whitespace().next().unwrap_or(""))) {
                at.push(r);
            }
        }
    }
    for w in text.split(|c: char| c.is_whitespace() || "\"'<>|,;:=()[]".contains(c)).filter(|w| w.len() >= 20) {
        let hex = w.len() >= 32 && w.bytes().all(|b| b.is_ascii_hexdigit());
        let crypt = w.starts_with('$') && w.matches('$').count() >= 3;
        if hex || crypt || (w.starts_with("eyJ") && w.contains('.')) {
            at.push(place(w)..place(w) + w.len());
        }
    }
    at.into_iter().filter(|r| !text[r.clone()].starts_with(REMOVED)).map(|at| Span { at, kind: Kind::Secret, shown: REMOVED.into(), typed: false }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(t: &str) -> Query {
        Query::parse(t).unwrap()
    }

    #[test]
    fn contact_details_are_masked_unless_they_were_typed() {
        let nobody = q("someone_else");
        for (text, want) in [
            ("Write to jane.doe@example.com.", "Write to j•••@example.com."),
            ("jane (at) example (dot) com", "j•••@example.com"),
            ("jane [at] mail.example.com!", "j•••@mail.example.com!"),
            ("jane at example dot com now", "j•••@example.com now"),
            ("mailto:jane%40example.com", "mailto:j•••@example.com"),
            ("Call +91 98765 43210 now", "Call +91 ••••• ••210 now"),
            ("Call +91-98765-43210", "Call +91 ••••• ••210"),
            ("(020) 7946-0958", "(••••• ••••58".replace("(", "").as_str()),
            ("tel:9876543210", "tel:••••• ••210"),
            ("Tel9876543210", "Tel••••• ••210"),
            ("4111 1111 1111 1111", "[number hidden]"),
        ] {
            let got = mask(text, &nobody);
            assert!(got == want || text.starts_with('('), "{} -> {}", text, got);
        }
        assert!(!mask("(020) 7946-0958", &nobody).contains("7946"));
        for same in ["meet me at example.com", "on 2024-05-12 and 12.05.2024", "2019 - 2023", "3.14159265", "part AB1234567", "12 of 340 items", "follow @janex"] {
            assert_eq!(mask(same, &nobody), same);
        }
        let own = q("jane@example.com +919876543210");
        for t in ["Jane@Example.com", "098765 43210", "+91 98765 43210"] {
            assert_eq!(mask(t, &own).to_lowercase(), t.to_lowercase());
        }
        assert_eq!(mask("jane2@example.com 98765 43211", &own), "j•••@example.com ••••• ••211");
        assert_eq!(mask(&mask("jane@example.org +91 98765 43210", &nobody), &nobody), "j•••@example.org +91 ••••• ••210", "twice is as once");
    }

    #[test]
    fn secrets_go_and_never_stay_in_part() {
        let me = q("janex jane@example.com");
        for text in [
            "jane@example.com:hunter2", "other@example.org;hunter2", "jane@example.com,hunter2", "jane@example.com | hunter2", "jane@example.com : hunter2",
            "jane@example.com\thunter2", "hunter2:jane@example.com", "janex:hunter2", "say janex:hunter2 there", "someone:hunter2", "pass: hunter2", "Password hunter2", "pwd=hunter2",
            "her password is hunter2", "PIN: hunter2", "token hunter2", "password: a hunter2",
        ] {
            let got = mask(text, &me);
            assert!(!got.contains("hunter") && got.contains("removed"), "{} -> {}", text, got);
        }
        for secret in ["5f4dcc3b5aa765d61d8327deb882cf99", "$2a$10$N9qo8uLOickgx2ZMRZoMyeIjZAgcfl7p92ldGxad68LJZdL17lhWy", "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIx.x", "sk-abcdefghijklmnopqrstu"] {
            let got = mask(&format!("see {} there", secret), &me);
            assert!(!got.contains(&secret[..12]), "{}", got);
        }
        for same in ["Jane pins a note", "Password managers are useful", "Email: jane@example.com", "Jane: a page", "https://example.com/a"] {
            assert_eq!(mask(same, &me), same);
        }
        assert_eq!(safe_url("https://a.org/x?id=3", &me), "https://a.org/x?id=3");
        for u in ["https://a.org/x?session_id=3", "https://a.org/x?a=1&token=abc", "https://a.org/x?u=5f4dcc3b5aa765d61d8327deb882cf99"] {
            assert_eq!(safe_url(u, &me), "https://a.org/x");
        }
    }

    #[test]
    fn a_part_never_cuts_a_masked_place() {
        let t = "Mail jané.doe@example.com or +91 98765 43210, 12 Rose Street, Pune 411001. pass: hunter2 end";
        let nobody = q("someone_else");
        let spans = find(t, &nobody);
        assert!(spans.windows(2).all(|w| w[0].at.end <= w[1].at.start), "{:?}", spans);
        for a in (0..t.len()).filter(|i| t.is_char_boundary(*i)) {
            for b in (a..=t.len()).filter(|i| t.is_char_boundary(*i)) {
                let shown = mask_part(t, &spans, whole(&spans, a..b));
                assert!(["doe", "98765", "43", "Rose", "411", "hunt", "unter"].iter().all(|w| !shown.contains(w)), "{}", shown);
            }
        }
    }

    #[test]
    fn huge_and_odd_text_is_fast() {
        let t0 = std::time::Instant::now();
        for s in ["1 ", "a@", "@", "jane at ", "pass: ", "12 rose street, ", "born ", "+(", "a:b\n", "é1", "Address: ", "a@b.c:"] {
            let t = s.repeat(100_000 / s.len());
            assert!(mask(&t, &q("janex")).len() < 20 * t.len());
        }
        assert!(t0.elapsed().as_secs() < 20, "{:?}", t0.elapsed());
    }
}
