//! Which language server belongs to a file, where its program may come from, and which projects it may read.

use crate::json::{self, Val};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Kind {
    Rust,
    Python,
}

pub(crate) const KINDS: [Kind; 2] = [Kind::Rust, Kind::Python];

/// A project with more files than this gets no server: it would need too much memory, and not every file could be checked.
const FILES_MAX: usize = 20_000;
/// Folders that hold no code of the project itself.
const NOT_OURS: [&str; 7] = ["target", "node_modules", ".git", ".venv", "venv", "__pycache__", "site-packages"];
/// Files that change what the server knows about the project.
const PROJECT_FILES: [&str; 4] = ["Cargo.toml", "Cargo.lock", "pyproject.toml", "pyrightconfig.json"];

/// The files of a project, each with its time and size.
pub(super) type Files = BTreeMap<PathBuf, (SystemTime, u64)>;

impl Kind {
    pub(crate) fn of(file: &Path) -> Option<Kind> {
        match file.extension()?.to_str()? {
            "rs" => Some(Kind::Rust),
            "py" | "pyi" => Some(Kind::Python),
            _ => None,
        }
    }

    pub(crate) fn program(self) -> &'static str {
        match self {
            Kind::Rust => "rust-analyzer",
            Kind::Python => "pyright-langserver",
        }
    }

    pub(super) fn args(self) -> &'static [&'static str] {
        match self {
            Kind::Rust => &[],
            Kind::Python => &["--stdio"],
        }
    }

    /// For Qwen and the user.
    pub(super) fn name(self) -> &'static str {
        match self {
            Kind::Rust => "rust-analyzer",
            Kind::Python => "pyright",
        }
    }

    pub(super) fn language(self) -> &'static str {
        match self {
            Kind::Rust => "rust",
            Kind::Python => "python",
        }
    }

    /// Most memory it may take, in bytes.
    pub(super) fn memory(self) -> u64 {
        match self {
            Kind::Rust => 2 << 30,
            Kind::Python => 1 << 30,
        }
    }

    /// Does it say when it has read the project? Until then its errors are wrong, and reading takes many seconds.
    pub(super) fn tells_when_ready(self) -> bool {
        self == Kind::Rust
    }

    /// The project folder of a file. `top`: the folder the user works in. Never the home folder or one above it.
    pub(super) fn root(self, file: &Path, top: &Path, home: Option<&Path>) -> Option<PathBuf> {
        let inside = || file.ancestors().skip(1).take_while(|d| d.starts_with(top));
        let has = |d: &&Path, names: &[&str]| names.iter().any(|n| d.join(n).exists());
        let root = match self {
            // the last one: the workspace, not one crate of it
            Kind::Rust => inside().filter(|d| has(d, &["Cargo.toml"])).last()?,
            Kind::Python => inside().find(|d| has(d, &["pyproject.toml", "pyrightconfig.json", "setup.py", "setup.cfg", "requirements.txt", ".git"])).or(inside().next())?,
        };
        (!home.is_some_and(|h| h.starts_with(root))).then(|| root.to_path_buf())
    }

    /// What the server is set to. Rust: no build scripts and no macros of the project, because those are programs, and no
    /// `cargo check` of its own.
    pub(super) fn settings(self, root: &Path) -> Val {
        let text = match self {
            Kind::Rust => r#"{"cargo":{"buildScripts":{"enable":false,"rebuildOnSave":false}},"procMacro":{"enable":false,"attributes":{"enable":false}},"checkOnSave":false,
                "cachePriming":{"enable":false},"numThreads":2,"files":{"watcher":"client"},"diagnostics":{"enable":true,"experimental":{"enable":false},
                "disabled":["unresolved-proc-macro","proc-macro-disabled","macro-error","inactive-code","unlinked-file"]}}"#,
            Kind::Python => r#"{"analysis":{"typeCheckingMode":"basic","diagnosticMode":"openFilesOnly","autoSearchPaths":true,"useLibraryCodeForTypes":true,
                "diagnosticSeverityOverrides":{"reportOptionalMemberAccess":"none","reportOptionalSubscript":"none","reportOptionalIterable":"none","reportOptionalCall":"none",
                "reportOptionalOperand":"none","reportOptionalContextManager":"none","reportPossiblyUnbound":"none","reportMissingModuleSource":"none"}}}"#,
        };
        let mut v = json::parse(text).expect("static settings");
        let mut put = |path: &[&str], what: Val| {
            let mut at = &mut v;
            for k in path {
                let Val::Obj(m) = at else { return };
                at = m.entry(k.to_string()).or_insert(Val::Null);
            }
            *at = what;
        };
        let paths = |p: Vec<PathBuf>| Val::Arr(p.iter().map(|p| Val::Str(p.to_string_lossy().into_owned())).collect());
        match self {
            // named, so that it looks for no other kind of project file
            Kind::Rust => put(&["linkedProjects"], paths(vec![root.join("Cargo.toml")])),
            Kind::Python => put(&["analysis", "extraPaths"], paths(packages(root))),
        }
        v
    }

    /// Does the server know this kind of error well enough? Without macros it does not see the methods that they make.
    pub(super) fn trusts(self, code: &str, root: &Path) -> bool {
        let made_by_macros = ["E0599", "unresolved-method", "unresolved-assoc-item", "unresolved-field", "E0609"].contains(&code);
        !(self == Kind::Rust && made_by_macros && std::fs::read_to_string(root.join("Cargo.lock")).is_ok_and(|l| l.contains("name = \"proc-macro2\"")))
    }
}

