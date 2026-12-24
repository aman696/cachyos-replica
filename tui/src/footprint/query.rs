//! What the user typed after `/footprint`: one person, by a name in quotes, usernames, emails and a phone number.

use super::token::{is_email, is_handle, is_phone};

pub const USAGE: &str = "Usage: /footprint \"FULL NAME\" USERNAME EMAIL PHONE about: CITY, SCHOOL [--dark] (one of the first four is enough). Kept results: /footprint list, /footprint show N, /footprint delete N";

const MAX_HANDLES: usize = 3;
const MAX_EMAILS: usize = 2;
const MAX_ABOUT: usize = 6;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Query {
    pub name: Option<String>,
    pub handles: Vec<String>,
    pub emails: Vec<String>,
    /// `+` and digits, or digits.
    pub phone: Option<String>,
    /// Tell this person from others of the same name.
    pub about: Vec<String>,
    pub dark: bool,
}

/// Words, and whether each stood in quotes.
fn words(text: &str) -> Result<Vec<(String, bool)>, String> {
    let (mut out, mut word) = (Vec::new(), String::new());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if matches!(c, '"' | '“' | '„' | '”') {
            let quoted: String = chars.by_ref().take_while(|c| !matches!(c, '"' | '”' | '“')).collect();
            if quoted.trim().is_empty() {
                return Err(USAGE.into());
            }
            out.push((std::mem::take(&mut word), false));
            out.push((quoted.split_whitespace().collect::<Vec<_>>().join(" "), true));
        } else if c.is_whitespace() {
            out.push((std::mem::take(&mut word), false));
        } else {
            word.push(c);
        }
    }
    out.push((word, false));
    out.retain(|w| !w.0.is_empty());
    Ok(out)
}

/// After `about:`, single words, or phrases between commas.
fn about(text: &str) -> Vec<String> {
    let parts: Vec<&str> = if text.contains(',') { text.split(',').collect() } else { text.split_whitespace().collect() };
    let small = ["the", "and", "of", "in", "at", "from", "for", "with", "to"];
    let mut out: Vec<String> = Vec::new();
    for p in parts {
        let p = p.replace(['"', '“', '”'], " ").split_whitespace().collect::<Vec<_>>().join(" ");
        let used = p.chars().filter(|c| c.is_alphanumeric()).count() >= 2 && p.chars().count() <= 60 && !small.contains(&p.to_lowercase().as_str());
        if used && !out.contains(&p) && out.len() < MAX_ABOUT {
            out.push(p);
        }
    }
    out
}

fn is_name(t: &str) -> bool {
    let letter = |c: char| c.is_ascii_alphabetic() || " .'-".contains(c) || (!c.is_ascii() && !c.is_control() && !c.is_whitespace() && !c.is_numeric());
    (4..=80).contains(&t.chars().count()) && t.chars().all(letter) && t.split(' ').count() >= 2
}

impl Query {
    /// Err: what is wrong; nothing was searched.
    pub fn parse(text: &str) -> Result<Query, String> {
        let text = crate::sanitize::clean(text);
        let mut q = Query::default();
        let low = text.to_ascii_lowercase();
        let starts = low.match_indices("about:").find(|(i, _)| *i == 0 || low[..*i].ends_with(char::is_whitespace)).map(|(i, _)| i);
        let (who, tell) = starts.map_or((text.as_str(), ""), |i| (&text[..i], &text[i + 6..]));
        let mut take_dark = |s: &str| {
            q.dark |= s.split_whitespace().any(|w| w == "--dark");
            s.split_whitespace().filter(|w| *w != "--dark").collect::<Vec<_>>().join(" ")
        };
        let (who, tell) = (take_dark(who), take_dark(tell));
        if let Some(o) = who.split_whitespace().chain(tell.split_whitespace()).find(|w| w.starts_with("--")) {
            return Err(format!("There is no option {}. {}", o, USAGE));
        }
        q.about = about(&tell);
        let mut digits = String::new();
        let mut bare = 0; // words that could be a name without quotes
        for (w, quoted) in words(&who)? {
            let numeric = w.chars().any(|c| c.is_ascii_digit()) && w.chars().all(|c| c.is_ascii_digit() || "+-().".contains(c));
            if quoted && w.contains(' ') {
                if !is_name(&w) {
                    return Err("In quotes goes one full name, only letters.".into());
                }
                if q.name.replace(w).is_some() {
                    return Err("One person at a time: only one name in quotes.".into());
                }
            } else if numeric {
                digits.extend(w.chars().filter(|c| c.is_ascii_digit() || (*c == '+')));
            } else if w.contains('@') && is_email(&w) {
                push(&mut q.emails, w, MAX_EMAILS, "emails")?;
            } else {
                let h = w.strip_prefix('@').unwrap_or(&w);
                if !is_handle(h) {
                    return Err(format!("{:?} is no username, email or phone number. A full name goes in quotes.", w));
                }
                bare += (!quoted && h.starts_with(|c: char| c.is_ascii_uppercase()) && h.bytes().all(|b| b.is_ascii_alphabetic())) as usize;
                push(&mut q.handles, h.to_string(), MAX_HANDLES, "usernames")?;
            }
        }
        if bare >= 2 {
            return Err("Put the full name in quotes: /footprint \"Jane Example\"".into());
        }
        if !digits.is_empty() {
            if !is_phone(&digits) {
                return Err("A phone number has 7 to 15 digits, and there can be one.".into());
            }
            q.phone = Some(digits);
        }
        if q.name.is_none() && q.handles.is_empty() && q.emails.is_empty() && q.phone.is_none() {
            return Err(USAGE.into());
        }
        if q.dark {
            if q.tokens().is_empty() {
                return Err("The dark web is searched for an email, a username or a phone number, never for a name. Add one of them, or leave out --dark.".into());
            }
            for t in q.tokens() {
                super::token::single(&t)?;
            }
        }
        Ok(q)
    }

