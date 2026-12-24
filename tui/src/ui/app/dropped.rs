//! Files dropped on the terminal. It types their paths like a paste, each in its own way: as they are, in quotes, with
//! backslashes, or as `file://` addresses.

use std::path::{Path, PathBuf};

/// Longer text is no drop.
const LONGEST: usize = 20_000;

/// The files and folders, if `text` is nothing but paths of things that are there, at least one of them a file.
pub(super) fn paths(text: &str) -> Option<Vec<PathBuf>> {
    let text = text.trim();
    if text.len() > LONGEST || !(text.starts_with(['/', '\'', '"', '\\']) || text.starts_with("file:")) {
        return None;
    }
    // a name can have spaces that nobody marked, so the whole comes first
    let lines = || text.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
    [Some(vec![text.to_string()]), Some(lines()), words(text)].into_iter().flatten().find_map(|all| {
        let found: Vec<PathBuf> = all.iter().map(|p| there(p)).collect::<Option<_>>()?;
        found.iter().any(|p| p.is_file()).then_some(found)
    })
}

fn there(p: &str) -> Option<PathBuf> {
    let path = match p.strip_prefix("file://") {
        Some(rest) => decoded(rest.strip_prefix("localhost").unwrap_or(rest))?,
        None => p.to_string(),
    };
    // a name with a " cannot be written behind an @
    (path.starts_with('/') && !path.contains(['"', '\n']) && Path::new(&path).exists()).then(|| path.into())
}

/// `%20` and the like.
fn decoded(s: &str) -> Option<String> {
    let (b, mut out, mut i) = (s.as_bytes(), Vec::new(), 0);
    while i < b.len() {
        if b[i] == b'%' {
            let hex = b.get(i + 1..i + 3).filter(|h| h.iter().all(u8::is_ascii_hexdigit))?;
            out.push(u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The words of a line as a shell reads them. None: a quote is not closed.
fn words(s: &str) -> Option<Vec<String>> {
    let (mut out, mut word, mut quote) = (Vec::new(), None::<String>, None);
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (None, c) if c.is_whitespace() => out.extend(word.take()),
            (None, '\'' | '"') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (Some(q), c) if c == q => quote = None,
            (None | Some('"'), '\\') => word.get_or_insert_default().push(chars.next()?),
            (_, c) => word.get_or_insert_default().push(c),
        }
    }
    out.extend(word);
    quote.is_none().then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_ways_of_terminals_are_understood() {
        let d = std::env::temp_dir().join(format!("kestrel-drop-{}", std::process::id()));
        std::fs::create_dir_all(d.join("folder")).unwrap();
        let (a, b, c) = (d.join("a.pdf"), d.join("my é scan.png"), d.join("it's.txt"));
        [&a, &b, &c].iter().for_each(|f| std::fs::write(f, "x").unwrap());
        let d_ = d.display();
        for (text, want) in [
            (format!("{d_}/a.pdf"), vec![&a]),
            (format!("{d_}/my é scan.png "), vec![&b]),
            (format!("'{d_}/my é scan.png' '{d_}/a.pdf' "), vec![&b, &a]),
            (format!("\"{d_}/my é scan.png\""), vec![&b]),
            (format!("{d_}/my\\ é\\ scan.png {d_}/a.pdf"), vec![&b, &a]),
            (format!("'{d_}/it'\\''s.txt'"), vec![&c]),
            (format!("file://{d_}/my%20%C3%A9%20scan.png\nfile://localhost{d_}/a.pdf\n"), vec![&b, &a]),
            (format!("{d_}/a.pdf\n{d_}/my é scan.png"), vec![&a, &b]),
            (format!("{d_}/a.pdf {d_}/folder"), vec![&a, &d.join("folder")]),
        ] {
            assert_eq!(paths(&text), Some(want.into_iter().cloned().collect()), "{}", text);
        }
        for no in [
            format!("{d_}/folder"), format!("{d_}/none.pdf"), format!("{d_}/a.pdf: not found"), format!("see {d_}/a.pdf"), format!("'{d_}/a.pdf"),
            format!("file://{d_}/a%2.pdf"), format!("file://other{d_}/a.pdf"), "a.pdf".into(), "".into(), "'".into(), "\\".into(), format!("{d_}/a.pdf {}", "x".repeat(LONGEST)),
        ] {
            assert_eq!(paths(&no), None, "{}", no.chars().take(200).collect::<String>());
        }
        std::fs::remove_dir_all(d).unwrap();
    }
}
