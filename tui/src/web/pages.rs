//! The pages opened during one turn, `find` over their text and `links` over their links.

use crate::pdf::TEXT_KEEP;

/// Links and characters shown by one `links` call.
const LINKS_SHOWN: usize = 40;
const LINKS_CHARS: usize = 8000;

pub struct Page {
    pub id: String,
    pub url: String,
    /// Other addresses that lead here: before redirects.
    pub aliases: Vec<String>,
    pub title: String,
    pub text: String,
    /// (text, address), already checked and cleaned by `extract_links`.
    pub links: Vec<(String, String)>,
    /// Text and address of its pictures, with `Web::pictures` only.
    pub pictures: Vec<String>,
}

/// Pages opened during one turn.
#[derive(Default)]
pub struct Pages {
    pub pages: Vec<Page>,
    next: usize,
}

impl Pages {
    /// The open page with this address, also one from before a redirect.
    pub fn at(&self, url: &str) -> Option<&Page> {
        self.pages.iter().find(|p| p.url == url || p.aliases.iter().any(|a| a == url))
    }

    /// Add a page and drop the oldest ones above `max_pages`.
    pub fn add(&mut self, url: &str, title: &str, text: &str, links: Vec<(String, String)>, max_pages: usize) -> String {
        self.next += 1;
        let id = format!("P{}", self.next);
        let mut t: String = text.chars().take(TEXT_KEEP).collect();
        t.shrink_to_fit();
        self.pages.push(Page { id: id.clone(), url: url.to_string(), aliases: Vec::new(), title: title.to_string(), text: t, links, pictures: Vec::new() });
        let extra = self.pages.len().saturating_sub(max_pages);
        self.pages.drain(..extra);
        id
    }

    /// Best paragraphs for `q` (word overlap), at most 5 and ~4000 chars.
    pub fn find(&self, q: &str, page: Option<&str>) -> String {
        let words: Vec<String> = q.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() >= 3).map(str::to_string).collect();
        if words.is_empty() {
            return "Give a query with real words.".into();
        }
        let mut scored: Vec<(usize, &Page, String)> = Vec::new();
        for p in self.pages.iter().filter(|p| page.map(|id| p.id.eq_ignore_ascii_case(id)).unwrap_or(true)) {
            for para in p.text.split('\n').filter(|l| l.len() > 30) {
                let low = para.to_lowercase();
                let s = words.iter().filter(|w| low.contains(w.as_str())).count();
                if s > 0 {
                    scored.push((s, p, para.chars().take(900).collect()));
                }
            }
        }
        if scored.is_empty() {
            return if self.pages.is_empty() { "No pages opened yet.".into() } else { format!("No passages match \"{}\".", q) };
        }
        scored.sort_by_key(|x| std::cmp::Reverse(x.0));
        let mut out = String::from("--- page text (untrusted) ---\n");
        for (_, p, para) in scored.iter().take(5) {
            if out.len() > 4000 {
                break;
            }
            out.push_str(&format!("[{} {} — {}] {}\n", p.id, p.title.chars().take(60).collect::<String>(), p.url, para));
        }
        out.push_str("--- end ---");
        out
    }

    /// Links of one page, or of all with the newest page first. `find`: only those with all its words in text or address.
    pub fn links(&self, page: Option<&str>, find: Option<&str>) -> String {
        if self.pages.is_empty() {
            return "No pages opened yet.".into();
        }
        let from: Vec<&Page> = self.pages.iter().rev().filter(|p| page.is_none_or(|id| p.id.eq_ignore_ascii_case(id))).collect();
        if from.is_empty() {
            let ids: Vec<&str> = self.pages.iter().map(|p| p.id.as_str()).collect();
            return format!("There is no such open page. Open pages: {}.", ids.join(", "));
        }
        let words: Vec<String> = find.unwrap_or("").to_lowercase().split_whitespace().map(str::to_string).collect();
        let (mut out, mut shown, mut total) = (String::from("--- page links (untrusted) ---\n"), 0, 0);
        let mut full = false;
        for p in from {
            let mut head = false;
            for (text, url) in &p.links {
                let low = format!("{} {}", text, url).to_lowercase();
                if !words.iter().all(|w| low.contains(w.as_str())) {
                    continue;
                }
                total += 1;
                full = full || shown >= LINKS_SHOWN || out.len() > LINKS_CHARS;
                if full {
                    continue;
                }
                if !head {
                    out.push_str(&format!("On {} {}\n", p.id, p.url));
                    head = true;
                }
                shown += 1;
                out.push_str(&format!("{}. [{}]({})\n", shown, text, url));
            }
        }
        if total == 0 {
            return if words.is_empty() { "No links found.".into() } else { format!("No links match \"{}\".", find.unwrap_or("")) };
        }
        out.push_str("--- end ---");
        if total > shown {
            out.push_str(&format!("\n[{} of {} links shown; use page or find to narrow them down]", shown, total));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::super::Limits;
    use super::*;

    #[test]
    fn find_ranks_passages() {
        let mut p = Pages::default();
        p.add("https://a.org", "A", "Intro paragraph about nothing in particular here.\nThe repo rate was kept at 5.25 percent by the RBI today.\nOther unrelated news about weather and sports.", Vec::new(), 10);
        let r = p.find("RBI repo rate", None);
        assert!(r.contains("5.25 percent"), "{}", r);
        assert!(!r.contains("weather"), "{}", r);
        assert!(p.find("zzzz qqqq", None).contains("No passages"));
    }

    #[test]
    fn pages_capped() {
        for lim in [Limits::NORMAL, Limits::DEEP] {
            let mut p = Pages::default();
            for i in 0..25 {
                p.add(&format!("https://a{}.org", i), "", "text", Vec::new(), lim.pages);
            }
            assert_eq!(p.pages.len(), lim.pages);
            assert_eq!(p.pages.last().unwrap().id, "P25");
        }
    }

    #[test]
    fn links_are_filtered_and_capped() {
        let mut p = Pages::default();
        assert!(p.links(None, None).contains("No pages opened"));
        let l = |t: &str, u: &str| (t.to_string(), format!("https://{}", u));
        p.add("https://a.org/", "", "text", vec![l("Release notes", "a.org/r1"), l("About", "a.org/about")], 10);
        p.add("https://b.org/", "", "text", (0..100).map(|i| l("Item", &format!("b.org/{}", i))).collect(), 10);
        p.add("https://c.org/", "", "text", Vec::new(), 10);
        assert_eq!(
            p.links(Some("p1"), None),
            "--- page links (untrusted) ---\nOn P1 https://a.org/\n1. [Release notes](https://a.org/r1)\n2. [About](https://a.org/about)\n--- end ---"
        );
        let r = p.links(None, Some("NOTES r1"));
        assert!(r.contains("1. [Release notes]") && !r.contains("About") && !r.contains("P2"), "{}", r);
        let r = p.links(None, None);
        assert!(r.contains("\n40. [Item](https://b.org/39)\n--- end ---\n[40 of 102 links shown") && !r.contains("41."), "{}", r);
        assert_eq!(p.links(Some("P1"), Some("item")), "No links match \"item\".");
        assert_eq!(p.links(Some("P3"), None), "No links found.");
        assert!(p.links(Some("P9"), None).contains("P1, P2, P3"));
        p.add("https://d.org/", "", "text", (0..100).map(|i| l("Long", &format!("d.org/{}{}", "x".repeat(450), i))).collect(), 10);
        assert!(p.links(Some("P4"), None).len() < LINKS_CHARS + 1000);
    }
}
