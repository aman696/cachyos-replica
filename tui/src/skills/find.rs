//! Looks for skills in kestrel's data folder. What is there may come from anywhere: nothing is run, no link is followed,
//! and the search has limits for depth, folders, files and bytes.

use super::front;
use super::sha256::Sha256;
use crate::sanitize;
use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub const FILE: &str = "SKILL.md";
/// Folders below `skills/` that are looked into, as in `skills/REPO/.agents/skills/NAME`.
const DEPTH: usize = 5;
const FOLDERS: usize = 3000;
const SKILLS: usize = 200;
/// Of one skill.
const FILES: usize = 1000;
const BYTES: u64 = 30_000_000;
const NAME: usize = 64;
/// Bytes of a file that Qwen can read.
pub const TEXT: u64 = 1_000_000;

#[derive(Clone, Debug, PartialEq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub folder: PathBuf,
    /// `folder` as seen from `skills/`.
    pub source: String,
    /// Of the whole folder, and of SKILL.md alone.
    pub bytes: u64,
    pub text_bytes: u64,
}

#[derive(Default)]
pub struct Found {
    pub skills: Vec<Skill>,
    /// What cannot be used: where it is, and why.
    pub broken: Vec<(String, String)>,
}

/// One line without anything that cannot be seen.
pub fn one_line(s: &str) -> String {
    seen(s).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Without control characters, and without those that a reader does not see but Qwen does.
pub fn seen(s: &str) -> String {
    sanitize::clean(s).chars().filter(|c| !sanitize::is_hidden(*c)).collect()
}

pub fn is_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= NAME && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) && !s.starts_with(['.', '-'])
}

/// All skills in this folder, by name.
pub fn find(root: &Path) -> Found {
    let mut out = Found::default();
    let mut left = FOLDERS;
    for (path, name) in entries(root) {
        if name.starts_with('.') {
            continue;
        }
        let shown = one_line(&name);
        match fs::symlink_metadata(&path) {
            Ok(m) if m.is_symlink() => out.broken.push((shown, "is a link, and links are not followed. Copy the folder itself".into())),
            Ok(m) if !m.is_dir() => out.broken.push((shown, "is a file. A skill is a folder with a SKILL.md".into())),
            Ok(_) => {
                let before = (out.skills.len(), out.broken.len());
                look(root, &path, 1, &mut left, &mut out);
                if before == (out.skills.len(), out.broken.len()) {
                    out.broken.push((shown, "has no SKILL.md".into()));
                }
            }
            Err(e) => out.broken.push((shown, e.to_string())),
        }
    }
    if left == 0 || out.skills.len() >= SKILLS {
        out.broken.push(("skills".into(), "holds more folders than kestrel looks through, so some may be missing here".into()));
    }
    out.skills.sort_by(|a, b| (a.name.to_lowercase(), &a.source).cmp(&(b.name.to_lowercase(), &b.source)));
    let mut names = HashSet::new();
    let Found { skills, broken } = &mut out;
    skills.retain(|s| {
        if super::own::named(&s.name).is_some() {
            broken.push((s.source.clone(), format!("has the name of one of kestrel's own skills ({}). Give it another name in its SKILL.md", s.name)));
            return false;
        }
        let new = names.insert(s.name.to_lowercase());
        if !new {
            broken.push((s.source.clone(), format!("has the same name as another skill ({})", s.name)));
        }
        new
    });
    out
}

/// What is in a folder, by name. Nothing, if it cannot be read.
fn entries(dir: &Path) -> Vec<(PathBuf, String)> {
    let mut v: Vec<_> = fs::read_dir(dir).into_iter().flatten().flatten().take(FOLDERS).map(|e| (e.path(), e.file_name().to_string_lossy().into_owned())).collect();
    v.sort();
    v
}

fn look(root: &Path, dir: &Path, depth: usize, left: &mut usize, out: &mut Found) {
    if *left == 0 || out.skills.len() >= SKILLS {
        return;
    }
    *left -= 1;
    if fs::symlink_metadata(dir.join(FILE)).is_ok() {
        let source = one_line(&dir.strip_prefix(root).unwrap_or(dir).to_string_lossy());
        return match read(dir, &source) {
            Ok(s) => out.skills.push(s),
            Err(why) => out.broken.push((source, why)),
        };
    }
    if depth == DEPTH {
        return;
    }
    for (path, name) in entries(dir) {
        let skip = (name.starts_with('.') && ![".agents", ".claude"].contains(&name.as_str())) || ["node_modules", "target"].contains(&name.as_str());
        if !skip && fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
            look(root, &path, depth + 1, left, out);
        }
    }
}

