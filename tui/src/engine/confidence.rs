//! How sure the model was of the words of its answer, from the log probabilities that the server sends on request.

use super::parse::ThinkSplitter;

const WINDOW: usize = 16;
const TAIL: usize = 32;
/// Below these means the model was guessing. Set with care: a sure but wrong answer stays above them.
const LOW_WINDOW: f64 = -1.15;
const LOW_TAIL: f64 = -0.90;

/// Mean log probabilities of the answer (thinking left out); 0 is certain.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Confidence {
    /// The lowest mean of any 16 tokens in a row.
    pub min_window: f64,
    /// The mean of the last 32 tokens.
    pub tail: f64,
}

impl Confidence {
    pub fn low_confidence(&self) -> bool {
        self.min_window < LOW_WINDOW || self.tail < LOW_TAIL
    }
}

/// Counts along while the reply streams; keeps only the last tokens.
#[derive(Default)]
pub(super) struct Meter {
    /// The last tokens, as a ring.
    last: [f64; TAIL],
    count: usize,
    lowest: Option<f64>,
    think: ThinkSplitter,
    /// Tokens that may turn out to be part of a think tag.
    held: Vec<f64>,
}

impl Meter {
    /// One token of the answer channel. Inline `<think>` text does not count.
    pub(super) fn token(&mut self, text: &str, logprob: f64) {
        let (tags, stray) = (self.think.tags, self.think.stray);
        self.think.push(text);
        if self.think.stray != stray {
            // only the closing tag came: all before it was thinking
            *self = Meter { think: std::mem::take(&mut self.think), ..Meter::default() };
        } else if self.think.in_think || self.think.tags != tags {
            self.held.clear();
        } else {
            self.held.push(logprob);
            if !self.think.is_waiting() || self.held.len() > WINDOW {
                for lp in std::mem::take(&mut self.held) {
                    self.add(lp);
                }
            }
        }
    }

    fn add(&mut self, logprob: f64) {
        self.last[self.count % TAIL] = logprob;
        self.count += 1;
        if self.count >= WINDOW {
            let mean = self.mean(WINDOW);
            self.lowest = Some(self.lowest.map_or(mean, |l| l.min(mean)));
        }
    }

    /// The mean of the last `n` tokens, or of all if there are fewer.
    fn mean(&self, n: usize) -> f64 {
        let n = n.min(self.count);
        (1..=n).map(|back| self.last[(self.count - back) % TAIL]).sum::<f64>() / n as f64
    }

    pub(super) fn finish(mut self) -> Option<Confidence> {
        // an open "<" at the end was no tag
        for lp in std::mem::take(&mut self.held) {
            self.add(lp);
        }
        (self.count > 0).then(|| Confidence { min_window: self.lowest.unwrap_or_else(|| self.mean(WINDOW)), tail: self.mean(TAIL) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(tokens: &[(&str, f64)]) -> Option<Confidence> {
        let mut m = Meter::default();
        tokens.iter().for_each(|(t, lp)| m.token(t, *lp));
        m.finish()
    }

    fn close(c: Option<Confidence>, min_window: f64, tail: f64) {
        let c = c.expect("a value");
        assert!((c.min_window - min_window).abs() < 1e-9 && (c.tail - tail).abs() < 1e-9, "{:?}", c);
    }

    #[test]
    fn short_answers_use_the_mean_of_all() {
        assert_eq!(of(&[]), None);
        close(of(&[("4", -0.5)]), -0.5, -0.5);
        close(of(&[("a", -1.0); 15]), -1.0, -1.0);
        close(of(&[("4", -0.2), ("2", -0.4)]), -0.3, -0.3);
    }

    #[test]
    fn the_worst_window_is_found_anywhere() {
        let mut t = vec![("a", 0.0); 100];
        t[37..53].iter_mut().for_each(|x| x.1 = -2.0);
        close(of(&t), -2.0, 0.0);
        // half of a bad stretch at the very end
        let mut t = vec![("a", 0.0); 100];
        t[92..].iter_mut().for_each(|x| x.1 = -2.0);
        close(of(&t), -1.0, -0.5);
        // exactly one window
        let mut t = vec![("a", 0.0); 16];
        t[0].1 = -1.6;
        close(of(&t), -0.1, -0.1);
    }

    #[test]
    fn low_is_below_either_limit() {
        let low = |min_window, tail| Confidence { min_window, tail }.low_confidence();
        assert!(!low(-1.15, -0.90));
        assert!(low(-1.16, 0.0));
        assert!(low(0.0, -0.91));
        assert!(!low(-0.68, -0.36), "the lowest values of right answers that were measured");
    }

    #[test]
    fn inline_thinking_does_not_count() {
        close(of(&[("<think>", -9.0), ("hm", -9.0), ("</think>", -9.0), ("4", -0.5)]), -0.5, -0.5);
        close(of(&[("<", -9.0), ("think", -9.0), (">", -9.0), ("hm", -9.0), ("</", -9.0), ("think>", -9.0), ("4", -0.5)]), -0.5, -0.5);
        // the opening tag was in the prompt
        close(of(&[("hm", -9.0), ("</think>", -9.0), ("4", -0.5)]), -0.5, -0.5);
        assert_eq!(of(&[("<think>", -9.0), ("hm", -9.0)]), None);
    }

    #[test]
    fn a_smaller_sign_is_no_tag() {
        close(of(&[("a", -0.1), (" <", -0.3), (" b", -0.2)]), -0.2, -0.2);
        close(of(&[("a", -0.1), (" <", -0.3)]), -0.2, -0.2);
    }
}
