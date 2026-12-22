//! Finds passwords, keys and tokens in text, so that they are never written to disk.

/// `s` without the lines that look like passwords or keys, and how many there were.
pub(super) fn redact(s: &str) -> (String, usize) {
    let mut n = 0;
    let lines: Vec<&str> = s
        .lines()
        .map(|l| {
            if secret_like(l) {
                n += 1;
                "[removed: looked like a password or key]"
            } else {
                l
            }
        })
        .collect();
    (lines.join("\n"), n)
}

/// Passwords, keys and tokens, by their usual shape. Rather too strict than too loose.
pub(super) fn secret_like(line: &str) -> bool {
    let low = line.to_lowercase();
    let named = ["password", "passwd", "passphrase", "passcode", "api key", "api_key", "apikey", "api-key", "secret key", "secret_key", "access token", "access_token", "auth token"]
        .iter()
        .any(|k| {
            low.match_indices(k).any(|(i, _)| {
                let after = low[i + k.len()..].trim_start_matches(['"', '\'', ' ']);
                after.starts_with([':', '=']) || after.starts_with("is ")
            })
        });
    let known = low.contains("private key-----") || line.split(|c: char| !(c.is_ascii_alphanumeric() || "-_".contains(c))).any(|w| {
        let prefix = ["sk-", "ghp_", "gho_", "github_pat_", "AKIA", "xoxb-", "xoxp-", "hf_", "AIza"].iter().any(|p| w.starts_with(p));
        let count = |f: fn(&char) -> bool| w.chars().filter(f).count();
        let random = w.len() >= 24
            && !w.contains(['-', '_'])
            && count(char::is_ascii_digit) >= 3
            && count(char::is_ascii_uppercase) >= 3
            && count(char::is_ascii_lowercase) >= 3;
        (prefix && w.len() >= 16) || random
    });
    named || known
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;

    #[test]
    fn secrets_are_not_kept() {
        let m = mem("secret");
        for s in ["wifi password: hunter2", "My password is hunter2", "API_KEY=abc", "key ghp_abcdefghij0123456789", "-----BEGIN OPENSSH PRIVATE KEY-----", "use aB3dE5gH7jK9mN1pQ3sT5vW7"] {
            assert!(m.remember("s", s).is_err(), "{}", s);
        }
        m.remember("ok", "Commit 955de72ab01234567890abcdef0123456789abcd fixed the timer; token counts are shown.").unwrap();
        m.save_turn("my password is hunter2\nset up wifi", "Done.", &["$ nmcli password=hunter2".into()]).unwrap();
        let text = std::fs::read_to_string(&files(m.root.join("chats"))[0]).unwrap();
        assert!(!text.contains("hunter2") && text.contains("set up wifi"), "{}", text);
    }
}
