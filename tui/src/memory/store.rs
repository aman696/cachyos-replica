//! Files under the memory folder: safe names, private modes, whole-file replacement, and listing Markdown files.

use super::Memory;
use crate::harness::iso_utc;
use crate::sanitize;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) struct Note {
    pub(super) name: String,
    pub(super) date: String,
    pub(super) text: String,
}

impl Memory {
    /// Open for adding; only the user can read it.
    pub(super) fn private_file(&self, dir: &str, file: &Path) -> std::io::Result<fs::File> {
        for d in [self.root.clone(), self.root.join(dir)] {
            DirBuilder::new().recursive(true).mode(0o700).create(d)?;
        }
        OpenOptions::new().append(true).create(true).mode(0o600).open(file)
    }

    /// Write a whole file next to `file` first, so a full disk never destroys the old one.
    pub(super) fn replace(&self, dir: &str, file: &Path, text: &str) -> Result<(), String> {
        let tmp = file.with_extension("tmp");
        let _ = fs::remove_file(&tmp);
        self.private_file(dir, &tmp).and_then(|mut f| f.write_all(text.as_bytes())).map_err(|e| e.to_string())?;
        fs::rename(&tmp, file).map_err(|e| e.to_string())
    }

    /// Save the text of `/handoff` under the present time (UTC).
    pub fn save_handoff(&self, text: &str) -> Result<PathBuf, String> {
        let dir = self.root.join("handoffs");
        let time = iso_utc(SystemTime::now()).replace(':', "-");
        let file = (1..).map(|i| dir.join(if i == 1 { format!("{}.md", time) } else { format!("{}-{}.md", time, i) })).find(|p| !p.exists()).unwrap_or_default();
        self.replace("handoffs", &file, text).map_err(|e| format!("{}: {}", file.display(), e))?;
        Ok(file)
    }

    /// The Markdown files right in one folder, newest first.
    pub(super) fn md_files(&self, dir: &str) -> Vec<Note> {
        let mut v: Vec<(SystemTime, Note)> = read_dir(&self.root.join(dir))
            .into_iter()
            .filter(|(p, _)| p.extension().is_some_and(|e| e == "md"))
            .map(|(p, text)| {
                let t = fs::metadata(&p).and_then(|m| m.modified()).unwrap_or(UNIX_EPOCH);
                let name = p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                (t, Note { name, date: iso_utc(t)[..10].to_string(), text: sanitize::clean(&text) })
            })
            .collect();
        v.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.name.cmp(&b.1.name)));
        v.into_iter().map(|x| x.1).collect()
    }
}

pub(super) fn read_dir(d: &Path) -> Vec<(PathBuf, String)> {
    let Ok(rd) = fs::read_dir(d) else { return Vec::new() };
    rd.flatten().filter_map(|e| Some((e.path(), String::from_utf8_lossy(&fs::read(e.path()).ok()?).into_owned()))).collect()
}

/// Lower-case letters, digits and dashes: a safe file name.
pub(super) fn slug(name: &str) -> String {
    let s: String = name.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect();
    s.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-").chars().take(60).collect()
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn names_never_leave_the_folder() {
        let m = mem("names");
        m.remember("../../evil", "x y z").unwrap();
        assert_eq!(files(m.root.join("memory")), [m.root.join("memory/evil.md")]);
        assert!(m.remember("../..", "x").is_err() && m.remember("a", "  ").is_err());
    }

    #[test]
    fn files_are_private() {
        let m = mem("private");
        m.remember("a", "b c").unwrap();
        m.save_dossier("d", "one", &[]).unwrap();
        m.save_dossier("d", "two", &[]).unwrap();
        for f in [m.root.join("dossiers/d.md"), files(m.root.join("dossiers/old")).remove(0)] {
            assert_eq!(fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o600, "{:?}", f);
        }
        assert_eq!(fs::metadata(m.root.join("dossiers/old")).unwrap().permissions().mode() & 0o777, 0o700);
        m.save_turn("u", "a", &[]).unwrap();
        for f in files(m.root.join("memory")).into_iter().chain(files(m.root.join("chats"))) {
            assert_eq!(std::fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o600, "{:?}", f);
        }
        assert_eq!(std::fs::metadata(&m.root).unwrap().permissions().mode() & 0o777, 0o700);
    }
}
