//! What `write` and `edit` changed in one turn, for `/diff` and `/undo`. Kept in memory only.

use std::collections::hash_map::DefaultHasher;
use std::fs::{self, Permissions};
use std::hash::{Hash, Hasher};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Bytes kept per turn; a file that does not fit is not kept.
const MAX_BYTES: u64 = 16 * 1024 * 1024;
const DIFF_LINES: usize = 400;

#[derive(Debug)]
enum Before {
    New,
    Old(Vec<u8>, Permissions),
    TooLarge,
}

#[derive(Debug)]
struct Saved {
    path: PathBuf,
    before: Before,
    /// The file at the start and at the end of the turn; None: there was none.
    start: Option<u64>,
    end: Option<u64>,
}

#[derive(Debug, Default)]
pub struct Snapshot {
    files: Vec<Saved>,
    /// Folders that did not exist before.
    dirs: Vec<PathBuf>,
    bytes: u64,
}

/// Follows links, also when the file or its folder does not exist yet.
fn real(p: &Path) -> PathBuf {
    let there = p.ancestors().find_map(|a| Some((a, a.canonicalize().ok()?)));
    match there {
        Some((a, c)) if a == p => c,
        Some((a, c)) => c.join(p.strip_prefix(a).unwrap_or(p)),
        None => p.to_path_buf(),
    }
}

/// Changes when the file changes. Only the size and time of a large one.
fn mark(p: &Path) -> Option<u64> {
    let m = fs::metadata(p).ok()?;
    let mut h = DefaultHasher::new();
    if m.is_file() && m.len() <= MAX_BYTES {
        fs::read(p).ok().hash(&mut h);
    } else {
        (m.len(), m.modified().ok()).hash(&mut h);
    }
    Some(h.finish())
}

fn shown<'a>(p: &'a Path, cwd: &Path) -> std::path::Display<'a> {
    p.strip_prefix(cwd).unwrap_or(p).display()
}

impl Snapshot {
    /// Before a file is written. Only its first change in the turn counts.
    pub fn record(&mut self, p: &Path) {
        let path = real(p);
        if self.files.iter().any(|f| f.path == path) {
            return;
        }
        let before = match fs::metadata(&path) {
            Err(_) => Before::New,
            Ok(m) if !m.is_file() => return,
            Ok(m) if self.bytes + m.len() > MAX_BYTES => Before::TooLarge,
            Ok(m) => match fs::read(&path) {
                Ok(b) => {
                    self.bytes += b.len() as u64;
                    Before::Old(b, m.permissions())
                }
                Err(_) => return, // cannot be read, and so hardly written
            },
        };
        self.dirs.extend(path.ancestors().skip(1).take_while(|d| !d.exists()).map(Path::to_path_buf));
        self.files.push(Saved { start: mark(&path), path, before, end: None });
    }

    /// At the end of the turn. None if no file changed.
    pub fn finish(mut self) -> Option<Snapshot> {
        for f in &mut self.files {
            f.end = mark(&f.path);
        }
        self.files.retain(|f| f.start != f.end);
        (!self.files.is_empty()).then_some(self)
    }

    /// The files at the start of the turn against the files now.
    pub fn diff(&self, cwd: &Path) -> String {
        let mut out = String::new();
        for f in &self.files {
            let name = shown(&f.path, cwd);
            let (old, from) = match &f.before {
                Before::New => (&[][..], "/dev/null".to_string()),
                Before::Old(b, _) => (&b[..], format!("a/{}", name)),
                Before::TooLarge => {
                    out.push_str(&format!("{}: too large to compare\n", name));
                    continue;
                }
            };
            let (now, to) = if f.path.exists() { (f.path.as_path(), format!("b/{}", name)) } else { (Path::new("/dev/null"), "/dev/null".into()) };
            match git_diff(old, now) {
                Ok(d) if d.is_empty() => {}
                Ok(d) => out.push_str(&format!("--- {}\n+++ {}\n{}", from, to, d)),
                Err(e) => out.push_str(&format!("{}: {}\n", name, e)),
            }
        }
        let n = out.lines().count();
        if n > DIFF_LINES {
            out = out.lines().take(DIFF_LINES).map(|l| format!("{}\n", l)).collect();
            out.push_str(&format!("[cut: {} more lines]\n", n - DIFF_LINES));
        }
        out
    }

    /// Back to the start of the turn: what was done with each file. Without `force` nothing is touched if a file was
    /// changed after the turn.
    pub fn undo(&self, cwd: &Path, force: bool) -> Result<Vec<String>, String> {
        let kept = |f: &&Saved| !matches!(f.before, Before::TooLarge);
        let later: Vec<String> = self.files.iter().filter(kept).filter(|f| mark(&f.path) != f.end).map(|f| shown(&f.path, cwd).to_string()).collect();
        if !force && !later.is_empty() {
            return Err(format!("Changed since that turn: {}. Nothing was undone. /undo force overwrites these changes too.", later.join(", ")));
        }
        let mut done = Vec::new();
        for f in &self.files {
            let res = match &f.before {
                Before::New if !f.path.exists() => Ok("already gone"),
                Before::New => fs::remove_file(&f.path).map(|_| "deleted"),
                Before::Old(b, perm) => {
                    let gone = !f.path.exists();
                    let dir = f.path.parent().map_or(Ok(()), fs::create_dir_all);
                    dir.and_then(|_| fs::write(&f.path, b)).and_then(|_| if gone { fs::set_permissions(&f.path, perm.clone()) } else { Ok(()) }).map(|_| "restored")
                }
                Before::TooLarge => Ok("not restored: it was too large to keep"),
            };
            let name = shown(&f.path, cwd);
            done.push(format!("{} ({})", name, res.map_err(|e| format!("{}: {}. Done before that: {}", name, e, done.join(", ")))?));
        }
        let mut dirs: Vec<&PathBuf> = self.dirs.iter().collect();
        dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
        for d in dirs {
            let _ = fs::remove_dir(d); // only if empty
        }
        Ok(done)
    }
}

