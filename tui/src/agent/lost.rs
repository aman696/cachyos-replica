//! `bash` can overwrite or delete a file of the user without anyone noticing: `echo '{}' > a.json` for a quick test. Before a
//! command runs, the files that it names are remembered. Afterwards `/undo` can bring back what it changed, and if most of
//! a file is gone, Qwen is told where the old version is and the user sees what was lost.
//!
//! Only files that stand in the command are seen, not those that a script opens by itself.

use super::{private, resolve, spill, Agent};
use crate::sanitize;
use crate::undo::Snapshot;
use ignore::WalkBuilder;
use std::collections::BTreeSet;
use std::fs::{self, Permissions};
use std::path::{Path, PathBuf};

/// Files that are remembered for one command, together and each.
const FILES: usize = 500;
const FILE_MAX: u64 = 4 * 1024 * 1024;
const BYTES: u64 = 16 * 1024 * 1024;
/// Words of a command, and folders in it that names can belong to (`cd sub && rm x`).
const WORDS: usize = 300;
const FOLDERS: usize = 6;
/// Files named to Qwen.
const NAMED: usize = 5;

struct Old {
    path: PathBuf,
    /// None: too large to keep.
    text: Option<Vec<u8>>,
    size: u64,
    rights: Permissions,
}

/// What was there before a command.
pub(super) struct Watch {
    old: Vec<Old>,
    /// Names in it that nothing had yet: what the command makes there is its own.
    free: Vec<PathBuf>,
    /// Folders in it: a file can be moved there.
    folders: Vec<PathBuf>,
}

/// The words of a command, and what stands in quotes as a whole, for names with spaces.
fn words(cmd: &str) -> Vec<String> {
    let plain: String = cmd.chars().filter(|c| !"\"'\\".contains(*c)).collect();
    let apart = plain.split(|c: char| c.is_whitespace() || ";|&<>()`=,{}".contains(c)).map(str::to_string);
    let quoted = ['"', '\''].into_iter().flat_map(|q| cmd.split(q).skip(1).step_by(2).filter(|w| w.contains(' ') && !w.contains('\n')).map(str::to_string));
    let mut seen = BTreeSet::new();
    apart.chain(quoted).filter(|w| !w.is_empty() && !w.starts_with('-') && w.len() < 1000 && seen.insert(w.clone())).take(WORDS).collect()
}

/// `*` and `?` as in a shell.
fn fits(pattern: &[char], name: &[char]) -> bool {
    match (pattern.first(), name.first()) {
        (None, None) => true,
        (Some('*'), _) => fits(&pattern[1..], name) || (!name.is_empty() && fits(pattern, &name[1..])),
        (Some(p), Some(n)) => (*p == '?' || p == n) && fits(&pattern[1..], &name[1..]),
        _ => false,
    }
}

/// The files that a name with wildcards in its last part stands for.
fn spread(p: &Path) -> Vec<PathBuf> {
    let Some(pattern) = p.file_name().map(|n| n.to_string_lossy().chars().collect::<Vec<_>>()) else { return Vec::new() };
    // more stars than anyone writes would take long to compare
    if !pattern.iter().any(|c| "*?".contains(*c)) || pattern.iter().filter(|c| **c == '*').count() > 3 {
        return Vec::new();
    }
    let hidden = pattern[0] == '.';
    let all = p.parent().and_then(|d| fs::read_dir(d).ok()).into_iter().flatten().flatten().take(5000);
    let name = |e: &fs::DirEntry| e.file_name().to_string_lossy().chars().collect::<Vec<_>>();
    all.filter(|e| (hidden || name(e).first() != Some(&'.')) && fits(&pattern, &name(e))).map(|e| e.path()).take(FILES).collect()
}

/// Is less than half of the old text still there?
fn is_lost(old: &[u8], now: &[u8]) -> bool {
    let lines = |b: &[u8]| b.split(|c| *c == b'\n').map(|l| l.trim_ascii().to_vec()).filter(|l| !l.is_empty()).collect::<Vec<_>>();
    let (before, after) = (lines(old), lines(now).into_iter().collect::<BTreeSet<_>>());
    before.iter().filter(|l| after.contains(*l)).count() * 2 < before.len()
}

