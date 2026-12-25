//! Which skills are on: `skills.json` in kestrel's data folder, for the user only. An entry holds the mark of the folder as
//! it was when the user turned it on, so a skill that has changed since then is off.

use crate::json::{self, escape_str, Val};
use std::collections::BTreeMap;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub const FILE: &str = "skills.json";
/// Bytes of one file that `Watch` keeps.
const GUARDED: u64 = 4_000_000;

#[derive(Clone, Debug, PartialEq)]
pub struct On {
    pub name: String,
    pub source: String,
    pub hash: String,
}

/// Err: the file cannot be used, so nothing is on.
/// What the user switched: strangers' skills that are on, and kestrel's own that are off.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Saved {
    pub on: Vec<On>,
    pub own_off: Vec<String>,
}

pub fn load(data: &Path) -> Result<Saved, String> {
    let file = data.join(FILE);
    let text = match fs::read_to_string(&file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Saved::default()),
        Err(e) => return Err(format!("{}: {}", FILE, e)),
    };
    let one = |v: &Val| Some(On { name: v.get_str("name")?.into(), source: v.get_str("folder")?.into(), hash: v.get_str("hash")?.into() });
    let all = json::parse(&text).ok().and_then(|v| {
        let own_off = match v.get("own_off") {
            None => Vec::new(), // written before kestrel had its own
            Some(l) => l.as_arr()?.iter().map(|n| n.as_str().map(String::from)).collect::<Option<_>>()?,
        };
        Some(Saved { on: v.get("on")?.as_arr()?.iter().map(one).collect::<Option<_>>()?, own_off })
    });
    all.ok_or(format!("{} in {} is broken, so all skills are off. /skills on NAME writes it again", FILE, data.display()))
}

pub fn save(data: &Path, s: &Saved) -> Result<(), String> {
    let one = |o: &On| format!(r#"{{"name":{},"folder":{},"hash":{}}}"#, escape_str(&o.name), escape_str(&o.source), escape_str(&o.hash));
    let off = s.own_off.iter().map(|n| escape_str(n)).collect::<Vec<_>>().join(",");
    let text = format!("{{\"on\":[{}],\"own_off\":[{}]}}\n", s.on.iter().map(one).collect::<Vec<_>>().join(","), off);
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

/// Qwen can write every file of the user, so it could turn on a skill or approve a rule by itself. This looks after each of
/// its steps whether `skills.json` and the files of `/learn` are still the same, and puts them back.
pub struct Watch {
    data: PathBuf,
    before: BTreeMap<PathBuf, Vec<u8>>,
}

/// `skills.json` and all that is in `learn/`. A link counts as a file that holds its target.
fn guarded(data: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut open = vec![data.join(FILE), crate::learn::folder(data)];
    while let Some(p) = open.pop() {
        let Ok(m) = fs::symlink_metadata(&p) else { continue };
        if m.is_dir() {
            open.extend(fs::read_dir(&p).into_iter().flatten().flatten().map(|e| e.path()));
        } else if m.is_file() {
            // more than kestrel ever writes there: the start and the length are enough to see that it is wrong
            let mut text = Vec::new();
            let _ = fs::File::open(&p).and_then(|f| f.take(GUARDED).read_to_end(&mut text));
            found.insert(p, text);
        } else {
            let to = fs::read_link(&p).unwrap_or_default();
            found.insert(p, format!("link {}", to.display()).into_bytes());
        }
    }
    found
}

impl Watch {
    pub fn new(data: &Path) -> Watch {
        Watch { before: guarded(data), data: data.into() }
    }

    /// True: something was changed, and is as it was before.
    pub fn put_back(&self) -> bool {
        let now = guarded(&self.data);
        if now == self.before {
            return false;
        }
        // first what is new: a link can stand where a folder was
        for p in now.iter().filter(|(p, text)| self.before.get(*p) != Some(text)).map(|x| x.0) {
            let _ = fs::remove_file(p);
        }
        for (p, text) in self.before.iter().filter(|(p, text)| now.get(*p) != Some(text)) {
            let _ = write_private(p, text); // if that fails, all skills are off, and a rule or test is missing
        }
        true
    }
}
