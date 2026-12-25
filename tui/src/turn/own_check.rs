//! The fastest check that fits a changed source file: the one that everybody runs for that kind of project. kestrel runs it
//! itself before an answer about changed code, as a `bash` call like Qwen's own, so Qwen neither has to remember it nor
//! spends a request on asking for it.

use std::path::{Path, PathBuf};

/// Seconds until a check ends; a first build of a large project takes longer and is left to Qwen and the user.
const SECS: u32 = 60;

/// For the shell, in one piece.
fn quoted(p: &Path) -> String {
    format!("'{}'", p.to_string_lossy().replace('\'', "'\\''"))
}

/// The nearest folder above `file`, not above `top`, for which `fits`.
fn above<'a>(file: &'a Path, top: &Path, fits: impl Fn(&Path) -> bool) -> Option<&'a Path> {
    file.ancestors().skip(1).take_while(|d| d.starts_with(top)).find(|d| fits(d))
}

fn has_python_tests(dir: &Path) -> bool {
    let named = |d: &Path| {
        let names = std::fs::read_dir(d).into_iter().flatten().flatten().take(500);
        names.map(|f| f.file_name().to_string_lossy().into_owned()).any(|n| n.ends_with(".py") && (n.starts_with("test_") || n.ends_with("_test.py")))
    };
    named(dir) || named(&dir.join("tests")) || named(&dir.join("test"))
}

/// The command for this file in the project below `top`. None: nobody can tell without the user.
fn command_for(file: &Path, top: &Path) -> Option<String> {
    let there = |name: &'static str| move |d: &Path| d.join(name).is_file();
    let ending = file.extension()?.to_string_lossy().to_lowercase();
    let (dir, run) = match ending.as_str() {
        // --offline: a check downloads nothing
        "rs" => (above(file, top, there("Cargo.toml"))?, "cargo check --offline --quiet --message-format short".to_string()),
        "go" => (above(file, top, there("go.mod"))?, "GOFLAGS=-mod=readonly GOPROXY=off go vet ./...".to_string()),
        "ts" | "tsx" => (above(file, top, |d| d.join("tsconfig.json").is_file() && d.join("node_modules/.bin/tsc").is_file())?, "node_modules/.bin/tsc --noEmit".to_string()),
        "py" => {
            let dir = above(file, top, has_python_tests)?;
            // Python takes old bytecode for a file that changed twice in one second and kept its size, so none is read or left
            let tests = "export PYTHONDONTWRITEBYTECODE=1 PYTHONPYCACHEPREFIX=/dev/null/none; if python3 -c 'import pytest' 2>/dev/null; then T='pytest -q -x -p no:cacheprovider'; else T='unittest discover -b'; fi; python3 -m $T";
            (dir, tests.to_string())
        }
        "sh" => (file.parent()?, format!("bash -n {}", quoted(file))),
        _ => return None,
    };
    let run = if ending == "py" { format!("timeout {} bash -c {}", SECS, quoted(Path::new(&run))) } else { format!("timeout {} env {}", SECS, run) };
    Some(format!("cd {} && {}", quoted(dir), run))
}

/// One command for all these files; None if one of them has none, for a check of a part would say too much.
pub(super) fn command(files: &[PathBuf], top: &Path) -> Option<String> {
    let mut all: Vec<String> = Vec::new();
    for f in files {
        let c = command_for(f, top)?;
        if !all.contains(&c) {
            all.push(c);
        }
    }
    (!all.is_empty() && all.len() <= 3).then(|| all.iter().map(|c| format!("({})", c)).collect::<Vec<_>>().join(" && "))
}

/// Did it end by itself? 124: the time was up; 126 and 127: there is no such program.
pub(super) fn says_something(result: &str) -> bool {
    let end = result.trim_end().lines().last().unwrap_or_default();
    // pytest 5: it found no tests
    !["[exit code 124]", "[exit code 126]", "[exit code 127]", "[exit code 5]"].contains(&end) && !end.starts_with("[timed out") && super::edits::ran(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn each_kind_of_project_has_its_check() {
        let d = std::env::temp_dir().join(format!("kestrel-owncheck-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let put = |f: &str| {
            fs::create_dir_all(d.join(f).parent().unwrap()).unwrap();
            fs::write(d.join(f), "").unwrap();
            d.join(f)
        };
        put("r/Cargo.toml");
        put("p/tests/test_a.py");
        put("it's/x");
        let cmd = |files: &[&str]| command(&files.iter().map(|f| put(f)).collect::<Vec<_>>(), &d);
        let c = cmd(&["r/src/a.rs", "r/src/b.rs"]).unwrap();
        assert!(c.contains("/r' && timeout 60 env cargo check --offline") && c.matches("cargo").count() == 1, "{}", c);
        assert!(cmd(&["p/a.py"]).unwrap().contains("pytest -q -x"));
        assert!(cmd(&["it's/a.sh"]).unwrap().contains(r"it'\''s/a.sh'"));
        // nobody knows how: no tests, no project, a kind without a usual check, or only a part of the files
        for none in [&["q/a.py"][..], &["q/a.rs"], &["q/a.c"], &["r/src/a.rs", "q/a.c"], &[]] {
            assert_eq!(cmd(none), None, "{:?}", none);
        }
        // a project file above the working folder is not the user's present project
        assert_eq!(command(&[d.join("r/src/a.rs")], &d.join("r/src")), None);
        for (r, says) in [("ok", true), ("Error: x\n[exit code 101]", true), ("Error: \n[exit code 124]", false), ("Error: \n[exit code 127]", false), ("Error: the user declined this action", false)] {
            assert_eq!(says_something(r), says, "{}", r);
        }
        fs::remove_dir_all(&d).unwrap();
    }
}