fn read(dir: &Path, source: &str) -> Result<Skill, String> {
    let text = text_file(&dir.join(FILE)).map_err(|e| format!("SKILL.md {}", e))?;
    let front = front::parse(&text)?;
    let folder_name = dir.file_name().unwrap_or_default().to_string_lossy();
    let name = [front.name.as_deref().unwrap_or(""), &folder_name].into_iter().find(|n| is_name(n)).ok_or("its name has other characters than a-z, 0-9, - and _")?;
    let description = one_line(&front.description.unwrap_or_default());
    if description.is_empty() {
        return Err("SKILL.md has no description".into());
    }
    let bytes = files(dir)?.iter().map(|f| f.bytes).sum();
    Ok(Skill { name: name.into(), description, folder: dir.into(), source: source.into(), bytes, text_bytes: text.len() as u64 })
}

/// A file with text, no link. Err: "is …", without its name.
pub fn text_file(p: &Path) -> Result<String, String> {
    let m = fs::symlink_metadata(p).map_err(|_| "is not there")?;
    if !m.is_file() {
        return Err("is no regular file".into());
    }
    let mut data = Vec::new();
    fs::File::open(p).and_then(|f| f.take(TEXT + 1).read_to_end(&mut data)).map_err(|e| format!("cannot be read: {}", e))?;
    if data.len() as u64 > TEXT {
        return Err(format!("is larger than {} KB", TEXT / 1000));
    }
    String::from_utf8(data).ok().filter(|t| !t.contains('\0')).ok_or("is not a text file (UTF-8)".into())
}

pub struct Entry {
    pub path: PathBuf,
    /// As seen from the skill's folder.
    pub rel: PathBuf,
    pub bytes: u64,
    link: bool,
    program: bool,
}

/// All files of a skill but those of git, by their path. Links are listed and not followed.
pub fn files(dir: &Path) -> Result<Vec<Entry>, String> {
    let mut out = Vec::new();
    let mut folders = vec![(dir.to_path_buf(), 0)];
    let mut bytes = 0;
    while let Some((d, depth)) = folders.pop() {
        for e in fs::read_dir(&d).map_err(|e| format!("cannot be read: {}", e))? {
            let path = e.map_err(|e| format!("cannot be read: {}", e))?.path();
            let m = fs::symlink_metadata(&path).map_err(|e| format!("cannot be read: {}", e))?;
            if path.file_name().is_some_and(|n| n == ".git") {
                continue;
            }
            if m.is_dir() {
                if depth == 12 || folders.len() > FILES {
                    return Err("has too many folders".into());
                }
                folders.push((path, depth + 1));
                continue;
            }
            if !m.is_file() && !m.is_symlink() {
                return Err(format!("holds something that is no file: {}", one_line(&path.file_name().unwrap_or_default().to_string_lossy())));
            }
            bytes += m.len();
            if out.len() == FILES || bytes > BYTES {
                return Err(format!("is too large: at most {} files and {} MB", FILES, BYTES / 1_000_000));
            }
            let rel = path.strip_prefix(dir).unwrap_or(&path).to_path_buf();
            out.push(Entry { rel, bytes: m.len(), link: m.is_symlink(), program: m.permissions().mode() & 0o111 != 0, path });
        }
    }
    out.sort_by(|a, b| a.rel.cmp(&b.rel));
    Ok(out)
}

/// The mark of the whole folder: names and contents of all files.
pub fn hash(dir: &Path) -> Result<String, String> {
    let mut h = Sha256::new();
    let mut part = |data: &[u8]| {
        h.add(&(data.len() as u64).to_be_bytes());
        h.add(data);
    };
    for f in files(dir)? {
        part(f.rel.as_os_str().as_bytes());
        part(if f.link { b"link" } else if f.program { b"program" } else { b"file" });
        if f.link {
            part(fs::read_link(&f.path).map_err(|e| e.to_string())?.as_os_str().as_bytes());
        } else {
            let mut data = Vec::new();
            fs::File::open(&f.path).and_then(|h| h.take(BYTES + 1).read_to_end(&mut data)).map_err(|e| format!("cannot be read: {}", e))?;
            part(&data);
        }
    }
    Ok(h.hex())
}
