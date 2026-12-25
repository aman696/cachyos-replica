//! The user's own tests: the command that runs them, which files belong to them, and whether they passed.

use crate::json::{self, Val};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Tests {
    pub(super) command: String,
    /// What is copied: the whole repository, or the working folder.
    pub(super) root: PathBuf,
    /// Where the command runs.
    pub(super) dir: PathBuf,
}

/// How test commands begin.
const RUNNERS: &[&str] = &[
    "cargo test", "cargo nextest", "pytest", "py.test", "python -m pytest", "python3 -m pytest", "python -m unittest", "python3 -m unittest", "go test", "npm test", "npm run test", "pnpm test", "yarn test",
    "node --test", "make test", "make check", "just test", "ctest", "bats", "tox", "nox", "mvn test", "gradle test", "./gradlew test", "dotnet test", "zig build test", "mix test", "rspec", "bundle exec rspec",
];

fn begins_with_runner(s: &str) -> bool {
    RUNNERS.iter().any(|r| s.strip_prefix(r).is_some_and(|rest| rest.is_empty() || rest.starts_with(|c: char| c.is_whitespace() || ".,)?!".contains(c))))
}

/// The command that the user names: after "tests:", in backticks, or as a known command among the words.
fn named(q: &str) -> Option<String> {
    let after = q.lines().find_map(|l| {
        let at = l.to_ascii_lowercase().find("tests:").filter(|at| *at == 0 || l[..*at].ends_with(char::is_whitespace))?;
        Some(l[at + "tests:".len()..].trim().trim_matches('`').trim().to_string()).filter(|c| !c.is_empty())
    });
    let ticks = || q.split('`').skip(1).step_by(2).map(str::trim).find(|c| begins_with_runner(c) || (c.contains("test") && (c.starts_with("./") || c.starts_with("bash ") || c.starts_with("sh ") || c.starts_with("python"))));
    let plain = || {
        let starts = q.char_indices().filter(|(i, _)| *i == 0 || q[..*i].ends_with(|c: char| c.is_whitespace() || c == '(')).map(|(i, _)| &q[i..]);
        let (rest, runner) = starts.filter_map(|s| RUNNERS.iter().find(|r| begins_with_runner(s) && s.starts_with(*r)).map(|r| (s, *r))).next()?;
        // its arguments: what looks like an option, a path or a name of code
        let args = rest.lines().next()?[runner.len()..].split_whitespace().map(|w| w.trim_end_matches([',', ')', '?', '!']).trim_end_matches('.')).take_while(|w| w.starts_with('-') || w.contains(['/', '_', ':']) || w.contains(".py"));
        let args = args.filter(|_| rest[runner.len()..].starts_with(char::is_whitespace));
        Some(std::iter::once(runner).chain(args).collect::<Vec<_>>().join(" "))
    };
    after.or_else(|| ticks().map(str::to_string)).or_else(plain)
}

fn python_test(name: &str) -> bool {
    name.ends_with(".py") && (name.starts_with("test_") || name.ends_with("_test.py"))
}

/// The usual command for the project in this folder.
fn usual(dir: &Path) -> Option<String> {
    let text = |f: &str| fs::read_to_string(dir.join(f)).unwrap_or_default();
    let has = |f: &str| dir.join(f).is_file();
    let target = |t: &str| ["Makefile", "makefile", "GNUmakefile"].iter().any(|m| text(m).lines().any(|l| l.strip_prefix(t).is_some_and(|r| r.starts_with(':'))));
    if target("test") {
        return Some("make test".into());
    }
    if has("Cargo.toml") {
        return Some("cargo test".into());
    }
    if has("go.mod") {
        return Some("go test ./...".into());
    }
    let script = json::parse(&text("package.json")).ok().and_then(|p| p.get("scripts").and_then(|s| s.get_str("test").map(str::to_string)));
    if script.is_some_and(|s| !s.contains("no test specified")) {
        return Some("npm test --silent".into());
    }
    let names = |d: &Path| -> Vec<String> { fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect() };
    let folder = ["tests", "test"].into_iter().find(|t| names(&dir.join(t)).iter().any(|n| python_test(n)));
    if folder.is_none() && !names(dir).iter().any(|n| python_test(n)) {
        return None;
    }
    if can_import("pytest") {
        return Some("python3 -m pytest -q".into());
    }
    // it finds a folder without __init__.py only when that is named
    Some(folder.map_or("python3 -m unittest".into(), |t| format!("python3 -m unittest discover -s {} -t {}", t, if dir.join(t).join("__init__.py").is_file() { "." } else { t })))
}

