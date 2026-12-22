//! File names and text for the `glob` and `grep` tools, with std only.

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// Folders that are never searched.
pub const SKIP: [&str; 4] = [".git", "target", "node_modules", "__pycache__"];
pub const GLOB_MAX: usize = 200;
pub const GREP_MAX: usize = 200;
/// Files and folders looked at before giving up.
const WALK_MAX: usize = 300_000;
const LINE_MAX: usize = 300;
const OUT_MAX: usize = 29_000;

/// `*`, `?`, `[a-z]`, `[!a-z]`, `{a,b}` and `**`. A pattern without a slash is for the file name, in any folder.
pub fn matches(pattern: &str, path: &str) -> bool {
    let mut all = Vec::new();
    braces(pattern, &mut all);
    let names: Vec<Vec<char>> = path.split('/').filter(|s| !s.is_empty()).map(|s| s.chars().collect()).collect();
    all.iter().any(|p| {
        let mut parts: Vec<Vec<char>> = p.split('/').filter(|s| !matches!(*s, "" | ".")).map(|s| s.chars().collect()).collect();
        if !p.contains('/') {
            parts.insert(0, vec!['*', '*']);
        }
        // reach[j]: the parts so far match the first j names
        let mut reach = vec![false; names.len() + 1];
        reach[0] = true;
        for part in &parts {
            let mut next = vec![false; names.len() + 1];
            for j in 0..=names.len() {
                next[j] = if part == &['*', '*'] { reach[j] || (j > 0 && next[j - 1]) } else { j > 0 && reach[j - 1] && name_matches(part, &names[j - 1]) };
            }
            reach = next;
        }
        reach[names.len()]
    })
}

/// `{a,b}` written out; at most 64 patterns.
fn braces(p: &str, out: &mut Vec<String>) {
    let found = p.rfind('{').and_then(|i| Some((i, i + p[i..].find('}')?)));
    match found {
        Some((i, j)) if out.len() < 64 => p[i + 1..j].split(',').for_each(|x| braces(&format!("{}{}{}", &p[..i], x, &p[j + 1..]), out)),
        _ => out.push(p.to_string()),
    }
}

fn name_matches(p: &[char], s: &[char]) -> bool {
    let (mut i, mut j, mut star) = (0, 0, None);
    while j < s.len() {
        if p.get(i) == Some(&'*') {
            star = Some((i, j));
            i += 1;
        } else if let Some(n) = one(&p[i..], s[j]) {
            i += n;
            j += 1;
        } else if let Some((si, sj)) = star {
            star = Some((si, sj + 1));
            (i, j) = (si + 1, sj + 1);
        } else {
            return false;
        }
    }
    p[i..].iter().all(|c| *c == '*')
}

/// How much of the pattern this character uses up; None: no match.
fn one(p: &[char], c: char) -> Option<usize> {
    let end = p.iter().skip(2).position(|x| *x == ']').map(|i| i + 2);
    match (p.first()?, end) {
        ('?', _) => Some(1),
        ('[', Some(end)) => {
            let not = matches!(p[1], '!' | '^');
            let set = &p[1 + not as usize..end];
            let range = set.windows(3).any(|w| w[1] == '-' && w[0] <= c && c <= w[2]);
            ((range || set.contains(&c)) != not).then_some(end + 1)
        }
        (x, _) => (*x == c).then_some(1),
    }
}

/// All files below `base`, links not followed, sorted. The bool: not everything was looked at.
fn walk(base: &Path, cancel: &AtomicBool) -> Result<(Vec<PathBuf>, bool), String> {
    let (mut files, mut dirs, mut seen) = (Vec::new(), vec![base.to_path_buf()], 0);
    while let Some(d) = dirs.pop() {
        for e in fs::read_dir(d).into_iter().flatten().flatten() {
            seen += 1;
            if cancel.load(Ordering::SeqCst) {
                return Err("stopped by user".into());
            }
            match e.file_type() {
                Ok(t) if t.is_dir() => {
                    if !SKIP.iter().any(|s| e.file_name() == *s) {
                        dirs.push(e.path());
                    }
                }
                Ok(_) => files.push(e.path()),
                Err(_) => {}
            }
        }
        if seen > WALK_MAX {
            files.sort();
            return Ok((files, true));
        }
    }
    files.sort();
    Ok((files, false))
}

/// `shown` is how the model named `base` ("" = the working folder); results start with it.
fn name(f: &Path, base: &Path, shown: &str) -> String {
    let rel = f.strip_prefix(base).unwrap_or(f);
    if rel.as_os_str().is_empty() { shown.to_string() } else { Path::new(shown).join(rel).to_string_lossy().into_owned() }
}

const TOO_MANY: &str = "[not every folder was searched: too many files. Give a \"path\"]\n";

