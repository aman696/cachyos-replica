//! Which skills are on: `skills.json` in kestrel's data folder, for the user only. An entry holds the mark of the folder as
//! it was when the user turned it on, so a skill that has changed since then is off.

use crate::json::{self, escape_str, Val};
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub const FILE: &str = "skills.json";

#[derive(Clone, Debug, PartialEq)]
pub struct On {
    pub name: String,
    pub source: String,
    pub hash: String,
}

/// Err: the file cannot be used, so nothing is on.
pub fn load(data: &Path) -> Result<Vec<On>, String> {
    let file = data.join(FILE);
    let text = match fs::read_to_string(&file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{}: {}", FILE, e)),
    };
    let one = |v: &Val| Some(On { name: v.get_str("name")?.into(), source: v.get_str("folder")?.into(), hash: v.get_str("hash")?.into() });
    let all = json::parse(&text).ok().and_then(|v| v.get("on")?.as_arr()?.iter().map(one).collect());
    all.ok_or(format!("{} in {} is broken, so all skills are off. /skills on NAME writes it again", FILE, data.display()))
}

pub fn save(data: &Path, on: &[On]) -> Result<(), String> {
    let one = |o: &On| format!(r#"{{"name":{},"folder":{},"hash":{}}}"#, escape_str(&o.name), escape_str(&o.source), escape_str(&o.hash));
    let text = format!("{{\"on\":[{}]}}\n", on.iter().map(one).collect::<Vec<_>>().join(","));
    write_private(&data.join(FILE), text.as_bytes())
}

/// Next to it first, so that a full disk does not destroy the old one.
pub fn write_private(file: &Path, text: &[u8]) -> Result<(), String> {
    let tmp = file.with_extension("tmp");
    let _ = fs::remove_file(&tmp);
    let write = || {
        DirBuilder::new().recursive(true).mode(0o700).create(file.parent().unwrap_or(Path::new("/")))?;
        OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?.write_all(text)?;
        fs::rename(&tmp, file)
    };
    write().map_err(|e| format!("{}: {}", file.display(), e))
}

/// Qwen can write every file of the user, so it could turn on a skill by itself. This looks after each of its steps
/// whether the file is still the same, and puts it back.
pub struct Watch {
    file: PathBuf,
    before: Option<Vec<u8>>,
}

impl Watch {
    pub fn new(data: &Path) -> Watch {
        let file = data.join(FILE);
        Watch { before: fs::read(&file).ok(), file }
    }

    /// True: it was changed, and is as it was before.
    pub fn put_back(&self) -> bool {
        if fs::read(&self.file).ok() == self.before {
            return false;
        }
        let _ = fs::remove_file(&self.file);
        if let Some(b) = &self.before {
            let _ = write_private(&self.file, b); // if that fails, all skills are off
        }
        true
    }
}
