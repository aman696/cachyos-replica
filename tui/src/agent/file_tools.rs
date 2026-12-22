//! The file tools: `read`, `write`, `edit`, and `glob` and `grep` around crate::files and ripgrep.

use super::{Agent, OUT_CAP};
use crate::files;
use crate::sanitize;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::AtomicBool;

const READ_LINES: usize = 2000;
const LINE_CAP: usize = 4000;
/// After the shown part, count at most this many more bytes to report the number of lines.
const COUNT_CAP: usize = 64 * 1024 * 1024;

/// An absolute pattern without a path: the last folder without wildcards, and the pattern below it.
pub(super) fn glob_start(pattern: &str, path: &str) -> Option<(String, String)> {
    if !path.is_empty() || !pattern.starts_with(['/', '~']) {
        return None;
    }
    let wild = pattern.find(['*', '?', '[', '{']).unwrap_or(pattern.len());
    let i = pattern[..wild].rfind('/')?;
    Some((pattern[..i.max(1)].to_string(), format!("./{}", &pattern[i + 1..])))
}

/// The options that decide which files ripgrep opens. The check for private files lists them with the same ones.
pub(super) fn rg_file_args(filter: Option<&str>) -> Vec<String> {
    let mut args = vec!["--no-config".to_string(), "--hidden".to_string()];
    args.extend(filter.filter(|g| !g.trim().is_empty()).map(|g| format!("--glob={}", g)));
    args.extend(files::SKIP.map(|d| format!("--glob=!{}", d)));
    args
}

impl Agent {
    pub(super) fn glob(&self, pattern: &str, path: &str, cancel: &AtomicBool) -> Result<String, String> {
        if let Some((dir, rest)) = glob_start(pattern, path) {
            return self.glob(&rest, &dir, cancel);
        }
        files::glob(&self.path(path), path, pattern, cancel)
    }

    pub(super) fn grep(&self, pattern: &str, path: &str, filter: Option<&str>, ignore_case: bool, cancel: &AtomicBool) -> Result<String, String> {
        let path = Some(path.trim_end_matches('/')).filter(|p| !p.is_empty()).unwrap_or(path); // "/" stays
        let base = self.path(path);
        if !base.exists() {
            return Err(format!("{} does not exist", base.display()));
        }
        // the pattern is an argument and never part of the script
        let mut cmd = Command::new("bash");
        cmd.args(["-c", &format!("rg \"$@\" 2>&1 | head -n {}; exit ${{PIPESTATUS[0]}}", files::GREP_MAX + 1), "rg"]);
        cmd.args(["--no-heading", "--line-number", "--with-filename", "--color=never", "--sort=path"]);
        cmd.args(["--max-columns=300", "--max-columns-preview"]);
        if ignore_case {
            cmd.arg("--ignore-case");
        }
        cmd.args(rg_file_args(filter));
        cmd.arg(format!("--regexp={}", pattern)).arg("--").arg(if path.is_empty() { Path::new("./") } else { &base });
        let (text, code) = self.run_command(cmd, cancel, None);
        let mut lines: Vec<String> = text.lines().map(|l| l.strip_prefix("./").unwrap_or(l).to_string()).collect();
        if !path.is_empty() {
            let full = base.display().to_string(); // named as the model named it
            lines.iter_mut().for_each(|l| *l = l.strip_prefix(&full).map_or(l.clone(), |r| format!("{}{}", path, r)));
        }
        let more = lines.len() > files::GREP_MAX || text.contains(" bytes cut ...]");
        lines.truncate(files::GREP_MAX);
        let mut out = lines.join("\n");
        match code {
            Err(why) => Err(format!("{}\n[{}]", out, why)),
            Ok(127) => files::grep(&base, path, pattern, filter, ignore_case, cancel),
            // not by exit code 1: rg also ends with it when head has enough
            Ok(_) if out.is_empty() => Ok("No matches.".into()),
            Ok(2) if out.contains("regex parse error") || lines.iter().all(|l| l.starts_with("rg: ")) => Err(out),
            Ok(_) => {
                if more {
                    out.push_str("\n[more matches; narrow the search]");
                }
                Ok(out)
            }
        }
    }
}