/// The packages of the project's own Python environment: only read. Its `python` is never started.
fn packages(root: &Path) -> Vec<PathBuf> {
    let libs = [".venv", "venv"].iter().filter(|v| root.join(v).join("pyvenv.cfg").is_file()).filter_map(|v| std::fs::read_dir(root.join(v).join("lib")).ok());
    libs.flatten().flatten().map(|e| e.path().join("site-packages")).filter(|p| p.is_dir()).collect()
}

/// The folders of PATH that hold no programs of a project: none inside of `projects`, no `node_modules` and no Python
/// environment. The server gets the same ones, because it calls `cargo` or `python` itself.
pub(super) fn safe_path(path: &OsStr, projects: &[&Path]) -> OsString {
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let projects: Vec<PathBuf> = projects.iter().map(|p| real(p)).collect();
    let safe = |d: &PathBuf| {
        let there = real(d);
        d.is_absolute()
            && !projects.iter().any(|p| there.starts_with(p) || d.starts_with(p))
            && !there.components().any(|c| c.as_os_str() == "node_modules")
            && !there.parent().is_some_and(|p| p.join("pyvenv.cfg").exists())
    };
    std::env::join_paths(std::env::split_paths(path).filter(safe)).unwrap_or_default()
}

/// The program in these folders. None if it leads into the project after all, or if somebody else could change it.
pub(super) fn find(name: &str, path: &OsStr, projects: &[&Path]) -> Option<PathBuf> {
    let p = crate::mcp::on_path_in(path, name)?;
    let real = p.canonicalize().ok()?;
    let inside = projects.iter().any(|d| real.starts_with(d.canonicalize().unwrap_or_else(|_| d.to_path_buf())));
    (!inside && crate::settings::is_ours(&p).is_ok()).then_some(p)
}

/// The files of the project, or why no server may read it: with build scripts and macros off, these files could still make
/// cargo or rust-analyzer start a program that the project names.
pub(super) fn files(kind: Kind, root: &Path, home: Option<&Path>) -> Result<Files, String> {
    let mut all = Files::new();
    let walk = ignore::WalkBuilder::new(root).standard_filters(false).filter_entry(|e| !e.file_name().to_str().is_some_and(|n| NOT_OURS.contains(&n))).build();
    for (i, e) in walk.flatten().enumerate() {
        if i >= FILES_MAX {
            return Err(format!("this project has more than {} files", FILES_MAX));
        }
        let name = e.file_name().to_string_lossy();
        if kind == Kind::Rust {
            may_start_programs(e.path())?;
        }
        if Kind::of(e.path()) == Some(kind) || PROJECT_FILES.contains(&name.as_ref()) {
            if let Ok(m) = e.metadata() {
                all.insert(e.path().to_path_buf(), (m.modified().unwrap_or(SystemTime::UNIX_EPOCH), m.len()));
            }
        }
    }
    if kind == Kind::Rust {
        // cargo and rustup look above the project, too; what is in the home folder itself is the user's
        for d in root.ancestors().skip(1).take_while(|d| Some(*d) != home) {
            for f in [".cargo/config.toml", ".cargo/config", "rust-toolchain.toml", "rust-toolchain"] {
                may_start_programs(&d.join(f))?;
            }
        }
    }
    Ok(all)
}