    /// What may go to the dark web, one VM run each: never the name, never the words about the person.
    pub fn tokens(&self) -> Vec<String> {
        self.emails.iter().take(1).chain(&self.handles).chain(&self.phone).chain(self.emails.iter().skip(1)).take(3).cloned().collect()
    }

    /// For the question before a run and the head of the dossier.
    pub fn who(&self) -> String {
        let quoted = self.name.iter().map(|n| format!("\"{}\"", n));
        let mut s = quoted.chain(self.handles.iter().chain(&self.emails).chain(&self.phone).cloned()).collect::<Vec<_>>().join(", ");
        if !self.about.is_empty() {
            s.push_str(&format!(" (about: {})", self.about.join(", ")));
        }
        s
    }
}

fn push(list: &mut Vec<String>, w: String, max: usize, what: &str) -> Result<(), String> {
    if list.iter().any(|x| x.eq_ignore_ascii_case(&w)) {
        return Ok(());
    }
    if list.len() >= max {
        return Err(format!("At most {} {} at a time, all of the same person.", max, what));
    }
    list.push(w);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_is_taken_apart() {
        let q = Query::parse("“Jane  Q. Example” @janex jane@example.com +91 98765-43210 --dark about: Pune, Example School").unwrap();
        assert_eq!((q.name.as_deref(), q.phone.as_deref(), q.dark), (Some("Jane Q. Example"), Some("+919876543210"), true));
        assert_eq!((q.handles.clone(), q.emails.clone(), q.about.clone()), (vec!["janex".into()], vec!["jane@example.com".into()], vec!["Pune".into(), "Example School".into()]));
        assert_eq!(q.tokens(), ["jane@example.com", "janex", "+919876543210"]);
        let q = Query::parse("janex ABOUT: the robot club in Pune --dark").unwrap();
        assert!(q.about == ["robot", "club", "Pune"] && q.dark);
        assert!(!Query::parse("janex").unwrap().dark);
        assert_eq!(Query::parse("\"ज्योति देवी\"").unwrap().name.as_deref(), Some("ज्योति देवी"));
    }

    #[test]
    fn one_person_at_a_time_and_nothing_odd() {
        for (bad, why) in [
            ("", "Usage"), ("about: Pune", "Usage"), ("--dark", "Usage"), ("\"\"", "Usage"),
            ("Jane Example", "in quotes"), ("\"Jane Example\" \"John Example\"", "One person"), ("\"Jane & John\"", "only letters"),
            ("janex --drak", "no option"), ("janex --yes", "no option"), ("a1b b2c c3d d4e", "At most 3"), ("-x1", "no username"),
            ("janex,johnx", "no username"), ("+91 98765 43210 98765 43211", "7 to 15"), ("12345", "7 to 15"),
            ("\"Jane Example\" --dark", "never for a name"), ("jane+x@example.com --dark", "without +"),
        ] {
            assert!(Query::parse(bad).is_err_and(|e| e.contains(why)), "{:?}: {:?}", bad, Query::parse(bad));
        }
    }

    #[test]
    fn a_name_or_the_words_about_it_are_never_a_token() {
        let q = Query::parse("\"Jane Example\" h1x h2x h3x a@example.com b@example.com 9876543210 about: Pune").unwrap();
        assert_eq!(q.tokens(), ["a@example.com", "h1x", "h2x"]);
    }
}
