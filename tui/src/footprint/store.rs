//! The folder of the dossiers: only for the user, outside every git repository, and nothing else of kestrel reads it. The VM
//! modes have a folder of their own inside, so that dark web text never shows up in laptop mode.

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Err: this data folder may not hold a dossier. Nothing is made.
pub fn check(data: &Path) -> Result<(), String> {
    // the folder may not be there yet: look from what is
    let there = data.ancestors().find_map(|p| fs::canonicalize(p).ok()).ok_or("There is no data folder.")?;
    match there.ancestors().chain(data.ancestors()).any(|p| fs::symlink_metadata(p.join(".git")).is_ok()) {
        true => Err("Not started: kestrel's data folder is inside a git repository, and a dossier must never get into one.".into()),
        false => Ok(()),
    }
}

/// The folder, made if it is missing, and really a folder and not a link.
fn folder(data: &Path, vm: bool) -> Result<PathBuf, String> {
    check(data)?;
    let mut dir = data.join("footprints");
    DirBuilder::new().recursive(true).mode(0o700).create(data).map_err(|e| e.to_string())?;
    for more in [None, vm.then_some("vm")] {
        dir = more.map_or(dir.clone(), |m| dir.join(m));
        match DirBuilder::new().mode(0o700).create(&dir) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e.to_string()),
            _ => {}
        }
        if !fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
            return Err(format!("{} is not a plain folder.", dir.display()));
        }
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    }
    Ok(dir)
}

fn write(file: &Path, text: &str) -> Result<(), String> {
    // never an existing file, and so no link
    let f = OpenOptions::new().write(true).create_new(true).mode(0o600).open(file);
    f.and_then(|mut f| f.write_all(text.as_bytes())).map_err(|e| format!("{}: {}", file.display(), e))
}

/// Returns the file to read. `time`: digits and dashes; the name says nothing about the person.
pub fn save(data: &Path, vm: bool, time: &str, md: &str, json: &str) -> Result<PathBuf, String> {
    let dir = folder(data, vm)?;
    let free = |id: &String| ["md", "json"].iter().all(|e| fs::symlink_metadata(dir.join(format!("{}.{}", id, e))).is_err());
    let id = (1..100).map(|n| if n == 1 { time.to_string() } else { format!("{}-{}", time, n) }).find(free).ok_or("too many dossiers at once")?;
    let file = dir.join(format!("{}.md", id));
    let res = write(&dir.join(format!("{}.json", id)), json).and_then(|()| write(&file, md));
    if res.is_err() {
        let _ = delete(data, vm, &id);
    }
    res.map(|()| file)
}

fn is_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit() || b == b'-')
}

/// The names of the dossiers of this mode, the newest first.
pub fn list(data: &Path, vm: bool) -> Vec<String> {
    let dir = data.join(if vm { "footprints/vm" } else { "footprints" });
    let names = fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|e| e.file_name().into_string().ok());
    let mut ids: Vec<String> = names.filter_map(|n| n.strip_suffix(".json").filter(|i| is_id(i)).map(str::to_string)).collect();
    ids.sort_by(|a, b| b.cmp(a));
    ids
}

fn path(data: &Path, vm: bool, id: &str, end: &str) -> Result<PathBuf, String> {
    if !is_id(id) {
        return Err("There is no such dossier.".into());
    }
    Ok(data.join(if vm { "footprints/vm" } else { "footprints" }).join(format!("{}.{}", id, end)))
}

pub fn read(data: &Path, vm: bool, id: &str, end: &str) -> Result<String, String> {
    let p = path(data, vm, id, end)?;
    if !fs::symlink_metadata(&p).is_ok_and(|m| m.is_file()) {
        return Err("This dossier is not there any more.".into());
    }
    fs::read_to_string(p).map_err(|e| e.to_string())
}

/// Really removes the files; there is no trash for them.
pub fn delete(data: &Path, vm: bool, id: &str) -> Result<(), String> {
    for end in ["md", "json"] {
        match fs::remove_file(path(data, vm, id, end)?) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("Not deleted: {}", e)),
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("kestrel-footstore-{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn files_are_private_from_the_start_and_go_for_good() {
        let d = temp("modes");
        let mode = |p: PathBuf| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let f = save(&d, false, "20260102-030405", "MD", "{}").unwrap();
        assert_eq!((mode(f.clone()), mode(f.with_extension("json")), mode(d.join("footprints"))), (0o600, 0o600, 0o700));
        fs::set_permissions(d.join("footprints"), fs::Permissions::from_mode(0o755)).unwrap();
        assert_ne!(save(&d, false, "20260102-030405", "TWO", "{}").unwrap(), f, "never over an old one");
        assert_eq!(mode(d.join("footprints")), 0o700, "made private again");
        save(&d, true, "20260102-030406", "VM", "{}").unwrap();
        assert_eq!((mode(d.join("footprints/vm")), list(&d, true), list(&d, false).len()), (0o700, vec!["20260102-030406".into()], 2));
        assert_eq!(read(&d, false, "20260102-030405", "md").unwrap(), "MD");
        assert!(read(&d, false, "20260102-030406", "md").is_err(), "that of a VM mode stays there");
        assert!(read(&d, false, "../../x", "md").is_err() && delete(&d, false, "vm/20260102-030406").is_err());
        for id in list(&d, false) {
            delete(&d, false, &id).unwrap();
        }
        assert_eq!(fs::read_dir(d.join("footprints")).unwrap().count(), 1, "only the folder of the VM modes");
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn no_links_and_no_repository() {
        let d = temp("links");
        fs::create_dir_all(d.join("data")).unwrap();
        fs::create_dir_all(d.join("else")).unwrap();
        std::os::unix::fs::symlink(d.join("else"), d.join("data/footprints")).unwrap();
        assert!(save(&d.join("data"), false, "1", "x", "x").is_err());
        assert_eq!(fs::read_dir(d.join("else")).unwrap().count(), 0);
        fs::remove_file(d.join("data/footprints")).unwrap();
        save(&d.join("data"), false, "1", "x", "x").unwrap();
        fs::write(d.join("secret"), "S").unwrap();
        fs::remove_file(d.join("data/footprints/1.md")).unwrap();
        std::os::unix::fs::symlink(d.join("secret"), d.join("data/footprints/1.md")).unwrap();
        assert!(read(&d.join("data"), false, "1", "md").is_err());
        fs::create_dir(d.join(".git")).unwrap();
        for data in [d.join("data"), d.join("not/there/yet")] {
            assert!(save(&data, false, "2", "x", "x").unwrap_err().contains("git repository"));
        }
        assert!(!d.join("not").exists());
        fs::remove_dir_all(d).unwrap();
    }
}
