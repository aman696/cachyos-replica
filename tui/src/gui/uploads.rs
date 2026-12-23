//! Files that the user gives to the page: kept in a private folder until kestrel ends.

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};

/// Bytes of all uploads together: the temp folder is mostly in RAM.
const ALL_MAX: usize = 200 << 20;
const NAME_MAX: usize = 120;

#[derive(Default)]
struct Kept {
    /// Made with the first upload.
    dir: Option<PathBuf>,
    /// (id, name)
    files: Vec<(String, String)>,
    size: usize,
    closed: bool,
}

#[derive(Default)]
pub struct Uploads(Mutex<Kept>);

/// 16 random bytes as hex.
fn random_id() -> Result<String, String> {
    let mut b = [0; 16];
    fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).map_err(|e| format!("/dev/urandom: {}", e))?;
    Ok(b.iter().map(|b| format!("{:02x}", b)).collect())
}

/// The last part of a path, with nothing in it that a shell, a prompt or the file system could take for something else.
fn safe_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let s: String = base.chars().map(|c| if c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') { c } else { '_' }).collect();
    let s = s.trim().trim_start_matches(['.', '-', ' ']);
    let (stem, end) = s.rsplit_once('.').filter(|(_, e)| e.len() <= 10).map_or((s, String::new()), |(a, e)| (a, format!(".{}", e)));
    let mut n = stem.len().min(NAME_MAX - end.len());
    while !stem.is_char_boundary(n) {
        n -= 1;
    }
    match stem[..n].trim() {
        "" => format!("file{}", end),
        stem => format!("{}{}", stem, end),
    }
}

impl Uploads {
    /// (id, path)
    pub fn keep(&self, name: &str, data: &[u8]) -> Result<(String, PathBuf), String> {
        let mut k = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if k.closed {
            return Err("kestrel is ending.".into());
        }
        if k.size + data.len() > ALL_MAX {
            return Err(format!("All uploads of a session can have {} MB together.", ALL_MAX >> 20));
        }
        let err = |e: std::io::Error| format!("The file could not be kept: {}", e);
        // fails if somebody else made it before
        let private = |d: &PathBuf| DirBuilder::new().mode(0o700).create(d).map_err(err);
        let dir = match &k.dir {
            Some(d) => d.clone(),
            None => {
                let d = std::env::temp_dir().join(format!("kestrel-gui-{}", random_id()?));
                private(&d)?;
                k.dir = Some(d.clone());
                d
            }
        };
        let (id, name) = (random_id()?, safe_name(name));
        private(&dir.join(&id))?;
        let path = dir.join(&id).join(&name);
        OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path).and_then(|mut f| f.write_all(data)).map_err(err)?;
        k.size += data.len();
        k.files.push((id.clone(), name));
        Ok((id, path))
    }

    /// (path, name) of an upload.
    pub fn find(&self, id: &str) -> Option<(PathBuf, String)> {
        let k = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let name = &k.files.iter().find(|f| f.0 == id)?.1;
        Some((k.dir.as_ref()?.join(id).join(name), name.clone()))
    }

    /// The servers still run when kestrel ends, so this is not left to `drop`.
    pub fn close(&self) {
        let mut k = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        k.closed = true;
        k.files.clear();
        if let Some(d) = k.dir.take() {
            let _ = fs::remove_dir_all(d);
        }
    }
}

impl Drop for Uploads {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn names_are_made_safe() {
        for (name, want) in [
            ("photo.png", "photo.png"), ("../../etc/passwd", "passwd"), ("C:\\x\\my shot.PNG", "my shot.PNG"), (".bashrc", "bashrc"), ("-rf", "rf"), ("a\"b\n`c`$(d).txt", "a_b__c___d_.txt"),
            ("", "file"), ("..", "file"), ("/", "file"), ("größe.md", "größe.md"), (".png", "png"),
        ] {
            assert_eq!(safe_name(name), want, "{:?}", name);
        }
        let long = safe_name(&format!("{}.jpeg", "ü".repeat(300)));
        assert!(long.len() <= NAME_MAX && long.ends_with("ü.jpeg"), "{}", long);
    }

    #[test]
    fn uploads_are_private_and_go_away() {
        let u = Uploads::default();
        let (id, path) = u.keep("a.txt", b"hello").unwrap();
        let (other, second) = u.keep("a.txt", b"two").unwrap();
        assert!(id != other && path != second && id.len() == 32);
        assert_eq!(u.find(&id), Some((path.clone(), "a.txt".into())));
        assert!(u.find("").is_none() && u.find("../x").is_none());
        let mode = |p: &std::path::Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let dir = path.parent().unwrap().parent().unwrap().to_path_buf();
        assert_eq!((mode(&path), mode(path.parent().unwrap()), mode(&dir)), (0o600, 0o700, 0o700));
        u.close();
        assert!(!dir.exists() && u.find(&id).is_none() && u.keep("b", b"").is_err());
    }
}
