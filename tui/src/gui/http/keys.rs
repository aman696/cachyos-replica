//! The session key and the one-time codes that the page swaps for it.

use std::io::Read;
use std::time::{Duration, Instant};

/// 32 random bytes as hex.
pub fn random() -> std::io::Result<String> {
    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Takes the same time wherever the first difference is. The length is no secret.
pub fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |d, (x, y)| std::hint::black_box(d | (x ^ y))) == 0
}

/// Codes that nobody used yet. A wrong try costs nothing: 256 bits cannot be guessed in 2 minutes.
pub struct Codes {
    valid: Duration,
    open: Vec<(String, Instant)>,
}

impl Codes {
    pub fn new(valid: Duration) -> Self {
        Codes { valid, open: Vec::new() }
    }

    pub fn create(&mut self, now: Instant) -> std::io::Result<String> {
        let code = random()?;
        self.forget_old(now);
        if self.open.len() >= 8 {
            self.open.remove(0);
        }
        self.open.push((code.clone(), now));
        Ok(code)
    }

    /// True once for each code.
    pub fn redeem(&mut self, code: &str, now: Instant) -> bool {
        self.forget_old(now);
        let before = self.open.len();
        self.open.retain(|(c, _)| !same(c, code));
        self.open.len() < before
    }

    fn forget_old(&mut self, now: Instant) {
        let valid = self.valid;
        self.open.retain(|(_, made)| now.saturating_duration_since(*made) < valid);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_long_and_different() {
        let (a, b) = (random().unwrap(), random().unwrap());
        assert_eq!(a.len(), 64);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    #[test]
    fn compares_whole_strings() {
        assert!(same("abc", "abc"));
        for wrong in ["", "ab", "abd", "xbc", "abcd"] {
            assert!(!same("abc", wrong), "{wrong}");
        }
    }

    #[test]
    fn a_code_works_once_and_for_two_minutes() {
        let mut codes = Codes::new(Duration::from_secs(120));
        let start = Instant::now();
        let (a, b) = (codes.create(start).unwrap(), codes.create(start).unwrap());
        for _ in 0..100 {
            assert!(!codes.redeem("wrong", start));
        }
        assert!(!codes.redeem("", start));
        assert!(codes.redeem(&a, start + Duration::from_secs(119)));
        assert!(!codes.redeem(&a, start + Duration::from_secs(119)));
        assert!(!codes.redeem(&b, start + Duration::from_secs(120)));
    }

    #[test]
    fn keeps_only_the_newest_codes() {
        let mut codes = Codes::new(Duration::from_secs(120));
        let now = Instant::now();
        let all: Vec<_> = (0..9).map(|_| codes.create(now).unwrap()).collect();
        assert!(!codes.redeem(&all[0], now));
        assert!(codes.redeem(&all[1], now) && codes.redeem(&all[8], now));
    }
}