fn may_start_programs(file: &Path) -> Result<(), String> {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let words: &[&str] = match name.as_ref() {
        // its settings win over ours, and can name commands
        "rust-analyzer.toml" | ".rust-analyzer.toml" if file.symlink_metadata().is_ok() => return Err(format!("the project has a {}, which could start programs", name)),
        "config" | "config.toml" if file.parent().is_some_and(|d| d.ends_with(".cargo")) => &["rustc", "wrapper", "include", "\\"],
        "rust-toolchain" | "rust-toolchain.toml" => &["path", "\\"],
        _ => return Ok(()),
    };
    match std::fs::read(file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Ok(t) if !words.iter().any(|w| String::from_utf8_lossy(&t).contains(w)) => Ok(()),
        _ => Err(format!("{} could make cargo start other programs", file.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::tests::tmpdir;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn put(d: &Path, f: &str, text: &str) -> PathBuf {
        let p = d.join(f);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, text).unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    #[test]
    fn the_project_of_a_file() {
        let d = tmpdir("lsp-root");
        for f in ["w/Cargo.toml", "w/a/Cargo.toml", "p/pyproject.toml", "x/y.py", "Cargo.toml"] {
            put(&d, f, "");
        }
        let root = |k: Kind, f: &str, top: &str, home: &str| k.root(&d.join(f), &d.join(top), Some(&d.join(home))).map(|r| r.strip_prefix(&d).unwrap().to_str().unwrap().to_string());
        assert_eq!(root(Kind::Rust, "w/a/src/l.rs", "w", "none").as_deref(), Some("w"));
        assert_eq!(root(Kind::Rust, "w/a/src/l.rs", "w/a", "none").as_deref(), Some("w/a"), "nothing above the folder the user works in");
        assert_eq!(root(Kind::Rust, "w/a/src/l.rs", "p", "none"), None);
        assert_eq!(root(Kind::Python, "p/a/b.py", "p", "none").as_deref(), Some("p"));
        assert_eq!(root(Kind::Python, "x/y.py", "", "none").as_deref(), Some("x"));
        // the home folder is no project
        assert_eq!(root(Kind::Rust, "w/a/src/l.rs", "", ""), None);
        assert_eq!(root(Kind::Python, "y.py", "", "home"), None);
        assert_eq!((Kind::of(Path::new("a.c")), Kind::of(Path::new("rs"))), (None, None));
    }

    #[test]
    fn no_program_from_a_project() {
        let d = tmpdir("lsp-find");
        let name = Kind::Python.program();
        for f in ["good", "proj/bin", "proj/node_modules/.bin", "other/node_modules/.bin", "env/bin", "open"] {
            put(&d, &format!("{}/{}", f, name), "");
        }
        put(&d, "env/pyvenv.cfg", "");
        fs::create_dir_all(d.join("links")).unwrap();
        std::os::unix::fs::symlink(d.join("proj/bin").join(name), d.join("links").join(name)).unwrap();
        std::os::unix::fs::symlink(d.join("proj/bin"), d.join("linked")).unwrap();
        fs::set_permissions(d.join("open").join(name), fs::Permissions::from_mode(0o777)).unwrap();
        let proj = d.join("proj");
        let find_in = |dirs: &[&str]| {
            let path = std::env::join_paths(dirs.iter().map(|p| if *p == "." { PathBuf::from(".") } else { d.join(p) })).unwrap();
            find(name, &safe_path(&path, &[&proj]), &[&proj])
        };
        for bad in ["proj/bin", "proj/node_modules/.bin", "other/node_modules/.bin", "env/bin", "links", "linked", "open", ".", "none"] {
            assert_eq!(find_in(&[bad]), None, "{}", bad);
        }
        assert_eq!(find_in(&["proj/bin", "env/bin", "linked", ".", "good"]), Some(d.join("good").join(name)));
    }

    #[test]
    fn a_project_that_names_programs_is_refused() {
        let d = tmpdir("lsp-risk").canonicalize().unwrap();
        put(&d, "p/Cargo.toml", "");
        put(&d, "p/src/a.rs", "");
        put(&d, "p/target/b.rs", "");
        put(&d, "p/.cargo/config.toml", "[build]\njobs = 2\nrustflags = [\"-O\"]\n");
        put(&d, "p/rust-toolchain.toml", "[toolchain]\nchannel = \"stable\"\n");
        put(&d, "home/.cargo/config.toml", "[build]\nrustc-wrapper = \"sccache\"");
        let get = |root: &str| files(Kind::Rust, &d.join(root), Some(&d.join("home")));
        assert_eq!(get("p").unwrap().keys().map(|p| p.strip_prefix(d.join("p")).unwrap().to_str().unwrap()).collect::<Vec<_>>(), ["Cargo.toml", "src/a.rs"]);
        for (f, text) in [
            ("p/.cargo/config.toml", "[build]\nrustc-wrapper = \"./x\""), ("p/.cargo/config", "build.rustc = './x'"), ("p/.cargo/config.toml", "build.\"r\\u0075stc\" = './x'"), ("p/rust-toolchain", "[toolchain]\npath = \"x\""),
            ("p/rust-analyzer.toml", ""), ("p/sub/.rust-analyzer.toml", ""), (".cargo/config.toml", "build.rustc = './x'"),
        ] {
            let old = fs::read_to_string(d.join(f)).ok();
            put(&d, f, text);
            assert!(get("p").is_err(), "{} {}", f, text);
            match old {
                Some(t) => fs::write(d.join(f), t).unwrap(),
                None => fs::remove_file(d.join(f)).unwrap(),
            }
        }
        // the user's own settings, above the project
        put(&d, "home/p/Cargo.toml", "");
        assert!(get("p").is_ok() && get("home/p").is_ok());
        // python reads none of these
        put(&d, "p/rust-analyzer.toml", "");
        assert!(files(Kind::Python, &d.join("p"), None).is_ok());
    }

    #[test]
    fn rust_analyzer_may_run_nothing_of_the_project() {
        let v = Kind::Rust.settings(Path::new("/p"));
        let off = |path: &[&str]| path.iter().try_fold(&v, |v, k| v.get(k)).and_then(Val::as_bool) == Some(false);
        assert!(off(&["cargo", "buildScripts", "enable"]) && off(&["procMacro", "enable"]) && off(&["checkOnSave"]) && off(&["cachePriming", "enable"]));
        assert_eq!(v.get("linkedProjects").unwrap().to_json(), r#"["/p/Cargo.toml"]"#);
    }

    #[test]
    fn a_python_environment_is_only_read() {
        let d = tmpdir("lsp-venv");
        put(&d, ".venv/pyvenv.cfg", "");
        put(&d, ".venv/lib/python3.14/site-packages/x.py", "");
        put(&d, "venv/lib/python3.14/site-packages/x.py", "");
        let v = Kind::Python.settings(&d).to_json();
        assert!(v.contains(".venv/lib/python3.14/site-packages\"]") && !v.contains("/venv/lib") && !v.contains("pythonPath"), "{}", v);
    }

    #[test]
    fn methods_that_macros_make_are_no_error() {
        let d = tmpdir("lsp-macros");
        assert!(Kind::Rust.trusts("E0599", &d));
        put(&d, "Cargo.lock", "[[package]]\nname = \"proc-macro2\"\n");
        assert!(!Kind::Rust.trusts("E0599", &d) && Kind::Rust.trusts("E0308", &d) && Kind::Python.trusts("E0599", &d));
    }
}
