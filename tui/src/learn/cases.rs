//! The user's tests: a folder each, `learn/tests/NAME/`, with `test.json` (the question and the command that checks the
//! result), `files/` (what the question is about) and `check/` (files that Qwen does not get: they come in before the check).

use super::{day, folder, Failure};
use crate::json::{self, escape_str};
use crate::memory::secrets::redact;
use crate::skills::{self, write_private};
use std::fs::{self, DirBuilder, Permissions};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Tests, files of one test, and bytes of all its files.
pub const MOST: usize = 10;
const FILES: usize = 20;
const BYTES: usize = 500_000;
/// Characters of the question, and of the check.
const QUESTION: usize = 8000;
const CHECK: usize = 1000;
/// Before a file that Qwen does not get.
const HIDDEN: &str = "check:";
pub const USAGE: &str = "Usage: /learn test NAME FILE... -- CHECK COMMAND. For example: /learn test parser parse.py data.csv check:test_parse.py -- python3 test_parse.py\n\
    The files are what the question needs, as they were before the answer. Qwen does not see those with check: in front. The command runs in a copy after each answer and must end with an error if it is wrong; the answer itself is in the file \"$ANSWER\".";

#[derive(Clone, Debug, PartialEq)]
pub struct Case {
    pub name: String,
    pub question: String,
    pub check: String,
    /// The folder that the files were copied from.
    pub from: String,
    /// What went wrong in the chat that it is from.
    pub about: Option<Failure>,
}

/// A copy of a file for a test.
#[derive(Debug)]
struct Copy {
    rel: PathBuf,
    bytes: Vec<u8>,
    program: bool,
    hidden: bool,
    remark: &'static str,
}

/// What a file held before the last answer. None: the same as now. Some(Err): why that is not known.
pub type Before<'a> = dyn Fn(&Path) -> Option<Result<Vec<u8>, &'static str>> + 'a;

fn root(data: &Path) -> PathBuf {
    folder(data).join("tests")
}

pub fn names(data: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(root(data)).into_iter().flatten().flatten().filter_map(|e| e.file_name().into_string().ok()).filter(|n| skills::is_name(n)).collect();
    v.sort();
    v
}

pub fn load(data: &Path, name: &str) -> Result<Case, String> {
    if !names(data).iter().any(|n| n == name) {
        return Err(format!("There is no test named {}. /learn lists them.", super::rules::visible(name).chars().take(60).collect::<String>()));
    }
    let v = fs::read_to_string(root(data).join(name).join("test.json")).ok().and_then(|t| json::parse(&t).ok());
    let case = v.and_then(|v| {
        let s = |k: &str| v.get_str(k).map(str::to_string);
        Some(Case { name: name.into(), question: s("question")?, check: s("check")?, from: s("from")?, about: v.get("about").and_then(Failure::of) })
    });
    case.ok_or(format!("The test {} cannot be read. /learn forget {} deletes it.", name, name))
}

pub fn all(data: &Path) -> Result<Vec<Case>, String> {
    names(data).iter().map(|n| load(data, n)).collect()
}

pub fn delete(data: &Path, name: &str) -> Result<(), String> {
    if !names(data).iter().any(|n| n == name) {
        return Err(format!("There is no test named {}. /learn lists them. (/learn forget alone clears the list of failures.)", super::rules::visible(name).chars().take(60).collect::<String>()));
    }
    fs::remove_dir_all(root(data).join(name)).map_err(|e| format!("The test {} could not be deleted: {}", name, e))
}

/// The words of a line; double quotes keep one with spaces together.
fn words(s: &str) -> Vec<String> {
    let (mut v, mut open) = (vec![String::new()], false);
    for c in s.chars() {
        match c {
            '"' => open = !open,
            c if c.is_whitespace() && !open => v.push(String::new()),
            c => v.last_mut().expect("never empty").push(c),
        }
    }
    v.retain(|w| !w.is_empty());
    v
}

