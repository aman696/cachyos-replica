//! Word search: whole words by their stem, ranked with BM25, so that a rare word counts more than a common one.

use std::collections::HashMap;

const K1: f64 = 1.2;
const B: f64 = 0.75;

/// One text to search in. Words of its title count twice.
pub(super) struct Doc {
    counts: HashMap<String, f64>,
    len: f64,
}

impl Doc {
    pub(super) fn new(title: &str, body: &str) -> Doc {
        let mut d = Doc { counts: HashMap::new(), len: 0.0 };
        for (text, weight) in [(title, 2.0), (body, 1.0)] {
            for w in words(text) {
                *d.counts.entry(stem(&w)).or_default() += weight;
                d.len += weight;
            }
        }
        d
    }

    /// How often is it there? At the start of a longer word (stm32 in stm32f411) it counts half. `inside`: anywhere in one.
    fn count(&self, stem: &str, inside: bool) -> f64 {
        let whole = self.counts.get(stem).copied().unwrap_or(0.0);
        if stem.chars().count() < 4 {
            return whole; // "pin" is in "opinion", and "pink" begins with it
        }
        let longer = self.counts.iter().filter(|(w, _)| w.len() > stem.len() && if inside { w.contains(stem) } else { w.starts_with(stem) });
        whole + longer.map(|(_, n)| n / 2.0).sum::<f64>()
    }

    pub(super) fn has(&self, stem: &str) -> bool {
        self.counts.contains_key(stem)
    }

    /// Different words that carry a meaning.
    pub(super) fn stems(&self) -> Vec<&String> {
        self.counts.keys().filter(|w| !is_filler(w)).collect()
    }
}

/// A score for each text, 0 if no word is in it, and how many of the words were found in it.
pub(super) fn scores(query: &[String], docs: &[Doc]) -> Vec<(f64, usize)> {
    let mean = (docs.iter().map(|d| d.len).sum::<f64>() / docs.len().max(1) as f64).max(1.0);
    let mut out = vec![(0.0, 0); docs.len()];
    for q in query {
        // "snake" is also looked for in "snakegame", but only if it stands nowhere by itself: else "port" finds "important"
        let inside = !docs.iter().any(|d| d.has(q));
        let found: Vec<f64> = docs.iter().map(|d| d.count(q, inside)).collect();
        let n = found.iter().filter(|c| **c > 0.0).count() as f64;
        let rare = (1.0 + (docs.len() as f64 - n + 0.5) / (n + 0.5)).ln();
        for ((d, c), o) in docs.iter().zip(&found).zip(&mut out) {
            if *c > 0.0 {
                o.0 += rare * c * (K1 + 1.0) / (c + K1 * (1.0 - B + B * d.len / mean));
                o.1 += 1;
            }
        }
    }
    out
}

pub(super) fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase)
}

fn is_filler(w: &str) -> bool {
    const FILLER: &str = " the and for you your our that this what when where which who how why did does was were are have has had with about from \
        into then than them they she him her his its last week month year day today yesterday time earlier before remember recall chat chats \
        talk talked said say tell told made make get got can could would should please any some all we me my is it in on of to do so an at be or if \
        as by no not but there here just also ";
    w.chars().count() < 2 || FILLER.contains(&format!(" {} ", w))
}

/// A question can hold a whole pasted log: so many different words are enough.
const SEARCH_MAX: usize = 50;

/// The stems worth searching for.
pub(super) fn search_words(q: &str) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for w in words(q).filter(|w| !is_filler(w)).map(|w| stem(&w)) {
        if !v.contains(&w) {
            v.push(w);
            if v.len() == SEARCH_MAX {
                break;
            }
        }
    }
    v
}

fn vowel(c: char) -> bool {
    matches!(c, 'a' | 'e' | 'i' | 'o' | 'u' | 'y')
}