impl Watch {
    pub(super) fn new(cmd: &str, cwd: &Path) -> Watch {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let words = words(cmd);
        let at = |w: &str, base: &Path| resolve(&w.strip_prefix("$HOME").map_or(w.to_string(), |r| format!("~{}", r)), base, home.as_deref());
        let mut folders = vec![cwd.to_path_buf()];
        folders.extend(words.iter().map(|w| at(w, cwd)).filter(|p| p.is_dir()).take(FOLDERS));
        let mut watch = Watch { old: Vec::new(), free: Vec::new(), folders: Vec::new() };
        let mut left = BYTES;
        let removes = words.iter().any(|w| w == "rm" || w.ends_with("/rm"));
        for (k, base) in folders.iter().enumerate() {
            for w in &words {
                let p = at(w, base);
                for p in spread(&p).into_iter().chain([p]) {
                    if p.is_dir() {
                        // what git ignores can be made again
                        if k == 0 && removes && p != *cwd && !cwd.starts_with(&p) {
                            WalkBuilder::new(&p).hidden(false).require_git(false).build().flatten().take(FILES).for_each(|e| watch.add(e.path(), &mut left));
                        }
                    } else if p.symlink_metadata().is_err() {
                        watch.free.push(p);
                    } else {
                        watch.add(&p, &mut left);
                    }
                }
            }
        }
        watch.folders = folders;
        watch
    }

    fn add(&mut self, p: &Path, left: &mut u64) {
        let Ok(path) = p.canonicalize() else { return };
        let system = ["/proc", "/sys", "/dev"].iter().any(|d| path.starts_with(d));
        let Ok(m) = fs::metadata(&path) else { return };
        if system || !m.is_file() || self.old.len() >= FILES || self.old.iter().any(|o| o.path == path) {
            return;
        }
        let text = if m.len() <= FILE_MAX.min(*left) { fs::read(&path).ok() } else { None };
        *left -= text.as_ref().map_or(0, |t| (t.len() as u64).min(*left));
        self.old.push(Old { path, text, size: m.len(), rights: m.permissions() });
    }

    /// Is this text now in a place that the command named?
    fn moved(&self, old: &Old) -> bool {
        let Some(text) = &old.text else { return false };
        let inside = self.folders.iter().filter_map(|d| Some(d.join(old.path.file_name()?)));
        self.free.iter().cloned().chain(inside).filter(|p| *p != old.path).any(|p| fs::metadata(&p).is_ok_and(|m| m.len() == old.size) && fs::read(&p).is_ok_and(|t| t == *text))
    }
}