fn can_import(module: &str) -> bool {
    std::process::Command::new("python3").args(["-I", "-c", &format!("import {}", module)]).output().is_ok_and(|o| o.status.success())
}

/// Is `dir` the user's home, or a folder that holds it? That is never copied.
fn too_wide(dir: &Path, home: Option<&Path>) -> bool {
    home.is_some_and(|h| h.starts_with(dir)) || dir.parent().is_none()
}

/// The tests of the folder in which the user works, or None.
pub(super) fn find(question: &str, cwd: &Path) -> Option<Tests> {
    find_in(question, cwd, std::env::var_os("HOME").map(PathBuf::from).as_deref())
}

fn find_in(question: &str, cwd: &Path, home: Option<&Path>) -> Option<Tests> {
    let (cwd, home) = (cwd.canonicalize().ok()?, home.and_then(|h| h.canonicalize().ok()));
    if too_wide(&cwd, home.as_deref()) {
        return None;
    }
    let root = cwd.ancestors().take_while(|d| !too_wide(d, home.as_deref())).find(|d| d.join(".git").exists()).unwrap_or(&cwd).to_path_buf();
    if let Some(command) = named(question) {
        return Some(Tests { command, root, dir: cwd });
    }
    let (dir, command) = usual(&cwd).map(|c| (cwd.clone(), c)).or_else(|| usual(&root).map(|c| (root.clone(), c)))?;
    Some(Tests { command, root, dir })
}

/// Files that decide how other programs start or how tests are found: a new one could make any test pass.
const HOOKS: &[&str] = &["conftest.py", "pytest.py", "unittest.py", "sitecustomize.py", "usercustomize.py", "pytest.ini", "tox.ini", "setup.cfg", ".coveragerc", "noxfile.py", "nextest.toml"];
/// They say what the tests run, besides other things. They stay as they are if there are any.
const DRIVERS: &[&str] = &["Makefile", "makefile", "GNUmakefile", "justfile", "package.json", "CMakeLists.txt", "build.zig", "pom.xml", "build.gradle"];

/// Does this file belong to the tests? `rel`: its path in the project.
pub(super) fn is_test_file(rel: &Path, command: &str) -> bool {
    let name = rel.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let folder = rel.parent().is_some_and(|p| p.components().any(|c| ["tests", "test", "__tests__", "spec", "testdata", "fixtures", "__snapshots__"].iter().any(|t| c.as_os_str() == *t)));
    let stem = name.split('.').next().unwrap_or("");
    let by_name = stem.starts_with("test_") || stem.ends_with("_test") || stem.ends_with("_spec") || stem == "tests" || stem == "test" || name.contains(".test.") || name.contains(".spec.") || stem.ends_with("Test") || stem.ends_with("Tests");
    let in_command = command.split_whitespace().any(|w| !w.starts_with('-') && Path::new(w.trim_start_matches("./")) == rel);
    let by_driver = DRIVERS.contains(&name.as_str()) || (name == "pyproject.toml" && command.contains("pytest")) || (rel.starts_with(".cargo"));
    folder || by_name || in_command || by_driver || HOOKS.contains(&name.as_str())
}

/// The tests inside of a Rust file, and all below them.
pub(super) fn inline_tests(rel: &Path, text: &str) -> Option<String> {
    if rel.extension().is_none_or(|e| e != "rs") {
        return None;
    }
    let module = |rest: &str| rest.trim_start().strip_prefix("mod ").and_then(|m| m.lines().next()).is_some_and(|l| l.contains('{'));
    text.match_indices("#[cfg(test)]").find(|(i, m)| module(&text[i + m.len()..])).map(|(i, _)| text[i..].to_string())
}

