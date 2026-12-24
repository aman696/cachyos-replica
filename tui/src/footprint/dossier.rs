//! The result: findings in groups, as Markdown for the user and as JSON.

use super::query::Query;
use crate::json::escape_str;

pub const PROFILES: usize = 0;
pub const MENTIONS: usize = 1;
pub const CONTACT: usize = 2;
pub const DARK: usize = 3;
pub const NAMESAKES: usize = 4;
const GROUPS: [&str; 5] = [
    "Profiles and handles",
    "Documents, PDFs and web mentions",
    "Publicly exposed contact and location details",
    "Dark web and breach mentions",
    "Possible namesakes (unconfirmed)",
];

/// Everything here is masked already: `sensitive.rs`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Finding {
    pub group: usize,
    /// "email address", "photo on this page"; empty for the page itself.
    pub what: String,
    pub title: String,
    pub url: String,
    pub quote: String,
    pub reason: String,
    /// Qwen's line.
    pub says: Option<String>,
    /// A copy in the Wayback Machine.
    pub archived: Option<String>,
}

#[derive(Debug, Default)]
pub struct Dossier {
    pub q: Query,
    /// "2026-01-02"
    pub date: String,
    pub searches: usize,
    pub searches_failed: usize,
    pub read: usize,
    pub failed: usize,
    /// The usernames of the second pass.
    pub followed: Vec<String>,
    pub findings: Vec<Finding>,
    /// One line for each run in the VM.
    pub dark: Vec<String>,
    /// Onion pages where an engine showed the token, but which were not read.
    pub unread: Vec<String>,
}

/// One line without the signs of Markdown.
fn plain(s: &str) -> String {
    let s: String = s.chars().map(|c| if "*`<>[]|\\#~".contains(c) || c.is_control() { ' ' } else { c }).collect();
    s.replace("__", " ").replace("://", ": ").split_whitespace().collect::<Vec<_>>().join(" ").chars().take(160).collect()
}

/// As code, so that nothing in it becomes a link, a picture or a heading.
fn code(s: &str) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let fence = "`".repeat(s.split(|c| c != '`').map(str::len).max().unwrap_or(0) + 1);
    let space = if s.contains('`') { " " } else { "" };
    format!("{}{}{}{}{}", fence, space, s, space, fence)
}

fn address(url: &str) -> String {
    let odd = |c: char| c.is_whitespace() || c.is_control() || "<>`".contains(c);
    let onion = super::handles::host(url).split(':').next().is_some_and(|h| h.ends_with(".onion"));
    if onion || url.contains(odd) || !url.starts_with("http") { code(url) } else { format!("<{}>", url) }
}

impl Dossier {
    fn of(&self, group: usize) -> impl Iterator<Item = &Finding> {
        self.findings.iter().filter(move |f| f.group == group)
    }

    pub fn markdown(&self) -> String {
        let mut s = format!("# Public footprint, {}\n\nSearched for: {}\n\n", self.date, code(&self.q.who()));
        s.push_str(&format!("{} searches ({} failed), {} pages read ({} failed).", self.searches, self.searches_failed, self.read, self.failed));
        if !self.followed.is_empty() {
            s.push_str(&format!(" Also looked for names that likely pages gave: {}.", self.followed.iter().map(|h| code(h)).collect::<Vec<_>>().join(", ")));
        }
        s.push_str(" Nothing found does not mean that nothing is there: search engines miss a lot, and pages behind a login are not looked at.\n");
        for (g, name) in GROUPS.iter().enumerate() {
            s.push_str(&format!("\n## {}. {}\n\n", g + 1, name));
            if g == DARK {
                s.push_str(&if self.q.dark { self.dark.iter().map(|l| format!("{}\n\n", plain(l))).collect() } else { "Not searched. In a VM mode (/mode dark), --dark does that.\n\n".to_string() });
            }
            if g == NAMESAKES && self.of(g).next().is_some() {
                s.push_str("These can be about somebody else.\n\n");
            }
            let mut n = 0;
            for f in self.of(g) {
                n += 1;
                let title = [plain(&f.what), plain(&f.title)].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(": ");
                s.push_str(&format!("**{}.{} {}**  \n{}\n\n", g + 1, n, if title.is_empty() { "Page".into() } else { title }, address(&f.url)));
                if !f.quote.is_empty() {
                    s.push_str(&format!("> {}\n\n", code(&f.quote)));
                }
                if let Some(l) = &f.says {
                    s.push_str(&format!("Qwen: {}\n\n", plain(l)));
                }
                let copy = f.archived.as_ref().map_or(String::new(), |a| format!(" An old copy is in the archive: {}", address(a)));
                s.push_str(&format!("Read {}. Why: {}.{}\n\n", self.date, plain(&f.reason), copy));
            }
            if n == 0 && (g != DARK || self.q.dark) {
                s.push_str("Nothing found.\n\n");
            }
            if g == DARK && !self.unread.is_empty() {
                s.push_str("Not checked: a search engine showed the word there, but the page was not read.\n\n");
                self.unread.iter().for_each(|u| s.push_str(&format!("- {}\n", code(u))));
            }
        }
        s.push_str("\n## What you can do\n\n");
        s.push_str("- Ask the site to remove the page or the detail; many have a form for that. In the EU and in India the law gives you a right to ask.\n");
        s.push_str("- Then ask the search engines to drop the old result, and the Wayback Machine to drop its copy.\n");
        s.push_str("- Delete accounts that you no longer use, and take phone number, address and birth date out of the others.\n");
        s.push_str("- If an email or username stands in a breach, change that password everywhere it was used, and turn on two-factor login.\n");
        s
    }