/// The common part of an English word's forms: run, runs, running, runner. A small part of Porter's rules; it only has to
/// give the same for the search word and the text. Names with digits (stm32, i2c) and other alphabets stay as they are.
pub(super) fn stem(word: &str) -> String {
    let mut w = word.to_string();
    if w.len() < 4 || !w.bytes().all(|b| b.is_ascii_lowercase()) {
        return w;
    }
    if w.len() > 4 && (w.ends_with("ies") || w.ends_with("ied")) {
        w.truncate(w.len() - 3);
        w.push('y');
        return w;
    }
    if ["xes", "ches", "shes", "sses"].iter().any(|e| w.ends_with(e)) {
        w.truncate(w.len() - 2);
    } else if w.ends_with('s') && !["ss", "us", "is"].iter().any(|e| w.ends_with(e)) {
        w.pop();
    }
    let cut = ["ing", "ed", "er"].iter().find_map(|e| w.strip_suffix(e)).filter(|r| r.len() >= 3 && r.contains(vowel) && !w.ends_with("eed"));
    if let Some(rest) = cut.map(str::to_string) {
        let c: Vec<char> = rest.chars().collect();
        let n = c.len();
        w = rest;
        if c[n - 1] == c[n - 2] && !vowel(c[n - 1]) && !matches!(c[n - 1], 'l' | 's' | 'z') {
            if n > 3 {
                w.pop(); // runn
            }
        } else if n == 3 && !vowel(c[0]) && vowel(c[1]) && !vowel(c[2]) && !matches!(c[2], 'w' | 'x') {
            w.push('e'); // typ, mak
        }
    }
    if w.len() > 4 && w.ends_with('e') {
        w.pop(); // measure, measuring
    }
    w
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forms_of_a_word_have_one_stem() {
        for forms in [
            "run runs running runner", "type types typing typed", "test tests testing tested tester", "fix fixes fixing fixed", "measure measures measuring measured",
            "battery batteries", "try tries tried trying", "cache caches caching cached", "make makes making maker", "debug debugging debugged", "search searches searching",
            "compute computer computers computing", "add adds adding added", "install installs installing installed", "size sizes sized",
        ] {
            let all: Vec<String> = forms.split(' ').map(stem).collect();
            assert!(all.iter().all(|s| *s == all[0]), "{:?}", all);
        }
        for w in ["stm32", "i2c", "tps54331", "bus", "analysis", "string", "speed", "größer", "日本語", "s", ""] {
            assert_eq!(stem(w), w);
        }
        assert_ne!(stem("note"), stem("not"));
    }

    #[test]
    fn rare_words_and_whole_words_count_more() {
        let docs: Vec<Doc> = ["the build has an error, error, error", "in my opinion it keeps spinning", "the STM32 build", "pin 17 drives the motor", "snakegame", "an error in the login", "error 404"].iter().map(|t| Doc::new("", t)).collect();
        let best = |q: &str| {
            let s = scores(&search_words(q), &docs);
            let top = (0..docs.len()).max_by(|a, b| s[*a].0.total_cmp(&s[*b].0)).unwrap();
            (top, s.iter().filter(|x| x.0 > 0.0).count())
        };
        assert_eq!(best("STM32 error build").0, 2);
        assert_eq!(best("pin"), (3, 1), "not opinion or spinning");
        assert_eq!(best("snake"), (4, 1), "inside a word if it stands nowhere else");
        assert_eq!(best("pins"), (3, 1));
        // the longer name still counts if the short one stands alone somewhere, too; inside a word it does not
        let docs: Vec<Doc> = ["the STM32 board", "flash the STM32F411", "an important report", "port 80"].iter().map(|t| Doc::new("", t)).collect();
        let hits = |q: &str| scores(&search_words(q), &docs).iter().map(|s| s.0 > 0.0).collect::<Vec<_>>();
        assert_eq!(hits("stm32"), [true, true, false, false]);
        assert_eq!(hits("port"), [false, false, false, true]);
        assert!(scores(&search_words("x"), &[]).is_empty());
    }
}
