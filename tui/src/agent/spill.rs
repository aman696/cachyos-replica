//! Long output of `bash` and `grep`: Qwen gets a part of it, and the whole in a file that it can search and read in parts.
//! The files lie in ~/.cache/kestrel/output/PID, for the user only, until kestrel ends. Beside them are the pictures of
//! `crop_image`, until the chat is cleared.

use super::{Agent, OUT_CAP};
use std::fs::{self, DirBuilder, OpenOptions};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// Output up to this many bytes is shown whole.
pub(super) const SHOW: usize = 8000;

fn root() -> Option<PathBuf> {
    if cfg!(test) {
        return Some(std::env::temp_dir().join("kestrel-test-output"));
    }
    let set = |k: &str| std::env::var_os(k).map(PathBuf::from).filter(|p| p.is_absolute());
    Some(set("XDG_CACHE_HOME").or_else(|| Some(set("HOME")?.join(".cache")))?.join("kestrel/output"))
}

/// The folder of this kestrel.
pub fn folder() -> Option<PathBuf> {
    let own = root()?.join(std::process::id().to_string());
    // tests run side by side in one process, each in a thread with its name
    Some(if cfg!(test) { own.join(std::thread::current().name().unwrap_or("worker")) } else { own })
}

/// Where `crop_image` keeps its pictures.
pub(crate) fn crops() -> Option<PathBuf> {
    Some(folder()?.join(crate::vision::CROPS))
}

/// Remove them: the chat they belong to is over.
pub fn forget_crops() {
    if let Some(d) = crops() {
        let _ = fs::remove_dir_all(d);
    }
}

/// Remove the files of this kestrel, at its end, and those of others that were killed.
pub fn clean_up() {
    let Some(root) = root() else { return };
    for e in fs::read_dir(root).into_iter().flatten().flatten() {
        let pid = e.file_name().to_string_lossy().parse::<u32>().ok();
        if pid.is_some_and(|p| p == std::process::id() || !Path::new("/proc").join(p.to_string()).exists()) {
            let _ = fs::remove_dir_all(e.path());
        }
    }
}

/// The name comes from the text, so the same output again gives the same result: the guard against loops compares them.
pub(super) fn save(dir: &Path, text: &[u8], ending: &str) -> Option<PathBuf> {
    let mut h = DefaultHasher::new();
    text.hash(&mut h);
    let file = dir.join(format!("{:016x}.{}", h.finish(), ending));
    DirBuilder::new().recursive(true).mode(0o700).create(dir).ok()?;
    let written = OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&file).and_then(|mut f| f.write_all(text));
    if written.is_err() {
        let _ = fs::remove_file(&file); // half of it would look like all of it
    }
    written.ok().map(|()| file)
}

/// Keep a text that leaves the chat.
pub fn keep(text: &str) -> Option<PathBuf> {
    save(&folder()?, text.as_bytes(), "txt")
}

/// The file that a result of `fit` names. Only one of this kestrel: the text can come from anywhere.
pub fn named(result: &str) -> Option<PathBuf> {
    let after = result.split_once(" bytes left out here. All ")?.1.split_once(" lines are in ")?.1;
    let file = PathBuf::from(after.split_once(": use grep or read ")?.0);
    let own = file.parent() == folder().as_deref() && file.extension().is_some_and(|e| e == "txt");
    (own && file.is_file()).then_some(file)
}

/// The first `head` and the last `tail` bytes, at whole lines if there are any, and what is between them in bytes.
fn ends(text: &str, head: usize, tail: usize) -> (&str, &str, usize) {
    let (mut a, mut b) = (head.min(text.len()), text.len().saturating_sub(tail));
    while !text.is_char_boundary(a) {
        a -= 1;
    }
    while !text.is_char_boundary(b) {
        b += 1;
    }
    let a = text[..a].rfind('\n').filter(|i| *i > a / 2).map_or(a, |i| i + 1);
    let b = text[b..].find('\n').filter(|i| *i < (text.len() - b) / 2).map_or(b, |i| b + i + 1);
    (&text[..a], &text[b..], b - a)
}

