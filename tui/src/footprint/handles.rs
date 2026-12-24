//! Other usernames and own domains of the person, from the pages that are likely theirs.

use super::query::Query;
use super::rate::in_path;
use super::token::is_handle;

pub const MAX: usize = 3;

/// Sites with profiles, and what stands before the username in the path.
const SITES: [(&str, &str); 24] = [
    ("github.com", ""), ("gitlab.com", ""), ("codeberg.org", ""), ("twitter.com", ""), ("x.com", ""), ("instagram.com", ""), ("facebook.com", ""), ("reddit.com", "user/"), ("reddit.com", "u/"),
    ("old.reddit.com", "user/"), ("linkedin.com", "in/"), ("medium.com", "@"), ("dev.to", ""), ("youtube.com", "@"), ("tiktok.com", "@"), ("kaggle.com", ""), ("t.me", ""), ("keybase.io", ""),
    ("pinterest.com", ""), ("behance.net", ""), ("soundcloud.com", ""), ("mastodon.social", "@"), ("hackaday.io", ""), ("instructables.com", "member/"),
];
/// First parts of a path that are pages of the site itself.
const NOBODY: [&str; 34] = [
    "about", "account", "blog", "careers", "company", "contact", "docs", "events", "explore", "features", "groups", "hashtag", "help", "home", "i", "intent", "join", "login", "marketplace",
    "orgs", "pages", "policies", "pricing", "privacy", "search", "security", "settings", "share", "sharer", "signup", "sponsors", "terms", "topics", "tag",
];

pub fn host(url: &str) -> &str {
    let h = url.split("://").nth(1).unwrap_or("").split(['/', '?', '#']).next().unwrap_or("");
    h.strip_prefix("www.").unwrap_or(h)
}

/// The site and the username, if this is the address of a profile.
pub fn profile(url: &str) -> Option<(&'static str, String)> {
    let h = host(url);
    let path = url.split("://").nth(1)?.split_once('/')?.1.split(['?', '#']).next()?;
    let (site, rest) = SITES.iter().filter(|s| h == s.0 || (s.0 == "linkedin.com" && h.ends_with(".linkedin.com"))).find_map(|s| Some((s.0, path.strip_prefix(s.1)?)))?;
    let name = rest.trim_end_matches('/');
    let own = is_handle(name) && !NOBODY.contains(&name.to_ascii_lowercase().as_str()) && !name.contains(".php");
    own.then(|| (site, name.to_string()))
}

/// A page about one person: a profile, or one with a given username in its path.
pub fn is_profile(url: &str, q: &Query) -> bool {
    profile(url).is_some() || q.handles.iter().any(|h| in_path(url, h))
}

/// Letters and digits only, for a look at whether two names resemble each other.
fn bare(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// Does it hold a given username, or the first or last name?
fn resembles(what: &str, q: &Query) -> bool {
    let w = bare(what);
    let names = q.name.iter().flat_map(|n| n.split([' ', '-'])).map(bare).filter(|p| p.chars().count() >= 4);
    q.handles.iter().map(|h| bare(h)).chain(names).any(|p| w.contains(&p))
}

/// Own domains hold the username or the whole name.
fn own_domain(h: &str, q: &Query) -> bool {
    let label = h.split('.').rev().nth(1).map(bare).unwrap_or_default();
    let whole = q.name.iter().map(|n| bare(n)).chain(q.handles.iter().map(|h| bare(h)));
    label.len() >= 5 && whole.filter(|w| w.len() >= 5).any(|w| label.contains(&w))
}

/// New usernames and domains on a likely page. A site where the page names more than one says nothing: that is a list of people.
pub fn on_page(url: &str, links: &[(String, String)], q: &Query) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |h: String| {
        let known = |x: &String| x.eq_ignore_ascii_case(&h);
        if !q.handles.iter().any(known) && !out.iter().any(known) && is_handle(&h) {
            out.push(h);
        }
    };
    let own = profile(url);
    let about_one = is_profile(url, q);
    own.iter().for_each(|p| add(p.1.clone()));
    let mut found: Vec<(&str, String)> = Vec::new();
    for p in links.iter().filter_map(|l| profile(&l.1)) {
        if own.as_ref().is_none_or(|o| o.0 != p.0) && !found.iter().any(|f| f.0 == p.0 && f.1.eq_ignore_ascii_case(&p.1)) {
            found.push(p);
        }
    }
    let sites_own = bare(host(url).split('.').rev().nth(1).unwrap_or(""));
    for (site, name) in &found {
        let single = found.iter().filter(|f| f.0 == *site).count() == 1;
        if single && bare(name) != sites_own && (about_one || resembles(name, q)) {
            add(name.clone());
        }
    }
    for l in links {
        let h = host(&l.1);
        if h != host(url) && profile(&l.1).is_none() && own_domain(h, q) {
            add(h.to_string());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn links(l: &[&str]) -> Vec<(String, String)> {
        l.iter().map(|u| (String::new(), u.to_string())).collect()
    }

    #[test]
    fn usernames_come_from_profiles_and_not_from_lists() {
        let q = Query::parse("\"Jane Example\" janex").unwrap();
        let on = |u: &str, l: &[&str]| on_page(u, &links(l), &q);
        assert_eq!(on("https://github.com/janex", &["https://x.com/jx_paints", "https://www.reddit.com/user/robotfan/", "https://github.com/other", "https://janeexample.org/a"]), ["jx_paints", "robotfan", "janeexample.org"]);
        assert_eq!(on("https://github.com/janex", &["https://x.com/one", "https://x.com/two"]), [""; 0], "a list");
        assert_eq!(on("https://school.example.org/team", &["https://x.com/theschool", "https://github.com/jane-ex"]), ["jane-ex"], "others only if they resemble the person");
        assert_eq!(on("https://news.example.org/janex", &["https://x.com/example", "https://x.com/intent/tweet?u=1", "https://x.com/share", "https://github.com/login"]), [""; 0], "the site's own account and pages");
        assert_eq!(profile("https://in.linkedin.com/in/jane-example-1/"), Some(("linkedin.com", "jane-example-1".into())));
        assert_eq!(profile("https://github.com/janex/repo"), None);
    }
}