/// NAME, FILES and CHECK of the line.
fn parts(line: &str) -> Result<(String, Vec<String>, String), String> {
    let (left, check) = line.split_once(" -- ").ok_or(USAGE)?;
    let mut left = words(left).into_iter();
    let name = left.next().filter(|_| !check.trim().is_empty()).ok_or(USAGE)?;
    if !skills::is_name(&name) || name.parse::<usize>().is_ok() {
        return Err("The name of a test has only letters, digits, - and _, and is no number.".into());
    }
    Ok((name, left.collect(), check.trim().into()))
}

fn copy(cwd: &Path, data: &Path, word: &str, before: &Before) -> Result<Copy, String> {
    let (hidden, word) = word.strip_prefix(HIDDEN).map_or((false, word), |w| (true, w));
    let word = word.strip_prefix('@').unwrap_or(word);
    let no = |why: &str| Err(format!("{} {}.", super::rules::visible(word), why));
    let Ok(path) = cwd.join(word).canonicalize() else { return no("is not there. Name files of this folder") };
    let Ok(rel) = path.strip_prefix(cwd).map(Path::to_path_buf) else { return no("is not in this folder, and a test can only have files from here") };
    if !path.is_file() {
        return no("is no file. Name single files");
    }
    if crate::agent::is_private_path(&path, data) {
        return no("is private, and is not copied into a test");
    }
    let program = fs::metadata(&path).is_ok_and(|m| m.permissions().mode() & 0o100 != 0);
    if fs::metadata(&path).is_ok_and(|m| m.len() > BYTES as u64) {
        return no("is too large for a test");
    }
    let now = || fs::read(&path).map_err(|e| format!("{} cannot be read: {}.", word, e));
    let (bytes, remark) = match before(&path) {
        None => (now()?, ""),
        Some(Ok(old)) => (old, " (as it was before the last answer)"),
        // a check that Qwen helped to write is still the user's choice
        Some(Err(_)) if hidden => (now()?, ""),
        Some(Err(why)) => return no(why),
    };
    if redact(&String::from_utf8_lossy(&bytes)).1 > 0 {
        return no("has a line that looks like a password or key, and is not copied into a test");
    }
    Ok(Copy { rel, bytes, program, hidden, remark })
}

fn private_folder(d: &Path) -> Result<(), String> {
    DirBuilder::new().recursive(true).mode(0o700).create(d).map_err(|e| format!("{}: {}", d.display(), e))
}

/// The question without the folder it was asked in: a run works in a copy of it.
fn moved(question: &str, from: &str) -> String {
    if from.len() < 2 {
        return question.into();
    }
    let inside = question.replace(&format!("{}/", from), "");
    let mut parts = inside.split(from);
    let first = parts.next().unwrap_or("").to_string();
    // not in the middle of a longer name
    let longer = |rest: &str| rest.starts_with(|c: char| c.is_alphanumeric() || "-_.".contains(c) && rest.len() > 1 && !rest.starts_with(". "));
    parts.fold(first, |s, rest| s + if longer(rest) { from } else { "." } + rest)
}