pub fn glob(base: &Path, shown: &str, pattern: &str, cancel: &AtomicBool) -> Result<String, String> {
    if !base.is_dir() {
        return Err(format!("{} is not a folder", base.display()));
    }
    let (files, cut) = walk(base, cancel)?;
    let hits: Vec<String> = files.iter().filter(|f| matches(pattern, &name(f, base, ""))).map(|f| name(f, base, shown)).collect();
    let mut out: String = hits.iter().take(GLOB_MAX).map(|h| format!("{}\n", h)).collect();
    if hits.is_empty() {
        out = "No files match.\n".into();
    } else if hits.len() > GLOB_MAX {
        out.push_str(&format!("[{} more; use a narrower pattern]\n", hits.len() - GLOB_MAX));
    }
    Ok(out + if cut { TOO_MANY } else { "" })
}

/// Without ripgrep: plain text, not a regular expression.
pub fn grep(base: &Path, shown: &str, text: &str, filter: Option<&str>, ignore_case: bool, cancel: &AtomicBool) -> Result<String, String> {
    let low = |s: &str| if ignore_case { s.to_lowercase() } else { s.to_string() };
    let text = low(text);
    let (files, cut) = if base.is_dir() { walk(base, cancel)? } else { (vec![base.to_path_buf()], false) };
    let (mut out, mut n) = (String::from("[ripgrep is not installed: searched for the pattern as plain text]\n"), 0);
    'all: for f in files {
        if cancel.load(Ordering::SeqCst) {
            return Err("stopped by user".into());
        }
        let rel = name(&f, base, "");
        if !f.is_file() || filter.is_some_and(|g| !rel.is_empty() && !matches(g, &rel)) {
            continue;
        }
        let Ok(h) = fs::File::open(&f) else { continue };
        for (i, l) in BufReader::new(h).split(b'\n').map_while(Result::ok).enumerate() {
            if cancel.load(Ordering::SeqCst) {
                return Err("stopped by user".into());
            }
            if l.contains(&0) {
                break; // not a text file
            }
            let l = String::from_utf8_lossy(&l);
            if low(&l).contains(&text) {
                n += 1;
                if n > GREP_MAX || out.len() > OUT_MAX {
                    out.push_str("[more matches; narrow the search]\n");
                    break 'all;
                }
                out.push_str(&format!("{}:{}:{}\n", name(&f, base, shown), i + 1, l.chars().take(LINE_MAX).collect::<String>()));
            }
        }
    }
    if n == 0 {
        out.push_str("No matches.\n");
    }
    Ok(out + if cut { TOO_MANY } else { "" })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn patterns() {
        for (p, path, want) in [
            ("*.rs", "src/ui/app.rs", true),
            ("*.rs", "src/app.rst", false),
            ("src/*.rs", "src/a.rs", true),
            ("src/*.rs", "src/ui/a.rs", false),
            ("src/**/*.rs", "src/a.rs", true),
            ("src/**/*.rs", "src/x/y/a.rs", true),
            ("**/test_*", "a/b/test_x.py", true),
            ("**", "a/b", true),
            ("./src/?.rs", "src/a.rs", true),
            ("*.{ts,tsx}", "x/a.tsx", true),
            ("*.{ts,tsx}", "x/a.js", false),
            ("[a-c]x[!0-9]", "bxz", true),
            ("[a-c]x[!0-9]", "bx1", false),
            ("a[", "a[", true),
            ("é*", "éa", true),
        ] {
            assert_eq!(matches(p, path), want, "{} {}", p, path);
        }
        let t = std::time::Instant::now();
        assert!(!matches(&"*a".repeat(30), &"a".repeat(29)));
        assert!(!matches(&format!("{}b", "**/a/".repeat(12)), &"a/".repeat(40)));
        assert!(t.elapsed().as_millis() < 500);
    }

    #[test]
    fn grep_without_rg_finds_plain_text() {
        let d = std::env::temp_dir().join(format!("kestrel-files-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("target")).unwrap();
        fs::write(d.join("a.rs"), "x\nHello (there\n").unwrap();
        fs::write(d.join("b.txt"), "hello (there\n").unwrap();
        fs::write(d.join("target/c.rs"), "hello (there\n").unwrap();
        fs::write(d.join("bin"), b"\0hello (there\n").unwrap();
        let no = AtomicBool::new(false);
        let g = |f, i| grep(&d, "", "hello (there", f, i, &no).unwrap();
        assert!(g(None, false).contains("b.txt:1:hello (there") && !g(None, false).contains("a.rs") && !g(None, true).contains("target"));
        assert!(g(Some("*.rs"), true).contains("a.rs:2:Hello (there") && !g(Some("*.rs"), true).contains("b.txt"));
        assert!(!g(None, true).contains("bin:"));
        assert!(grep(&d.join("b.txt"), "b.txt", "hello", None, false, &no).unwrap().contains("b.txt:1:"), "one file");
        assert!(grep(&d.join("b.txt"), "b.txt", "hello", None, false, &AtomicBool::new(true)).is_err(), "Esc stops it");
        fs::write(d.join("empty"), "").unwrap();
        assert!(grep(&d.join("empty"), "empty", "x", None, false, &AtomicBool::new(true)).is_err(), "also between files without a line");
        assert!(grep(&d, "", "zzz", None, false, &no).unwrap().contains("No matches"));
    }
}
