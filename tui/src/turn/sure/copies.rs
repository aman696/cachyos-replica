//! Copies of the project in which Qwen may try things: whole, bounded, and gone at the end.

use crate::agent;
use std::collections::BTreeMap;
use std::fs;
use std::hash::{DefaultHasher, Hasher};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

const MAX_BYTES: u64 = 200 * 1024 * 1024;
const MAX_FILES: usize = 20_000;

/// The folder of one `/sure`; removed when this goes out of scope, however the work ends. It lies with the long output of
/// this kestrel, so that the next one removes it if this one is killed.
pub(super) struct Copies {
    base: PathBuf,
    made: usize,
}

/// One copy: where it is, and the files that were copied with the hash of each.
pub(super) struct Copy {
    pub(super) root: PathBuf,
    pub(super) files: BTreeMap<PathBuf, u64>,
}

/// None: it cannot be read, or is no file.
pub(super) fn hash_of(p: &Path) -> Option<u64> {
    let meta = fs::symlink_metadata(p).ok()?;
    let mut h = DefaultHasher::new();
    if meta.is_symlink() {
        h.write(fs::read_link(p).ok()?.as_os_str().as_encoded_bytes());
    } else {
        h.write(&fs::read(p).ok()?);
    }
    Some(h.finish())
}

impl Copies {
    pub(super) fn new() -> Result<Copies, String> {
        static N: AtomicUsize = AtomicUsize::new(0);
        let folder = agent::output_folder().ok_or("there is no folder for a copy of the project")?;
        let failed = |e: std::io::Error| format!("no folder for a copy of the project: {}", e);
        fs::DirBuilder::new().recursive(true).mode(0o700).create(&folder).map_err(failed)?;
        let base = folder.canonicalize().map_err(failed)?.join(format!("sure-{}", N.fetch_add(1, Ordering::SeqCst)));
        fs::DirBuilder::new().mode(0o700).create(&base).map_err(failed)?; // an error if it is there: only own folders are removed
        Ok(Copies { base, made: 0 })
    }

    /// For what builds leave behind: the same for all copies, so that the second one builds faster.
    pub(super) fn build_folder(&self) -> PathBuf {
        self.base.join("build")
    }

    /// Copy what git does not ignore, and `node_modules`, without which nothing of JavaScript runs.
    pub(super) fn copy(&mut self, from: &Path, stop: &AtomicBool) -> Result<Copy, String> {
        self.made += 1;
        let root = self.base.join(format!("try-{}", self.made));
        let mut copy = Copy { root: root.clone(), files: BTreeMap::new() };
        fs::create_dir(&root).map_err(|e| e.to_string())?;
        let mut bytes = 0;
        let own = self.base.clone();
        let project = ignore::WalkBuilder::new(from).hidden(false).require_git(false).parents(true).filter_entry(move |e| e.file_name() != ".git" && e.path() != own).build();
        let modules = from.join("node_modules");
        let modules = modules.is_dir().then(|| ignore::WalkBuilder::new(&modules).standard_filters(false).build());
        for e in project.chain(modules.into_iter().flatten()).flatten() {
            if stop.load(Ordering::SeqCst) {
                return Err("stopped".into());
            }
            let (Ok(rel), Some(kind)) = (e.path().strip_prefix(from), e.file_type()) else { continue };
            let to = root.join(rel);
            if kind.is_dir() {
                fs::create_dir_all(&to).map_err(|e| format!("{}: {}", rel.display(), e))?;
                continue;
            }
            if !kind.is_file() && !kind.is_symlink() {
                continue; // sockets and the like
            }
            bytes += e.metadata().map_or(0, |m| m.len());
            if bytes > MAX_BYTES || copy.files.len() == MAX_FILES {
                return Err(format!("this project is too large to try things in a copy (more than {} MB or {} files that git does not ignore)", MAX_BYTES / 1024 / 1024, MAX_FILES));
            }
            let there = put(e.path(), &to, from, kind.is_symlink()).map_err(|e| format!("{}: {}", rel.display(), e))?;
            // not of what is installed: it takes long, and nobody writes there
            if there && !rel.starts_with("node_modules") {
                copy.files.insert(rel.to_path_buf(), hash_of(&to).unwrap_or_default());
            }
        }
        Ok(copy)
    }
}

