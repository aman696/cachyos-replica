//! The one word that an onion search engine may get. Everything for the dark web passes `single`, so that nobody there can
//! put a name, an email and a phone number together.

/// Err when `t` is not exactly one email, one username or one phone number. The message never repeats it.
pub fn single(t: &str) -> Result<&str, String> {
    let ok = (3..=100).contains(&t.len()) && (is_email(t) && !t.contains('+') || is_phone(t) || is_handle(t));
    ok.then_some(t).ok_or("Only one email (without +), one username or one phone number at a time goes to the dark web.".into())
}

pub fn is_email(t: &str) -> bool {
    let Some((local, host)) = t.split_once('@') else { return false };
    let label = |l: &str| !l.is_empty() && !l.starts_with('-') && !l.ends_with('-') && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"._%+-".contains(&b);
    (1..=64).contains(&local.len())
        && !local.starts_with(['-', '+'])
        && local.bytes().all(plain)
        && host.split('.').all(label)
        && host.rsplit_once('.').is_some_and(|(_, top)| top.len() >= 2 && top.starts_with(|c: char| c.is_ascii_alphabetic()))
}

pub fn is_phone(t: &str) -> bool {
    let d = t.strip_prefix('+').unwrap_or(t);
    (7..=15).contains(&d.len()) && d.bytes().all(|b| b.is_ascii_digit())
}

/// Not `-x`: a search engine would read it as "without x", a program as an option.
pub fn is_handle(t: &str) -> bool {
    (3..=40).contains(&t.len())
        && t.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        && t.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        && t.bytes().any(|b| b.is_ascii_alphabetic())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_onion_engine_gets_one_token_and_nothing_else() {
        for ok in ["jane@example.com", "jane.doe_1", "_jane", "+919876543210", "9876543210"] {
            assert_eq!(single(ok), Ok(ok));
        }
        let joined = ["Jane Example", "jane example.com", "jane,doe", "jane;doe", "jane/doe", "jane+doe", "jane+9876543210@example.com", "jane@example.com,9876543210", "a@example.com+b@example.org", "jane@example.com@x.org"];
        let odd = ["", "ab", "-jane", "--net", "\"jane\"", "jane\n", " jane", "jane\u{a0}doe", "Jané", "1234567890123456", "98 76543210", "'jane'", "jane@localhost", "jane|doe", "jane:doe"];
        for bad in joined.iter().chain(&odd) {
            assert!(single(bad).is_err_and(|e| !e.contains("jane")), "{:?}", bad);
        }
        assert!(single(&"a".repeat(41)).is_err() && single(&format!("{}@example.com", "a".repeat(90))).is_err());
    }
}
