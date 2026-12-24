//! What Qwen knows about the project from the start of a laptop chat: its instructions (KESTREL.md, AGENTS.md
//! or CLAUDE.md) and the git status.

use crate::sanitize::clean;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

/// Files with instructions. Only the first one that a folder has is read, so a project can have its own for kestrel.
const DOCS: [&str; 4] = ["KESTREL.md", ".kestrel.md", "AGENTS.md", "CLAUDE.md"];
/// Bytes of instructions, all files together.
const DOC_CAP: usize = 12_000;
const STATUS_LINES: usize = 40;

/// The end of the system prompt; empty when there is nothing to say.
pub fn context(cwd: &Path) -> String {
    let root = cwd.ancestors().find(|d| d.join(".git").exists());
    let mut dirs: Vec<&Path> = root.into_iter().chain([cwd]).collect();
    dirs.dedup();
    let docs: Vec<PathBuf> =
        dirs.iter().filter_map(|d| DOCS.iter().map(|n| d.join(n)).find(|f| f.is_file())).collect();
    let mut out = String::new();
    for f in &docs {
        let cap = DOC_CAP / docs.len();
        let mut b = Vec::new();
        if File::open(f).and_then(|h| h.take(cap as u64 + 1).read_to_end(&mut b)).is_err() || b.is_empty() {
            continue;
        }
        let cut = if b.len() > cap { format!("\n[cut after {} bytes; read the file for the rest]", cap) } else { String::new() };
        b.truncate(cap);
        while cut.len() + b.len() > cap && std::str::from_utf8(&b).is_err_and(|e| e.error_len().is_none()) {
            b.pop(); // half a character
        }
        let text = clean(&String::from_utf8_lossy(&b));
        out.push_str(&format!("\n\nInstructions for this project, from {} (what the user says comes first):\n{}{}", f.display(), text.trim(), cut));
    }
    if let Some(s) = root.and_then(|_| git_status(cwd)) {
        out.push_str(&format!("\n\nGit status when this chat started:\n{}", s));
    }
    out
}

/// None if git is missing, fails or is slow.
fn git_status(cwd: &Path) -> Option<String> {
    let mut child = Command::new("git")
        .args(["--no-optional-locks", "-c", "core.fsmonitor=false", "status", "--short", "--branch"])
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let out = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let (mut s, mut more) = (String::new(), 0);
        for (i, l) in BufReader::new(out).split(b'\n').map_while(Result::ok).enumerate() {
            if i < STATUS_LINES {
                s.push_str(&format!("{}\n", String::from_utf8_lossy(&l)));
            } else {
                more += 1;
            }
        }
        if more > 0 {
            s.push_str(&format!("[{} more lines]\n", more));
        }
        let _ = tx.send(s);
    });
    let s = rx.recv_timeout(Duration::from_secs(2));
    let _ = child.kill();
    let _ = child.wait();
    s.ok().filter(|s| !s.is_empty()).map(|s| clean(&s))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("kestrel-project-{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("sub")).unwrap();
        d
    }

    #[test]
    fn instructions_of_the_repo_and_the_folder_and_git_status() {
        let d = dir("repo");
        assert!(Command::new("git").args(["init", "-q", "-b", "trunk"]).current_dir(&d).status().unwrap().success());
        fs::write(d.join("AGENTS.md"), "Root rule: use tabs.").unwrap();
        fs::write(d.join("CLAUDE.md"), "Not read next to AGENTS.md.").unwrap();
        fs::write(d.join("sub/CLAUDE.md"), "Sub rule: no unsafe.").unwrap();
        let c = context(&d.join("sub"));
        let at = |s: &str| c.find(s).unwrap_or_else(|| panic!("{} missing in {}", s, c));
        assert!(at("Root rule") < at("Sub rule"));
        assert!(c.contains("trunk") && c.contains("?? ") && !c.contains("Not read"), "{}", c);
        for i in 0..100 {
            fs::write(d.join(format!("f{}", i)), "").unwrap();
        }
        let c = context(&d);
        assert_eq!(c.matches("Root rule").count(), 1);
        assert!(c.matches("?? ").count() <= STATUS_LINES && c.contains("more"), "{}", c);
    }

    #[test]
    fn the_first_file_with_instructions_counts_in_each_folder() {
        let d = dir("order");
        // from the last to the first: each one takes the place of those before it
        for name in DOCS.iter().rev() {
            fs::write(d.join(name), format!("rule of {}.", name)).unwrap();
            let c = context(&d);
            assert!(c.contains(&format!("rule of {}.", name)) && c.matches("rule of").count() == 1, "{}", c);
        }
        // a folder with that name is not a file with instructions
        fs::remove_file(d.join("KESTREL.md")).unwrap();
        fs::create_dir(d.join("KESTREL.md")).unwrap();
        assert!(context(&d).contains("rule of .kestrel.md."));
        // the working folder chooses for itself, and the caps are the same
        fs::create_dir(d.join(".git")).unwrap();
        fs::write(d.join("sub/AGENTS.md"), "rule of sub.").unwrap();
        fs::write(d.join(".kestrel.md"), "x".repeat(50_000)).unwrap();
        let c = context(&d.join("sub"));
        assert!(c.contains("rule of sub.") && c.contains("cut after 6000 bytes") && !c.contains("rule of AGENTS.md"), "{}", c.len());
        assert_eq!(DOCS, ["KESTREL.md", ".kestrel.md", "AGENTS.md", "CLAUDE.md"]);
    }

    #[test]
    fn long_instructions_are_cut_and_none_is_fine() {
        let d = dir("long");
        assert_eq!(context(&d), "");
        fs::write(d.join("AGENTS.md"), "é".repeat(50_000)).unwrap();
        let c = context(&d);
        assert!(c.len() < DOC_CAP + 500 && c.contains("cut"), "{}", c.len());
        fs::remove_file(d.join("AGENTS.md")).unwrap();
        assert!(Command::new("mkfifo").arg(d.join("AGENTS.md")).status().unwrap().success());
        assert_eq!(context(&d), "", "a pipe would block");
    }
}