/// Numbered lines of a text file. Reads in small pieces: a huge file or a huge single line never fills memory
/// or the model's context.
pub(super) fn read_file(p: &Path, offset: Option<u64>, limit: Option<u64>) -> Result<String, String> {
    let err = |e: std::io::Error| format!("{}: {}", p.display(), e);
    let meta = std::fs::metadata(p).map_err(err)?;
    if meta.is_dir() {
        return Err(format!("{} is a folder; use bash ls", p.display()));
    }
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", p.display()));
    }
    let mut r = BufReader::with_capacity(64 * 1024, std::fs::File::open(p).map_err(err)?);
    let from = offset.unwrap_or(1).max(1);
    let n = limit.unwrap_or(READ_LINES as u64).min(READ_LINES as u64);
    let mut out = String::new();
    let mut line: Vec<u8> = Vec::new(); // at most LINE_CAP bytes of the current line
    let (mut no, mut len, mut shown, mut scanned) = (1u64, 0usize, 0u64, 0usize);
    let (mut full, mut counted_all) = (false, true);
    loop {
        let buf = r.fill_buf().map_err(err)?;
        let eof = buf.is_empty();
        if eof && len == 0 {
            break;
        }
        let nl = buf.iter().position(|&b| b == b'\n');
        let part = &buf[..nl.unwrap_or(buf.len())];
        let wanted = no >= from && shown < n && !full;
        if wanted {
            line.extend_from_slice(&part[..part.len().min(LINE_CAP - line.len())]);
        }
        len += part.len();
        let used = part.len() + nl.is_some() as usize;
        r.consume(used);
        if nl.is_some() || eof {
            if wanted {
                let cut = if len > line.len() { format!(" [... line cut, {} bytes in total ...]", len) } else { String::new() };
                out.push_str(&format!("{}\t{}{}\n", no, String::from_utf8_lossy(&line).trim_end_matches('\r'), cut));
                shown += 1;
                if out.len() > OUT_CAP {
                    out.push_str("[... cut; use offset/limit ...]\n");
                    full = true;
                }
            }
            line.clear();
            len = 0;
            no += 1;
            if eof {
                break;
            }
        } else {
            len = len.max(1); // inside a line
        }
        if full || shown >= n {
            scanned += used;
            if scanned > COUNT_CAP {
                counted_all = false;
                break;
            }
        }
    }
    let total = no - 1;
    if shown == 0 {
        return Ok(format!("(no lines; file has {} lines)", total));
    }
    if !counted_all {
        out.push_str(&format!("[file has more than {} lines]\n", total));
    } else if from - 1 + shown < total {
        out.push_str(&format!("[file has {} lines]\n", total));
    }
    Ok(sanitize::clean(&out))
}

pub(super) fn write_file(p: &Path, content: &str) -> Result<String, String> {
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {}", dir.display(), e))?;
    }
    std::fs::write(p, content).map_err(|e| format!("{}: {}", p.display(), e))?;
    Ok(format!("Wrote {} bytes to {}", content.len(), p.display()))
}

pub(super) fn edit_file(p: &Path, old: &str, new: &str) -> Result<String, String> {
    let text = std::fs::read_to_string(p).map_err(|e| format!("{}: {}", p.display(), e))?;
    if old.is_empty() {
        return Err("\"old\" is empty".into());
    }
    match text.matches(old).count() {
        0 => Err("old text not found in file".into()),
        1 => {
            std::fs::write(p, text.replacen(old, new, 1)).map_err(|e| format!("{}: {}", p.display(), e))?;
            Ok(format!("Edited {}", p.display()))
        }
        n => Err(format!("old text found {} times; include more context so it is unique", n)),
    }
}

#[cfg(test)]
mod tests {
    use crate::agent::tests::{call, tmpdir};
    use super::*;