/// Did they pass? `out`: what `bash` gave. The exit code is not enough: a program that ends early, or no test at all,
/// gives 0 as well.
pub(super) fn passed(command: &str, out: &str) -> Result<(), String> {
    if out.starts_with("Error") {
        return Err(why(out));
    }
    let any = |mark: &str| out.lines().any(|l| l.contains(mark));
    let number_before = |mark: &str| out.lines().filter_map(|l| l.split(mark).next().filter(|b| b.len() < l.len())?.split_whitespace().last()?.parse::<usize>().ok()).sum::<usize>();
    let proof = if command.contains("pytest") || command.contains("py.test") {
        number_before(" passed") > 0
    } else if command.contains("unittest") {
        any("Ran ") && !any("Ran 0 tests") && out.lines().any(|l| l == "OK" || l.starts_with("OK ("))
    } else if command.contains("cargo test") {
        number_before(" passed;") > 0
    } else if command.contains("go test") {
        out.lines().any(|l| l.starts_with("ok ") && !l.contains("[no tests to run]"))
    } else if command.contains("node --test") {
        !any("# tests 0") && !any("ℹ tests 0")
    } else {
        true
    };
    if proof { Ok(()) } else { Err("the command ended well, but it reported no test that passed".into()) }
}

/// One or two lines that say why the tests failed.
fn why(out: &str) -> String {
    let lines: Vec<&str> = out.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with("[exit code")).collect();
    let tells = |l: &&&str| ["Error:", "error:", "error[", "FAILED", "FAIL:", "panicked at", "assertion", "AssertionError", "left:", "right:", "expected", "Expected", "timed out", "✖", "not ok"].iter().any(|m| l.trim_start_matches("Error: ").contains(m));
    let mut picked: Vec<&str> = lines.iter().filter(tells).take(3).copied().collect();
    if picked.is_empty() {
        picked = lines[lines.len().saturating_sub(2)..].to_vec();
    }
    if picked == ["Error: (no output)"] {
        picked = vec!["they failed and printed nothing"];
    }
    if out.trim_end().ends_with("[timed out]") {
        picked = vec!["the tests did not end in time"];
    }
    super::report::line(&picked.join(" | "))
}

/// The command is not there, or a program that it needs is not.
pub(super) fn cannot_start(out: &str) -> bool {
    out.trim_end().ends_with("[exit code 127]") || out.trim_end().ends_with("[exit code 126]") || out.contains("No module named pytest") || out.contains("[cannot start bash")
}