/// The hunks of `git diff` between `old` and a file.
fn git_diff(old: &[u8], now: &Path) -> Result<String, String> {
    let mut child = Command::new("git")
        .args(["diff", "--no-index", "--no-color", "--no-ext-diff", "--no-textconv", "--", "-"])
        .arg(now)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("git diff: {}", e))?;
    let mut to = child.stdin.take().unwrap();
    let out = std::thread::scope(|s| {
        s.spawn(move || to.write_all(old));
        child.wait_with_output()
    })
    .map_err(|e| format!("git diff: {}", e))?;
    let text = String::from_utf8_lossy(&out.stdout);
    match text.find("\n@@") {
        Some(i) => Ok(text[i + 1..].to_string()),
        None if text.contains("Binary files") => Ok("(not text)\n".into()),
        None if out.status.success() || text.starts_with("diff") => Ok(String::new()),
        None => Err("git diff failed".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("kestrel-undo-{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d.canonicalize().unwrap()
    }
    fn write(s: &mut Snapshot, p: &Path, text: &str) {
        s.record(p);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }

    #[test]
    fn goes_back_to_the_start_of_the_turn() {
        let d = dir("back");
        fs::write(d.join("a.txt"), b"one\ntwo\n\xff").unwrap();
        let mut s = Snapshot::default();
        write(&mut s, &d.join("a.txt"), "one\n2\n");
        write(&mut s, &d.join("./a.txt"), "one\n3\n");
        write(&mut s, &d.join("new/c.txt"), "made\n");
        write(&mut s, &d.join("new/deep/b.txt"), "made\n");
        s.record(&d.join("missing.txt")); // a failed edit
        let s = s.finish().unwrap();
        let mut names = s.undo(&d, false).unwrap();
        names.sort();
        assert_eq!(names, ["a.txt (restored)", "new/c.txt (deleted)", "new/deep/b.txt (deleted)"]);
        assert_eq!(fs::read(d.join("a.txt")).unwrap(), b"one\ntwo\n\xff");
        assert!(!d.join("new").exists(), "folders made for the file go too");
    }

    #[test]
    fn nothing_changed_is_no_snapshot() {
        let d = dir("same");
        fs::write(d.join("a"), "x").unwrap();
        let mut s = Snapshot::default();
        s.record(&d.join("a"));
        s.record(&d.join("nope"));
        assert!(s.finish().is_none());
    }

    #[test]
    fn later_changes_are_not_lost_without_force() {
        let d = dir("later");
        fs::write(d.join("a"), "old").unwrap();
        let mut s = Snapshot::default();
        write(&mut s, &d.join("a"), "qwen");
        write(&mut s, &d.join("b"), "qwen");
        let s = s.finish().unwrap();
        fs::write(d.join("a"), "mine").unwrap();
        let e = s.undo(&d, false).unwrap_err();
        assert!(e.contains("a") && e.contains("/undo force"), "{}", e);
        assert!(d.join("b").exists() && fs::read(d.join("a")).unwrap() == b"mine", "nothing is touched");
        s.undo(&d, true).unwrap();
        assert!(!d.join("b").exists() && fs::read(d.join("a")).unwrap() == b"old");
    }

    #[test]
    fn a_file_deleted_later_comes_back_with_its_mode() {
        use std::os::unix::fs::PermissionsExt;
        let d = dir("mode");
        let f = d.join("run.sh");
        fs::write(&f, "old").unwrap();
        fs::set_permissions(&f, fs::Permissions::from_mode(0o750)).unwrap();
        let mut s = Snapshot::default();
        write(&mut s, &f, "new");
        fs::remove_file(&f).unwrap(); // by a command in the same turn
        s.finish().unwrap().undo(&d, false).unwrap();
        assert_eq!(fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o750);
    }

    #[test]
    fn a_huge_file_is_not_kept_and_said_so() {
        let d = dir("huge");
        fs::File::create(d.join("big")).unwrap().set_len(100_000_000).unwrap();
        let mut s = Snapshot::default();
        write(&mut s, &d.join("big"), "small");
        let s = s.finish().unwrap();
        assert!(s.undo(&d, true).unwrap()[0].contains("too large"));
        assert!(s.diff(&d).contains("too large"));
    }

    #[test]
    fn unified_diff() {
        let d = dir("diff");
        fs::write(d.join("a.txt"), "one\ntwo\n").unwrap();
        fs::write(d.join("gone.txt"), "bye\n").unwrap();
        let mut s = Snapshot::default();
        write(&mut s, &d.join("a.txt"), "one\n2\n");
        write(&mut s, &d.join("-n.txt"), "fresh\n");
        s.record(&d.join("gone.txt"));
        fs::remove_file(d.join("gone.txt")).unwrap();
        let t = s.finish().unwrap().diff(&d);
        assert!(t.contains("--- a/a.txt\n+++ b/a.txt\n@@ -1,2 +1,2 @@\n one\n-two\n+2\n"), "{}", t);
        assert!(t.contains("--- /dev/null\n+++ b/-n.txt\n") && t.contains("+fresh"), "{}", t);
        assert!(t.contains("--- a/gone.txt\n+++ /dev/null\n") && t.contains("-bye"), "{}", t);
        let mut s = Snapshot::default();
        write(&mut s, &d.join("long"), &"line\n".repeat(5000));
        let t = s.finish().unwrap().diff(&d);
        assert!(t.lines().count() < 450 && t.contains("cut"), "{}", t.lines().count());
    }
}
