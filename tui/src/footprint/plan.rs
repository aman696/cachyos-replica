//! The fixed searches for a person. Each holds one thing about them, and with a name at most one word that tells it from
//! others: a search engine need not learn that a name, an email and a phone number belong together.

use super::query::Query;

pub const MAX_FIRST: usize = 14;
pub const MAX_SECOND: usize = 5;

#[derive(Debug, PartialEq)]
pub struct Search {
    pub q: String,
    pub news: bool,
}

fn search(what: &str, more: &str) -> Search {
    Search { q: format!("\"{}\" {}", what, more).trim().to_string(), news: false }
}

pub fn first(q: &Query) -> Vec<Search> {
    let about = q.about.first().map(String::as_str).unwrap_or("");
    let name = q.name.as_deref();
    let handle = q.handles.first().map(String::as_str);
    let email = q.emails.first().map(String::as_str);
    let mut out: Vec<Search> = Vec::new();
    let mut add = |what: Option<&str>, more: &str| {
        if let Some(s) = what.map(|w| search(w, more)).filter(|s| !out.contains(s)) {
            out.push(s);
        }
    };
    // everything by itself first, so that the cap never drops one of them
    name.iter().for_each(|n| add(Some(n), ""));
    q.handles.iter().chain(&q.emails).chain(&q.phone).for_each(|w| add(Some(w), ""));
    if !about.is_empty() {
        add(name, about);
    }
    let any = handle.or(name).or(email);
    add(any, "site:github.com");
    add(name.or(handle), "site:linkedin.com/in");
    add(any, "site:reddit.com");
    add(name.or(email).or(handle).or(q.phone.as_deref()), "filetype:pdf");
    add(email.or(handle).or(q.phone.as_deref()), "site:pastebin.com OR site:gist.github.com");
    if let Some(n) = name {
        add(name, "site:edu OR site:ac.in OR site:ac.uk OR site:gov");
        out.push(Search { news: true, ..search(n, "") });
    }
    let mut add = |what: Option<&str>, more: &str| {
        if let Some(s) = what.map(|w| search(w, more)).filter(|s| !out.contains(s)) {
            out.push(s);
        }
    };
    add(any, "forum");
    add(name.or(handle), "blog");
    add(handle, "site:gitlab.com OR site:stackoverflow.com");
    out.truncate(MAX_FIRST);
    out
}

/// For a username or an own domain that a likely page gave.
pub fn second(handle: &str) -> Vec<Search> {
    let more = ["", "site:github.com OR site:gitlab.com", "site:reddit.com", "forum", "site:pastebin.com OR site:gist.github.com"];
    more.iter().take(MAX_SECOND).map(|m| search(handle, m)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn searches_are_capped_and_hold_one_thing_each() {
        let full = Query::parse("\"Jane Example\" janex jx_2 jx_3 jane@example.com j2@example.org 9876543210 about: Pune, Example School").unwrap();
        for q in ["\"Jane Example\"", "janex", "jane@example.com", "9876543210", "\"Jane Example\" about: Pune"].iter().map(|t| Query::parse(t).unwrap()).chain([full.clone()]) {
            let pack = first(&q);
            assert!((3..=MAX_FIRST).contains(&pack.len()), "{}", pack.len());
            let ids: Vec<&String> = q.name.iter().chain(&q.handles).chain(&q.emails).chain(&q.phone).collect();
            for s in &pack {
                assert_eq!(ids.iter().filter(|i| s.q.contains(&format!("\"{}\"", i))).count(), 1, "{:?}", s);
                assert!(!s.q.contains("Example School"), "one word about a person is enough: {:?}", s);
            }
            for i in ids {
                assert!(pack.iter().any(|s| s.q == format!("\"{}\"", i)), "{} by itself", i);
            }
        }
        let all: String = first(&Query::parse("\"Jane Example\" janex about: Pune").unwrap()).iter().map(|s| format!("{}{}\n", s.q, if s.news { " NEWS" } else { "" })).collect();
        for want in ["\"Jane Example\" Pune\n", "site:github.com", "site:linkedin.com/in", "site:reddit.com", "filetype:pdf", "site:pastebin.com", "NEWS", "site:edu", "forum", "blog"] {
            assert!(all.contains(want), "{}: {}", want, all);
        }
        assert_eq!(second("janex").len(), MAX_SECOND);
        assert!(second("janex").iter().all(|s| s.q.starts_with("\"janex\"")));
    }
}