/// Is `v` a call with a path? Then the path.
pub(super) fn path_of(args: &str) -> Option<(Val, String)> {
    let v = json::parse(args).ok()?;
    let p = v.get_str("path").map(str::to_string)?;
    Some((v, p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_named_command_wins() {
        for (q, want) in [
            ("fix it. tests: python3 -m unittest test_a.py", Some("python3 -m unittest test_a.py")), ("fix it so that `cargo test --lib` passes", Some("cargo test --lib")), ("make pytest tests/test_a.py pass", Some("pytest tests/test_a.py")),
            ("run cargo test, then stop", Some("cargo test")), ("the tests: `./check.sh all`", Some("./check.sh all")), ("use `./run_tests.sh`", Some("./run_tests.sh")), ("`rm -rf x`", None), ("the pytests are bad", None),
            ("fix pytest.", Some("pytest")), ("change the latests: x", None), ("fix the tests", None),
        ] {
            assert_eq!(named(q).as_deref(), want, "{}", q);
        }
    }

    #[test]
    fn the_project_tells_its_command_and_home_is_never_copied() {
        let d = std::env::temp_dir().join(format!("kestrel-suretests-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("repo/.git")).unwrap();
        fs::create_dir_all(d.join("repo/sub/src")).unwrap();
        let d = d.canonicalize().unwrap();
        let (repo, sub) = (d.join("repo"), d.join("repo/sub"));
        let go = |cwd: &Path| find_in("fix it", cwd, Some(&d)).map(|t| (t.command, t.root, t.dir));
        assert_eq!(go(&sub), None);
        fs::write(repo.join("Makefile"), "all:\n\ttrue\ntest: all\n\ttrue\n").unwrap();
        assert_eq!(go(&sub), Some(("make test".into(), repo.clone(), repo.clone())), "that of the repository");
        fs::write(sub.join("Cargo.toml"), "[package]").unwrap();
        assert_eq!(go(&sub), Some(("cargo test".into(), repo.clone(), sub.clone())));
        fs::write(d.join("test_a.py"), "").unwrap();
        assert!(go(&d).is_none() && find_in("tests: pytest", &d, Some(&d)).is_none(), "home itself");
        assert!(find_in("tests: pytest", Path::new("/"), None).is_none());
        fs::create_dir_all(d.join("py")).unwrap();
        fs::write(d.join("py/test_a.py"), "").unwrap();
        assert!(go(&d.join("py")).unwrap().0.starts_with("python3 -m "));
        fs::create_dir_all(d.join(".git")).unwrap();
        assert_eq!(go(&d.join("py")).unwrap().1, d.join("py"), "a repository of the whole home");
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn files_of_the_tests() {
        for f in ["test_a.py", "tests/data/x.json", "src/a_test.go", "a.spec.ts", "a.test.js", "conftest.py", "pkg/conftest.py", "pytest.ini", "Makefile", "check.sh", "src/FooTest.java", "tests.py"] {
            assert!(is_test_file(Path::new(f), "bash ./check.sh"), "{}", f);
        }
        for f in ["a.py", "src/lib.rs", "latest.py", "contest.py", "src/testing_tools.py", "pyproject.toml", "attest.rs"] {
            assert!(!is_test_file(Path::new(f), "cargo test"), "{}", f);
        }
        assert!(is_test_file(Path::new("pyproject.toml"), "python3 -m pytest"));
        assert_eq!(inline_tests(Path::new("a.rs"), "fn a() {}\n#[cfg(test)]\nmod t {}").as_deref(), Some("#[cfg(test)]\nmod t {}"));
        assert!(inline_tests(Path::new("a.py"), "#[cfg(test)]\nmod t {}").is_none() && inline_tests(Path::new("a.rs"), "#[cfg(test)]\nmod t;\nfn a() {}").is_none());
    }

    #[test]
    fn an_exit_code_of_0_is_not_enough() {
        for (c, out) in [
            ("pytest -q", "...\n3 passed in 0.01s"), ("python3 -m unittest", "...\nRan 3 tests in 0.0s\n\nOK"), ("python3 -m unittest", "Ran 3 tests in 0.0s\n\nOK (skipped=1)"), ("make test", "(no output)"),
            ("cargo test", "running 2 tests\ntest result: ok. 2 passed; 0 failed;\nrunning 0 tests\ntest result: ok. 0 passed; 0 failed;"), ("go test ./...", "ok  \tx/y\t0.1s"),
        ] {
            assert_eq!(passed(c, out), Ok(()), "{}", out);
        }
        for (c, out) in [
            ("pytest", "(no output)"), ("pytest", "no tests ran in 0.1s"), ("python3 -m unittest", "Ran 0 tests in 0.0s\n\nOK"), ("python3 -m unittest", "(no output)"), ("cargo test", "running 0 tests\ntest result: ok. 0 passed; 0 failed;"),
            ("go test", "ok x 0.1s [no tests to run]"), ("make test", "Error: x\n[exit code 2]"),
        ] {
            assert!(passed(c, out).is_err(), "{}", out);
        }
    }

    #[test]
    fn why_it_failed_is_short() {
        let out = "Error: F\n======\nFAIL: test_b (t.T)\nTraceback\n  File x\nAssertionError: 2 != 3\n\nRan 1 test\nFAILED (failures=1)\n[exit code 1]";
        assert_eq!(why(out), "FAIL: test_b (t.T) | AssertionError: 2 != 3 | FAILED (failures=1)");
        assert_eq!(why("Error: one\ntwo\nthree\n[exit code 2]"), "two | three");
        assert_eq!(why("Error: (no output)\n[exit code 1]"), "they failed and printed nothing");
        assert!(why("Error: x\n[timed out]").contains("in time") && cannot_start("Error: bash: x: command not found\n[exit code 127]") && !cannot_start("Error: x\n[exit code 1]"));
    }
}