    #[test]
    fn glob_finds_files() {
        let d = tmpdir("glob");
        for f in ["src/b.rs", "src/ui/a.rs", "target/x.rs", ".git/x.rs", "node_modules/x.rs", "py/__pycache__/x.rs", ".github/c.rs"] {
            write_file(&d.join(f), "").unwrap();
        }
        std::os::unix::fs::symlink(&d, d.join("src/loop")).unwrap();
        let mut a = Agent::new(d.clone());
        let mut run = |j: &str| a.run(&call("glob", j), &AtomicBool::new(false));
        assert_eq!(run(r#"{"pattern":"*.rs"}"#), ("◆ glob *.rs".into(), ".github/c.rs\nsrc/b.rs\nsrc/ui/a.rs\n".into()));
        assert_eq!(run(r#"{"pattern":"**/*.rs","path":"src"}"#).1, "src/b.rs\nsrc/ui/a.rs\n");
        assert_eq!(run(&format!(r#"{{"pattern":"{}/src/*.rs"}}"#, d.display())).1, format!("{}/src/b.rs\n", d.display()));
        assert!(run(r#"{"pattern":"*.zig"}"#).1.contains("No files"));
        assert!(run(r#"{"pattern":"*","path":"nope"}"#).0.ends_with('✗') && run("{}").0.ends_with('✗'));
        for i in 0..300 {
            write_file(&d.join(format!("many/{:03}.txt", i)), "").unwrap();
        }
        let out = run(r#"{"pattern":"*.txt"}"#).1;
        assert!(out.starts_with("many/000.txt\n") && out.lines().count() == crate::files::GLOB_MAX + 1 && out.contains("100 more"), "{}", out);
    }

    #[test]
    fn grep_finds_text() {
        let d = tmpdir("grep");
        write_file(&d.join("src/a.rs"), "fn main() {}\nlet Needle = 1;\n").unwrap();
        write_file(&d.join("b.txt"), "a needle; $(touch hacked) 'quote'\n").unwrap();
        write_file(&d.join("target/c.txt"), "needle\n").unwrap();
        write_file(&d.join("many.log"), &format!("{}\n", "row".repeat(500)).repeat(1000)).unwrap();
        let mut a = Agent::new(d.clone());
        let mut run = |j: &str| a.run(&call("grep", j), &AtomicBool::new(false));
        let (label, out) = run(r#"{"pattern":"needle"}"#);
        assert_eq!(label, "◆ grep needle");
        assert!(out.contains("b.txt:1:a needle") && !out.contains("a.rs") && !out.contains("target") && !out.contains("./"), "{}", out);
        let out = run(r#"{"pattern":"needle","case_insensitive":true,"glob":"*.rs"}"#).1;
        assert!(out.contains("src/a.rs:2:") && !out.contains("b.txt"), "{}", out);
        assert!(run(r#"{"pattern":"needle","path":"b.txt"}"#).1.contains("b.txt:1:"));
        for p in ["src", "src/", "src//", "./src/"] {
            let out = run(&format!(r#"{{"pattern":"Needle","path":"{}"}}"#, p)).1;
            assert!(out.contains("src/a.rs:2:") && !out.contains("src//a.rs"), "{}: {}", p, out);
        }
        assert!(run(r#"{"pattern":"$(touch hacked) 'quote'"}"#).0.contains("grep"));
        assert!(!d.join("hacked").exists(), "a pattern is never run");
        assert!(run(r#"{"pattern":"zzzz"}"#).1.contains("No matches"));
        assert!(run(r#"{"pattern":"-zzzz"}"#).1.contains("No matches"));
        assert!(run(r#"{"pattern":"(","glob":"*.txt"}"#).0.starts_with("◆ grep ("));
        assert!(run(r#"{"pattern":"x","path":"nope"}"#).0.ends_with('✗') && run("{}").0.ends_with('✗'));
        let out = run(r#"{"pattern":"row"}"#).1;
        assert!(out.len() < OUT_CAP + 500 && out.lines().count() <= crate::files::GREP_MAX + 3 && out.contains("more"), "{}", out.len());
    }

    #[test]
    fn write_read_edit_roundtrip() {
        let d = tmpdir("files");
        let mut a = Agent::new(d.clone());
        let no = AtomicBool::new(false);
        let (label, out) = a.run(&call("write", r#"{"path":"sub/a.txt","content":"one\ntwo\nthree\n"}"#), &no);
        assert_eq!(label, "✎ write sub/a.txt");
        assert!(out.contains("14 bytes"), "{}", out);
        assert_eq!(std::fs::read_to_string(d.join("sub/a.txt")).unwrap(), "one\ntwo\nthree\n");
        let (label, out) = a.run(&call("read", r#"{"path":"sub/a.txt"}"#), &no);
        assert_eq!(label, "▤ read sub/a.txt");
        assert!(out.contains("1\tone") && out.contains("3\tthree"), "{}", out);
        let (_, out) = a.run(&call("read", r#"{"path":"sub/a.txt","offset":2,"limit":1}"#), &no);
        assert!(out.contains("2\ttwo") && !out.contains("one") && !out.contains("three"), "{}", out);
        let (label, _) = a.run(&call("edit", r#"{"path":"sub/a.txt","old":"two","new":"2"}"#), &no);
        assert_eq!(label, "✎ edit sub/a.txt");
        assert_eq!(std::fs::read_to_string(d.join("sub/a.txt")).unwrap(), "one\n2\nthree\n");
    }

    #[test]
    fn read_is_bounded() {
        let d = tmpdir("bounded");
        let p = d.join("one-line.json");
        std::fs::write(&p, "x".repeat(5_000_000)).unwrap();
        let out = read_file(&p, None, None).unwrap();
        assert!(out.len() < 5000 && out.contains("5000000 bytes in total"), "{}", out.len());
        std::fs::write(&p, "abc def\n".repeat(50_000)).unwrap();
        let out = read_file(&p, None, None).unwrap();
        assert!(out.len() < OUT_CAP + 200 && out.contains("[file has 50000 lines]"), "{}", out.len());
        let out = read_file(&p, Some(49_999), None).unwrap();
        assert_eq!(out, "49999\tabc def\n50000\tabc def\n");
        std::fs::write(&p, "a\r\n\nlast").unwrap();
        assert_eq!(read_file(&p, None, None).unwrap(), "1\ta\n2\t\n3\tlast\n");
        std::fs::write(&p, "").unwrap();
        assert_eq!(read_file(&p, None, None).unwrap(), "(no lines; file has 0 lines)");
        assert!(read_file(Path::new("/dev/zero"), None, None).unwrap_err().contains("not a regular file"));
    }

    #[test]
    fn edit_needs_unique_match_and_errors_are_marked() {
        let d = tmpdir("edit");
        std::fs::write(d.join("b.txt"), "x x").unwrap();
        let mut a = Agent::new(d.clone());
        let no = AtomicBool::new(false);
        let (label, out) = a.run(&call("edit", r#"{"path":"b.txt","old":"x","new":"y"}"#), &no);
        assert!(label.ends_with('✗') && out.contains("2 times"), "{}", out);
        let (_, out) = a.run(&call("edit", r#"{"path":"b.txt","old":"z","new":"y"}"#), &no);
        assert!(out.contains("not found"), "{}", out);
        let (label, out) = a.run(&call("read", r#"{"path":"nope.txt"}"#), &no);
        assert!(label.ends_with('✗') && out.starts_with("Error"), "{}", out);
        let (_, out) = a.run(&call("bash", "{}"), &no);
        assert!(out.starts_with("Error"));
        // absolute paths work too
        let abs = d.join("c.txt");
        let args = format!(r#"{{"path":"{}","content":"z"}}"#, abs.display());
        a.run(&call("write", &args), &no);
        assert_eq!(std::fs::read_to_string(abs).unwrap(), "z");
    }
}
