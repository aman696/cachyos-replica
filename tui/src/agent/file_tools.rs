//! The file tools: `read`, `write`, `edit`, and `glob` and `grep` around crate::files and ripgrep.

use super::{Agent, OUT_CAP};
use crate::files;
use crate::pdf;
use crate::sanitize;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::SystemTime;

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
        let bad_pattern = code == Ok(2) && lines.iter().all(|l| l.starts_with("rg: "));
        let mut out = self.fit(lines.join("\n"), false);
        match code {
            Err(why) => Err(format!("{}\n[{}]", out, why)),
            Ok(127) => files::grep(&base, path, pattern, filter, ignore_case, cancel),
            // not by exit code 1: rg also ends with it when head has enough
            Ok(_) if out.is_empty() => Ok("No matches.".into()),
            Ok(2) if out.contains("regex parse error") || bad_pattern => Err(out),
            Ok(_) => {
                if more {
                    out.push_str("\n[more matches; narrow the search]");
                }
                Ok(out)
            }
        }
    }
}

/// Numbered lines of a text file, or of the text of a PDF.
pub(super) fn read_file(p: &Path, offset: Option<u64>, limit: Option<u64>, cancel: &AtomicBool, pdfs: &mut PdfTexts) -> Result<String, String> {
    read_with(p, offset, limit, cancel, None, pdfs)
}

/// The text of the last PDFs, so that reading on in one does not run pdftotext on the whole file again.
#[derive(Default)]
pub(super) struct PdfTexts(Vec<((PathBuf, SystemTime, u64), String)>);

impl PdfTexts {
    const KEEP: usize = 3;

    /// The text kept for this path, unless the file has changed since, or else what `extract` gives.
    fn text(&mut self, p: &Path, meta: &std::fs::Metadata, extract: impl FnOnce() -> Result<String, String>) -> Result<&str, String> {
        let key = (p.canonicalize().unwrap_or_else(|_| p.into()), meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), meta.len());
        let kept = match self.0.iter().position(|e| e.0 == key) {
            Some(i) => self.0.remove(i),
            None => {
                let text = extract()?;
                self.0.retain(|e| e.0 .0 != key.0);
                (key, text)
            }
        };
        self.0.push(kept); // the newest is the last
        if self.0.len() > Self::KEEP {
            self.0.remove(0);
        }
        Ok(&self.0[self.0.len() - 1].1)
    }
}

/// `pdftotext` None: look for it on PATH.
fn read_with(p: &Path, offset: Option<u64>, limit: Option<u64>, cancel: &AtomicBool, pdftotext: Option<&str>, pdfs: &mut PdfTexts) -> Result<String, String> {
    let err = |e: std::io::Error| format!("{}: {}", p.display(), e);
    let meta = std::fs::metadata(p).map_err(err)?;
    if meta.is_dir() {
        return Err(format!("{} is a folder; use bash ls", p.display()));
    }
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", p.display()));
    }
    let mut r = BufReader::with_capacity(64 * 1024, std::fs::File::open(p).map_err(err)?);
    // by its first bytes, not by its name
    if r.fill_buf().map_err(err)?.starts_with(pdf::MAGIC) {
        let text = pdfs.text(p, &meta, || pdf::extract_file(p, cancel, pdftotext))?;
        let cut = text.chars().count() >= pdf::TEXT_KEEP;
        return number_lines(text.as_bytes(), offset, limit, Some(cut)).map_err(err);
    }
    number_lines(r, offset, limit, None).map_err(err)
}

