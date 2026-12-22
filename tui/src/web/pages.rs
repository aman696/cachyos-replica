//! The pages opened during one turn, and `find` over their text.

const TEXT_KEEP: usize = 200_000;

pub struct Page {
    pub id: String,
    pub url: String,
    pub title: String,
    pub text: String,
}

/// Pages opened during one turn.
#[derive(Default)]
pub struct Pages {
    pub pages: Vec<Page>,
    next: usize,
}

impl Pages {
    /// Add a page and drop the oldest ones above `max_pages`.
    pub fn add(&mut self, url: &str, title: &str, text: &str, max_pages: usize) -> String {
        self.next += 1;
        let id = format!("P{}", self.next);
        let mut t: String = text.chars().take(TEXT_KEEP).collect();
        t.shrink_to_fit();
        self.pages.push(Page { id: id.clone(), url: url.to_string(), title: title.to_string(), text: t });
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
}

#[cfg(test)]
mod tests {
    use super::super::Limits;
    use super::*;

    #[test]
    fn find_ranks_passages() {
        let mut p = Pages::default();
        p.add("https://a.org", "A", "Intro paragraph about nothing in particular here.\nThe repo rate was kept at 5.25 percent by the RBI today.\nOther unrelated news about weather and sports.", 10);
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
                p.add(&format!("https://a{}.org", i), "", "text", lim.pages);
            }
            assert_eq!(p.pages.len(), lim.pages);
            assert_eq!(p.pages.last().unwrap().id, "P25");
        }
    }
}