    pub fn json(&self) -> String {
        let list = |v: &[String]| format!("[{}]", v.iter().map(|x| escape_str(x)).collect::<Vec<_>>().join(","));
        let or_null = |v: &Option<String>| v.as_ref().map_or("null".into(), |x| escape_str(x));
        let one = |f: &Finding| {
            format!(
                r#"{{"what":{},"title":{},"url":{},"quote":{},"read":{},"reason":{},"qwen":{},"archived":{}}}"#,
                escape_str(&f.what), escape_str(&f.title), escape_str(&f.url), escape_str(&f.quote), escape_str(&self.date), escape_str(&f.reason), or_null(&f.says), or_null(&f.archived)
            )
        };
        let groups: Vec<String> = GROUPS
            .iter()
            .enumerate()
            .map(|(g, name)| format!(r#"{{"group":{},"name":{},"findings":[{}]}}"#, g + 1, escape_str(name), self.of(g).map(one).collect::<Vec<_>>().join(",")))
            .collect();
        format!(
            r#"{{"searched":{},"date":{},"searches":{},"searches_failed":{},"pages_read":{},"pages_failed":{},"followed":{},"dark_searched":{},"dark":{},"not_checked":{},"groups":[{}]}}"#,
            escape_str(&self.q.who()), escape_str(&self.date), self.searches, self.searches_failed, self.read, self.failed, list(&self.followed), self.q.dark, list(&self.dark), list(&self.unread), groups.join(",")
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_of_a_page_cannot_draw_and_dark_addresses_are_no_links() {
        let f = |group, url: &str| Finding { group, url: url.into(), title: "# A [link](https://x.org) *b*".into(), quote: "a `code` ![p](https://x.org/p.png)\n# no".into(), reason: "r".into(), ..Default::default() };
        let mut d = Dossier { q: Query::parse("janex").unwrap(), findings: vec![f(PROFILES, "https://a.org/x"), f(MENTIONS, "https://a.org/> <b>")], ..Default::default() };
        let md = d.markdown();
        assert!(md.contains("**1.1 A link (https: x.org) b**") && md.contains("<https://a.org/x>") && md.contains("`https://a.org/> <b>`"), "{}", md);
        assert!(md.contains("> `` a `code` ![p](https://x.org/p.png) # no ``"), "{}", md);
        assert!(md.contains("Not searched. In a VM mode") && md.contains("does not mean that nothing is there"));
        d.q.dark = true;
        d.findings = vec![f(DARK, "http://abc.onion/x")];
        d.unread = vec!["http://def.onion/".into()];
        let md = d.markdown();
        assert!(md.contains("`http://abc.onion/x`") && !md.contains("<http://abc") && md.contains("Not checked") && md.contains("- `http://def.onion/`"), "{}", md);
        let v = crate::json::parse(&d.json()).unwrap();
        assert_eq!(v.get("groups").unwrap().as_arr().unwrap().len(), 5);
    }
}