/// Reads in small pieces: a huge file or a huge single line never fills memory or the model's context.
/// `pdf`: it is the text of a PDF, and whether that was cut. Then the last line says how to go on, so a long one is read to its end.
fn number_lines(mut r: impl BufRead, offset: Option<u64>, limit: Option<u64>, pdf: Option<bool>) -> std::io::Result<String> {
    let from = offset.unwrap_or(1).max(1);
    let n = limit.unwrap_or(READ_LINES as u64).min(READ_LINES as u64);
    let mut out = String::new();
    let mut line: Vec<u8> = Vec::new(); // at most LINE_CAP bytes of the current line
    let (mut no, mut len, mut shown, mut scanned) = (1u64, 0usize, 0u64, 0usize);
    let (mut full, mut counted_all) = (false, true);
    loop {
        let buf = r.fill_buf()?;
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
    if let Some(cut) = pdf.filter(|_| shown > 0) {
        let last = from - 1 + shown;
        if last < total {
            out.push_str(&format!("[lines {} to {} of {} in this PDF. If the whole document matters, read on with offset {}; when the chat gets full, your notes replace the older parts]\n", from, last, total, last + 1));
        }
        if cut {
            out.push_str(&format!("[PDF text cut after {} characters (line {}); the rest is missing]\n", pdf::TEXT_KEEP, total));
        }
        return Ok(sanitize::clean(&out));
    }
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

#[cfg(all(test, unix))]
mod tests {
    use crate::agent::tests::{call, tmpdir};
    use super::*;
    use crate::pdf::testutil::FakePdf;
    use std::path::PathBuf;

    fn read_file(p: &Path, offset: Option<u64>, limit: Option<u64>) -> Result<String, String> {
        super::read_file(p, offset, limit, &AtomicBool::new(false), &mut PdfTexts::default())
    }

    /// A file that starts like a PDF, in the folder of the fake pdftotext.
    fn pdf_file(f: &FakePdf, name: &str) -> PathBuf {
        let p = f.0.join(name);
        std::fs::write(&p, "%PDF-1.7\nraw bytes\n").unwrap();
        p
    }

    fn read_pdf(f: &FakePdf, p: &Path, offset: Option<u64>, limit: Option<u64>) -> Result<String, String> {
        read_with(p, offset, limit, &AtomicBool::new(false), Some(&f.bin()), &mut PdfTexts::default())
    }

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
    fn pdf_is_read_in_pages() {
        let f = FakePdf::new("read-pages", "for i in {1..9}; do echo \"line $i of the datasheet\"; done");
        let p = pdf_file(&f, "a.pdf");
        let out = read_pdf(&f, &p, None, None).unwrap();
        assert!(out.starts_with("1\tline 1 of the datasheet\n") && out.ends_with("9\tline 9 of the datasheet\n"), "{}", out);
        assert_eq!(read_pdf(&f, &p, Some(3), Some(2)).unwrap(), "3\tline 3 of the datasheet\n4\tline 4 of the datasheet\n[lines 3 to 4 of 9 in this PDF. If the whole document matters, read on with offset 5; when the chat gets full, your notes replace the older parts]\n");
        assert_eq!(read_pdf(&f, &p, Some(9), Some(5)).unwrap(), "9\tline 9 of the datasheet\n");
        assert_eq!(read_pdf(&f, &p, Some(10), None).unwrap(), "(no lines; file has 9 lines)");
    }

    #[test]
    fn reading_on_in_a_pdf_runs_pdftotext_once() {
        let f = FakePdf::new("read-once", "echo run >> $D/ran; for i in {1..9}; do echo \"line $i of the datasheet\"; done");
        let mut pdfs = PdfTexts::default();
        let mut read = |name: &str, offset: u64| read_with(&f.0.join(name), Some(offset), Some(3), &AtomicBool::new(false), Some(&f.bin()), &mut pdfs).unwrap();
        let ran = || std::fs::read_to_string(f.0.join("ran")).unwrap().lines().count();
        let a = pdf_file(&f, "a.pdf");
        for o in [1, 4, 7] {
            assert!(read("a.pdf", o).starts_with(&format!("{}\tline {} of", o, o)));
        }
        std::os::unix::fs::symlink(&a, f.0.join("link.pdf")).unwrap();
        read("link.pdf", 1);
        assert_eq!(ran(), 1);
        // a changed file is read again
        std::fs::write(&a, "%PDF-1.7 longer than before").unwrap();
        read("a.pdf", 1);
        assert_eq!(ran(), 2);
        // three are kept, the one used longest ago goes
        for n in ["b.pdf", "c.pdf"] {
            pdf_file(&f, n);
            read(n, 1);
        }
        read("a.pdf", 1);
        pdf_file(&f, "d.pdf");
        read("d.pdf", 1);
        assert_eq!(ran(), 5);
        read("a.pdf", 1);
        assert_eq!(ran(), 5);
        read("b.pdf", 1);
        assert_eq!(ran(), 6);
    }

    #[test]
    fn long_pdf_stays_under_the_cap() {
        let f = FakePdf::new("read-long", "yes 'one row of a very long table' | head -n 5000");
        let p = pdf_file(&f, "a.pdf");
        let out = read_pdf(&f, &p, None, None).unwrap();
        assert!(out.len() < OUT_CAP + 500 && out.contains("use offset/limit"), "{}", out.len());
        // following the notes reads every line once
        let (mut next, mut seen) = (Some(1), 0);
        while let Some(from) = next {
            let out = read_pdf(&f, &p, Some(from), None).unwrap();
            seen += out.lines().filter(|l| l.ends_with("\tone row of a very long table")).count();
            next = out.split("read on with offset ").nth(1).map(|r| r.split(';').next().unwrap().parse().unwrap());
        }
        assert_eq!(seen, 5000);
        assert_eq!(read_pdf(&f, &p, Some(5000), None).unwrap(), "5000\tone row of a very long table\n");
    }

    #[test]
    fn cut_pdf_text_is_named_on_every_page() {
        // 100 characters a line: the text ends after line 20000
        let f = FakePdf::new("read-cut", "yes \"$(printf 'x%.0s' {1..99})\" | head -n 30000");
        let p = pdf_file(&f, "a.pdf");
        for (offset, limit) in [(None, None), (Some(5), Some(1)), (Some(20_000), None)] {
            let out = read_pdf(&f, &p, offset, limit).unwrap();
            assert!(out.ends_with("\n[PDF text cut after 2000000 characters (line 20000); the rest is missing]\n"), "{:?}: {}", offset, out);
            assert_eq!(out.contains("read on with offset"), offset != Some(20_000), "{:?}: {}", offset, out);
        }
    }

    #[test]
    fn first_bytes_make_a_pdf_not_the_name() {
        let f = FakePdf::new("read-magic", "echo 'this text came from the fake pdftotext, not from the file'");
        assert!(read_pdf(&f, &pdf_file(&f, "notes.txt"), None, None).unwrap().starts_with("1\tthis text came"));
        let p = f.0.join("text.pdf");
        for (bytes, out) in [("plain\n", "1\tplain\n"), ("%PDF", "1\t%PDF\n"), (" %PDF-1.7", "1\t %PDF-1.7\n"), ("", "(no lines; file has 0 lines)")] {
            std::fs::write(&p, bytes).unwrap();
            assert_eq!(read_pdf(&f, &p, None, None).unwrap(), out);
        }
    }

    #[test]
    fn pdf_errors() {
        let f = FakePdf::new("read-errors", "echo ' 1 '");
        let p = pdf_file(&f, "a.pdf");
        assert_eq!(read_pdf(&f, &p, None, None).unwrap_err(), pdf::NO_TEXT);
        let out = read_with(&p, None, None, &AtomicBool::new(false), Some("/nonexistent/pdftotext"), &mut PdfTexts::default());
        assert_eq!(out.unwrap_err(), pdf::NOT_INSTALLED);
    }

    #[test]
    fn reading_a_pdf_can_be_stopped() {
        let f = FakePdf::new("read-stop", "sleep 30");
        let p = pdf_file(&f, "a.pdf");
        let start = std::time::Instant::now();
        let out = read_with(&p, None, None, &AtomicBool::new(true), Some(&f.bin()), &mut PdfTexts::default()).unwrap_err();
        assert!(out.contains("stopped") && start.elapsed().as_secs() < 5, "{} after {:?}", out, start.elapsed());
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