/// `/learn test …`: makes the test, and returns what the user is shown.
pub fn save(data: &Path, cwd: &Path, line: &str, question: &str, about: Option<Failure>, before: &Before) -> Result<String, String> {
    let (name, files, check) = parts(line)?;
    let cwd = cwd.canonicalize().map_err(|e| format!("{}: {}", cwd.display(), e))?;
    let old = names(data);
    if old.contains(&name) {
        return Err(format!("There is a test {} already. /learn forget {} deletes it.", name, name));
    }
    if old.len() >= MOST {
        return Err(format!("There are {} tests, and that is the most: every rule has to pass all of them. /learn forget NAME deletes one.", MOST));
    }
    let from = cwd.to_string_lossy().into_owned();
    let question = moved(question.trim(), &from);
    if question.is_empty() || question.chars().count() > QUESTION || check.chars().count() > CHECK {
        return Err(format!("The question can have at most {} characters and the check {}.", QUESTION, CHECK));
    }
    if redact(&format!("{}\n{}", question, check)).1 > 0 {
        return Err("The question or the check looks like it has a password or key in it, so no test is made of it.".into());
    }
    if files.len() > FILES {
        return Err(format!("A test can have at most {} files.", FILES));
    }
    let copies = files.iter().map(|w| copy(&cwd, data, w, before)).collect::<Result<Vec<_>, _>>()?;
    if copies.iter().map(|c| c.bytes.len()).sum::<usize>() > BYTES {
        return Err(format!("The files of a test can have at most {} KB together.", BYTES / 1000));
    }
    let dir = root(data).join(&name);
    let write = || {
        private_folder(&dir.join("files"))?;
        for c in &copies {
            let to = dir.join(if c.hidden { "check" } else { "files" }).join(&c.rel);
            write_private(&to, &c.bytes)?;
            if c.program {
                fs::set_permissions(&to, Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
            }
        }
        let about = about.as_ref().map_or("null".into(), Failure::json);
        let text = format!("{{\"question\":{},\"check\":{},\"from\":{},\"day\":{},\"about\":{}}}\n", escape_str(&question), escape_str(&check), escape_str(&from), escape_str(&day()), about);
        write_private(&dir.join("test.json"), text.as_bytes())
    };
    write().inspect_err(|_| drop(fs::remove_dir_all(&dir)))?;
    let list = |hidden: bool| copies.iter().filter(|c| c.hidden == hidden).map(|c| format!("{}{}", super::rules::visible(&c.rel.to_string_lossy()), c.remark)).collect::<Vec<_>>().join(", ");
    let none = |s: String| if s.is_empty() { "none".into() } else { s };
    let hidden = Some(list(true)).filter(|l| !l.is_empty()).map_or(String::new(), |l| format!("\nOnly for the check: {}", l));
    Ok(format!(
        "Saved the test {}.\nQuestion: {}\nFiles: {}{}\nCheck, run by bash in a copy after each answer:\n  {}\nThe test has only this question, not the chat before it. /learn try {} looks for a rule that helps.",
        name, question, none(list(false)), hidden, super::rules::visible(&check), name
    ))
}

/// Copies one of the two folders of a test to `to`, which exists. Files that are there are replaced.
fn copy_to(data: &Path, name: &str, part: &str, to: &Path) -> Result<(), String> {
    let from = root(data).join(name).join(part);
    let mut dirs = vec![from.clone()];
    let wrong = |e: std::io::Error| format!("The files of the test {} could not be copied: {}", name, e);
    while let Some(d) = dirs.pop() {
        let list = match fs::read_dir(&d) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            l => l.map_err(wrong)?,
        };
        for e in list {
            let (e, at) = e.map(|e| { let p = e.path(); (e, p) }).map_err(wrong)?;
            let new = to.join(at.strip_prefix(&from).unwrap_or(&at));
            let kind = e.file_type().map_err(wrong)?;
            if kind.is_dir() {
                private_folder(&new)?;
                dirs.push(at);
            } else if kind.is_file() {
                let _ = fs::remove_file(&new); // it can be a link that Qwen made
                fs::copy(&at, &new).map_err(wrong)?;
            }
        }
    }
    Ok(())
}

/// The place of one run: a new folder that goes away with this.
pub struct Place {
    top: PathBuf,
    pub work: PathBuf,
    /// For the answer, outside of what Qwen works in.
    pub answer: PathBuf,
}

impl Place {
    pub fn new(data: &Path, case: &Case) -> Result<Place, String> {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        let tmp = std::env::temp_dir();
        let tmp = tmp.canonicalize().unwrap_or(tmp);
        let top = tmp.join(format!("kestrel-learn-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        // it must be new: another user could have put one there
        DirBuilder::new().mode(0o700).create(&top).map_err(|e| format!("{}: {}", top.display(), e))?;
        let p = Place { work: top.join("work"), answer: top.join("answer.txt"), top };
        private_folder(&p.work)?;
        copy_to(data, &case.name, "files", &p.work)?;
        Ok(p)
    }

    /// The files for the check, in place of what Qwen may have made of them.
    pub fn add_check_files(&self, data: &Path, case: &Case) -> Result<(), String> {
        copy_to(data, &case.name, "check", &self.work)
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.top);
    }
}