impl Agent {
    /// What Qwen gets of `text`. `tail`: its end counts as well (the error of a build), not only its start (matches).
    pub(super) fn fit(&self, text: String, tail: bool) -> String {
        let parts = |max: usize| if tail { ends(&text, max / 2, max / 2) } else { ends(&text, max, 0) };
        let file = self.spill.as_deref().filter(|_| text.len() > SHOW).and_then(|d| save(d, text.as_bytes(), "txt"));
        if let Some(f) = file {
            let (head, end, cut) = parts(SHOW);
            return format!("{}\n[... {} bytes left out here. All {} lines are in {}: use grep or read (offset, limit) on it for what you need ...]\n{}", head.trim_end(), cut, text.lines().count(), f.display(), end);
        }
        if text.len() <= OUT_CAP {
            return text;
        }
        let (head, end, cut) = parts(OUT_CAP);
        format!("{}\n[... {} bytes cut ...]\n{}", head, cut, end)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{call, tmpdir};
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::AtomicBool;

    fn agent(tag: &str) -> Agent {
        let d = tmpdir(tag);
        Agent { spill: Some(d.join("out")), ..Agent::new(d) }
    }

    fn files(a: &Agent) -> Vec<PathBuf> {
        fs::read_dir(a.spill.as_ref().unwrap()).into_iter().flatten().flatten().map(|e| e.path()).collect()
    }

    #[test]
    fn long_output_is_kept_in_a_file() {
        let mut a = agent("spill");
        let mut bash = |c: &str| a.run(&call("bash", &format!(r#"{{"command":"{}"}}"#, c)), &AtomicBool::new(false)).1;
        assert!(!bash("seq 1 1000").contains("left out"), "short output stays whole");
        let out = bash("seq 1 20000; exit 3");
        assert!(out.len() < SHOW + 400 && out.starts_with("Error: 1\n2\n") && out.trim_end().ends_with("20000\n\n[exit code 3]"), "{}", out);
        assert_eq!(bash("seq 1 20000; exit 3"), out, "the same again, for the guard against loops");
        let f = files(&a);
        assert!(f.len() == 1 && out.contains(&f[0].display().to_string()) && out.contains("All 20000 lines"), "{:?} {}", f, out);
        assert_eq!(fs::read_to_string(&f[0]).unwrap().lines().nth(9999), Some("10000"));
        assert_eq!(fs::metadata(&f[0]).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::metadata(a.spill.as_ref().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
        let part = a.run(&call("read", &format!(r#"{{"path":"{}","offset":10000,"limit":1}}"#, f[0].display())), &AtomicBool::new(false)).1;
        assert!(part.contains("10000"), "{}", part);
    }

    #[test]
    fn many_matches_are_kept_in_a_file() {
        let mut a = agent("spillgrep");
        fs::write(a.cwd.join("a.txt"), format!("needle {}\n", "x".repeat(100)).repeat(150)).unwrap();
        let out = a.run(&call("grep", r#"{"pattern":"needle"}"#), &AtomicBool::new(false)).1;
        assert!(out.len() < SHOW + 400 && out.contains("a.txt:1:needle") && out.contains("All 150 lines") && !out.contains("a.txt:150:"), "{}", out);
        assert_eq!(files(&a).len(), 1);
    }

    #[test]
    fn without_a_folder_the_middle_is_cut() {
        let d = tmpdir("nospill");
        fs::write(d.join("file"), "").unwrap();
        for spill in [None, Some(d.join("file/out"))] {
            let a = Agent { spill, ..Agent::new(d.clone()) };
            assert_eq!(a.fit("é".repeat(OUT_CAP / 2), true).len(), OUT_CAP);
            let out = a.fit("é".repeat(OUT_CAP), true);
            assert!(out.contains(" bytes cut ...]") && out.len() < OUT_CAP + 100, "{}", out.len());
        }
    }
}