/// A link inside the project stays one if it is relative. Any other becomes what it points to: through a link into the
/// real project or out of it, a change in the copy would be one of the user's files. False: a link that is left out.
fn put(from: &Path, to: &Path, project: &Path, link: bool) -> std::io::Result<bool> {
    if let Some(dir) = to.parent() {
        fs::create_dir_all(dir)?;
    }
    if link {
        let target = fs::read_link(from)?;
        let inside = target.is_relative() && from.canonicalize().is_ok_and(|p| p.starts_with(project));
        if inside {
            return std::os::unix::fs::symlink(target, to).map(|()| true);
        }
        if !from.is_file() {
            return Ok(false); // a folder elsewhere, or nothing
        }
    }
    fs::copy(from, to)?;
    let mode = fs::metadata(to)?.permissions().mode();
    fs::set_permissions(to, fs::Permissions::from_mode(mode | 0o600)).map(|()| true) // so that Qwen can change it
}

impl Drop for Copies {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
        if self.base.exists() {
            // a test can leave a folder that nobody may write in
            for e in ignore::WalkBuilder::new(&self.base).standard_filters(false).follow_links(false).build().flatten().filter(|e| e.file_type().is_some_and(|t| t.is_dir())) {
                let _ = fs::set_permissions(e.path(), fs::Permissions::from_mode(0o700));
            }
            let _ = fs::remove_dir_all(&self.base);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn a_copy_is_whole_separate_and_gone_at_the_end() {
        let d = std::env::temp_dir().join(format!("kestrel-surecopy-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        for f in ["p/.git/config", "p/src/a.py", "p/.env.example", "p/build/big.bin", "p/node_modules/x/i.js", "outside.txt", "out/x"] {
            fs::create_dir_all(d.join(f).parent().unwrap()).unwrap();
            fs::write(d.join(f), f).unwrap();
        }
        let p = d.join("p").canonicalize().unwrap();
        fs::write(p.join(".gitignore"), "build/\nnode_modules/\n").unwrap();
        fs::write(p.join("run.sh"), "").unwrap();
        fs::set_permissions(p.join("run.sh"), fs::Permissions::from_mode(0o555)).unwrap();
        symlink("src/a.py", p.join("in.py")).unwrap();
        symlink(p.join("src/a.py"), p.join("abs.py")).unwrap();
        symlink("../outside.txt", p.join("out.txt")).unwrap();
        symlink("../out", p.join("outdir")).unwrap();
        let no = AtomicBool::new(false);
        let mut c = Copies::new().unwrap();
        let (a, b) = (c.copy(&p, &no).unwrap(), c.copy(&p, &no).unwrap());
        assert!(a.root != b.root && a.files == b.files);
        let names: Vec<&str> = a.files.keys().map(|f| f.to_str().unwrap()).collect();
        assert_eq!(names, [".env.example", ".gitignore", "abs.py", "in.py", "out.txt", "run.sh", "src/a.py"]);
        assert!(a.root.join("node_modules/x/i.js").is_file() && !a.root.join(".git").exists() && !a.root.join("build").exists() && !a.root.join("outdir").exists());
        assert!(a.root.join("in.py").is_symlink() && !a.root.join("abs.py").is_symlink() && !a.root.join("out.txt").is_symlink());
        assert_eq!(fs::metadata(a.root.join("run.sh")).unwrap().permissions().mode() & 0o777, 0o755);
        for f in ["abs.py", "out.txt", "in.py"] {
            fs::write(a.root.join(f), "changed").unwrap();
        }
        assert_eq!((fs::read_to_string(p.join("src/a.py")).unwrap(), fs::read_to_string(d.join("outside.txt")).unwrap()), ("p/src/a.py".into(), "outside.txt".into()));
        assert!(b.files.iter().all(|(f, h)| hash_of(&b.root.join(f)) == Some(*h)) && hash_of(&a.root.join("src/a.py")) != Some(a.files[Path::new("src/a.py")]));
        fs::set_permissions(a.root.join("src"), fs::Permissions::from_mode(0o500)).unwrap();
        let base = c.base.clone();
        drop(c);
        assert!(!base.exists() && p.join("src/a.py").is_file());
        assert!(Copies::new().unwrap().copy(&p, &AtomicBool::new(true)).is_err_and(|e| e == "stopped"));
        fs::remove_dir_all(d).unwrap();
    }
}
