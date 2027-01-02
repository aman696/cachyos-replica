//! kestrel's settings: environment variables, and for some of them `settings.toml` in kestrel's data folder, which
//! `kestrel setup` (`setup.rs`) writes. Everything that reads such a variable asks `get`.

mod file;
mod find;
pub mod setup;

pub(crate) use find::is_ours;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

const PREFIX: &str = "KESTREL_";

/// kestrel's data folder: models.toml, mcp.toml, settings.toml, the chats.
pub fn data_dir() -> Option<PathBuf> {
    let dir = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    dir("XDG_DATA_HOME").or(dir("HOME").map(|h| h.join(".local/share"))).map(|d| d.join("kestrel"))
}

/// The value of the variable `key` ("KESTREL_…"), or else what settings.toml has for it. A variable that is set but empty
/// counts, too: it turns the line of the file off for this start. None: neither says anything.
pub fn get(key: &str) -> Option<OsString> {
    pick(std::env::var_os(key), || saved().ok()?.get(&file::name_of(key)?).map(OsString::from))
}

fn pick(env: Option<OsString>, saved: impl FnOnce() -> Option<OsString>) -> Option<OsString> {
    env.map_or_else(saved, Some).filter(|v| !v.is_empty())
}

/// The same as text.
pub fn text(key: &str) -> Option<String> {
    get(key).map(|v| v.to_string_lossy().into_owned())
}

/// What is wrong with settings.toml. Nothing of a wrong file is used.
pub fn problem() -> Option<String> {
    saved().err().map(|e| format!("{}. Until that is repaired nothing in this file is used; kestrel setup --check shows what works.", e))
}

/// Read again for each use, as a tool can be installed while kestrel runs.
fn saved() -> Result<file::File, String> {
    match data_dir().filter(|_| !cfg!(test)) {
        Some(d) => load(&d.join(file::NAME)),
        None => Ok(file::File::default()), // tests must not depend on the user's settings
    }
}

fn load(path: &Path) -> Result<file::File, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => file::parse(&text).map_err(|e| format!("{}: {}", path.display(), e)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(file::File::default()),
        Err(e) => Err(format!("{}: {}", path.display(), e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_variable_wins_also_when_it_is_empty() {
        let v = |s: &str| Some(OsString::from(s));
        assert_eq!(pick(v("/env"), || v("/file")), v("/env"));
        assert_eq!(pick(None, || v("/file")), v("/file"));
        assert_eq!(pick(v(""), || v("/file")), None, "off for this start");
        assert_eq!(pick(None, || None), None);
    }

    #[test]
    fn a_missing_file_is_no_problem_and_a_wrong_one_names_its_line() {
        let d = std::env::temp_dir().join(format!("kestrel-settings-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join(file::NAME);
        assert_eq!(load(&f), Ok(file::File::default()));
        std::fs::write(&f, "# mine\nwhisper_cli = nothing\n").unwrap();
        let e = load(&f).unwrap_err();
        assert!(e.contains("settings.toml: line 2: "), "{}", e);
        let _ = std::fs::remove_dir_all(d);
    }
}