impl Agent {
    /// After the command: what it changed can be undone. Text for Qwen, if a file that it did not make is gone.
    pub(super) fn after_command(&mut self, watch: Watch) -> Option<String> {
        let mut told = Vec::new();
        let mut shown = Snapshot::default();
        let mut news = 0;
        for o in &watch.old {
            let own = self.made.contains(&o.path) || self.wrote.iter().any(|w| w.path == o.path && w.before.is_none());
            let now = fs::metadata(&o.path).ok();
            let (gone, same) = match (&o.text, &now) {
                (_, None) => (true, false),
                (None, Some(m)) => (m.len() * 2 < o.size, m.len() == o.size),
                (Some(t), Some(_)) => {
                    let n = fs::read(&o.path).unwrap_or_default();
                    (is_lost(t, &n), *t == n)
                }
            };
            if own || same || (now.is_none() && watch.moved(o)) {
                continue;
            }
            if let Some(t) = &o.text {
                self.undo.put(&o.path, t, &o.rights);
            }
            if !gone || o.size == 0 {
                continue;
            }
            self.made.insert(o.path.clone()); // told once
            news += 1;
            if let Some(t) = &o.text {
                shown.put(&o.path, t, &o.rights);
            }
            if told.len() < NAMED {
                let name = sanitize::clean(&o.path.strip_prefix(&self.cwd).unwrap_or(&o.path).to_string_lossy()).replace('\n', " ");
                let secret = private::is_private_path(&o.path, &crate::settings::data_dir().unwrap_or_default());
                let copy = o.text.as_ref().filter(|_| !secret).zip(self.spill.as_deref()).and_then(|(t, d)| spill::save(d, t, "old"));
                let copy = copy.map_or("no copy for you; the user can get it back with /undo".into(), |c| format!("old version: {}", c.display()));
                told.push(format!("{} {} ({})", name, if now.is_none() { "is deleted" } else { "is overwritten" }, copy));
            }
        }
        for p in &watch.free {
            if let Ok(p) = p.canonicalize() {
                self.made.insert(p);
            }
        }
        if news == 0 {
            return None;
        }
        self.step_diff = shown.finish().map(|s| s.step_diff(&self.cwd)).filter(|d| !d.is_empty());
        let more = if news > told.len() { format!(", and {} more", news - told.len()) } else { String::new() };
        Some(format!("[kestrel: this command removed content that was there before you came: {}{}. If the user did not ask for that, put it back now (cp OLD FILE) and use a new file name or a temporary folder for tests. Else say in your answer that it is gone.]", told.join("; "), more))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{call, tmpdir};
    use super::*;
    use std::sync::atomic::AtomicBool;

    fn agent(tag: &str) -> Agent {
        let d = tmpdir(tag).canonicalize().unwrap();
        fs::write(d.join("a.json"), "{\"x\": 1}\n").unwrap();
        fs::write(d.join("list.txt"), "one\ntwo\nthree\nfour\n").unwrap();
        let mut a = Agent::new(d.clone());
        a.keep_output_in(d.join("out"));
        a
    }

    fn bash(a: &mut Agent, cmd: &str) -> String {
        a.step_diff = None;
        a.run(&call("bash", &format!(r#"{{"command":"{}"}}"#, cmd.replace('\\', "\\\\").replace('"', "\\\""))), &AtomicBool::new(false)).1
    }

    #[test]
    fn an_overwritten_file_is_told_kept_and_undone() {
        let mut a = agent("lost");
        let out = bash(&mut a, "echo '{\"a\": 1}' > a.json && cat a.json");
        assert!(out.contains("a.json is overwritten (old version: ") && out.contains("put it back now"), "{}", out);
        assert!(a.step_diff.as_ref().unwrap().contains("-{\"x\": 1}"));
        // Qwen can put it back, and that is no loss
        let copy = out.split("old version: ").nth(1).unwrap().split(')').next().unwrap().to_string();
        assert_eq!(bash(&mut a, &format!("cp {} a.json", copy)), "(no output)");
        assert_eq!(fs::read_to_string(a.cwd.join("a.json")).unwrap(), "{\"x\": 1}\n");
        // deleted, and brought back by the user
        assert!(bash(&mut a, "rm list.txt").contains("list.txt is deleted"));
        let cwd = a.cwd.clone();
        std::mem::take(&mut a.undo).finish().unwrap().undo(&cwd, false).unwrap();
        assert_eq!(fs::read_to_string(cwd.join("list.txt")).unwrap().lines().count(), 4);
    }

    #[test]
    fn ordinary_commands_say_nothing() {
        let mut a = agent("lost-not");
        for cmd in ["cat a.json list.txt", "sed -i s/two/2/ list.txt", "echo five >> list.txt", "mv a.json b.json", "mkdir d; mv b.json d", "echo x > t.txt", "echo y > t.txt", "rm t.txt", "false; echo z > /dev/null"] {
            let out = bash(&mut a, cmd);
            assert!(!out.contains("[kestrel:") && a.step_diff.is_none(), "{}: {}", cmd, out);
        }
        // a small change says nothing, but it can be undone
        let cwd = a.cwd.clone();
        std::mem::take(&mut a.undo).finish().unwrap().undo(&cwd, false).unwrap();
        assert_eq!(fs::read_to_string(cwd.join("list.txt")).unwrap(), "one\ntwo\nthree\nfour\n");
        // what `write` made in this turn is Qwen's own
        a.run(&call("write", r#"{"path":"new.txt","content":"q\n"}"#), &AtomicBool::new(false));
        assert!(!bash(&mut a, "rm new.txt").contains("[kestrel:"));
    }

    #[test]
    fn names_are_found_in_many_forms() {
        for cmd in ["rm *.json", "rm -f ./a.js?n", "cd sub && rm ../a.json", "rm \"$PWD/a.json\" a.json", "false; rm a.json; exit 3"] {
            let mut a = agent("lost-names");
            fs::create_dir_all(a.cwd.join("sub")).unwrap();
            assert!(bash(&mut a, cmd).contains("a.json is deleted"), "{}", cmd);
        }
        let mut a = agent("lost-dir");
        fs::create_dir_all(a.cwd.join("my notes/sub")).unwrap();
        fs::write(a.cwd.join("my notes/sub/n.txt"), "n\n").unwrap();
        fs::write(a.cwd.join("my notes/two words"), "n2\n").unwrap();
        assert!(bash(&mut a, "echo > 'my notes/two words'").contains("two words is overwritten"));
        assert!(bash(&mut a, "cd 'my notes'; rm sub/n.txt").contains("n.txt is deleted"));
        let mut a = agent("lost-tree");
        fs::create_dir_all(a.cwd.join("src/sub")).unwrap();
        (0..9).for_each(|i| fs::write(a.cwd.join(format!("src/sub/{}", i)), "n\n").unwrap());
        assert!(bash(&mut a, "rm -r src").contains("and 4 more"));
        assert!(!fits(&['a', '*'], &['b']) && fits(&['*'], &[]) && spread(Path::new("/tmp/****")).is_empty());
    }

    #[test]
    fn no_copy_of_a_private_file() {
        let mut a = agent("lost-private");
        fs::write(a.cwd.join(".env"), "TOKEN=abcdef\n").unwrap();
        let out = bash(&mut a, "echo A=1 > .env");
        assert!(out.contains(".env is overwritten (no copy for you") && !out.contains("abcdef"), "{}", out);
        assert!(!a.cwd.join("out").exists());
    }
}
