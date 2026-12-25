//! Changes of code that the user's own tests decide: up to three tries, each in its own copy of the project. The first one
//! that passes is shown to the user, and only their yes brings it into the project. Qwen may not touch the tests.

use super::copies::{hash_of, Copies, Copy};
use super::project_tests::{cannot_start, inline_tests, is_test_file, passed, path_of, Tests};
use super::report::{count, line, Report};
use super::{chat, laptop, Sure};
use crate::agent::Agent;
use crate::engine::ToolCall;
use crate::json::{self, Val};
use crate::sanitize;
use crate::turn::{confirmed, consent, lock, skills, Config, TurnEvent};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

const TRIES: usize = 3;
/// For one run of the tests.
const TEST_TIME: Duration = Duration::from_secs(120);
/// Characters of the first failure that Qwen sees at once.
const OUTPUT: usize = 3000;

const APPLY: &str = "The tests pass with this change, in a copy of the project. Your files are still as they were. Make the change in the project?";
const TESTS_STAY: &str = "Error: not changed. The tests decide here, so files that belong to them stay as they are. Change the code that they test. If the tests themselves are wrong, say so in your answer.";
const OUTSIDE: &str = "Error: not changed. In /sure only files of this project can be changed.";
const NOT_HERE: &str = "Error: not done. This file is private or belongs to kestrel's skills, and /sure does not ask about it here. Go on without it.";
const ONLY_THESE: &str = "Error: not run. Here you can only read, search, write and edit files of the project, and run its tests";

/// A try: a copy of the project, and what Qwen changed in it.
struct Try<'a> {
    tests: &'a Tests,
    copy: Copy,
    agent: Agent,
    /// Runs the tests, with the folder for what they build.
    command: String,
    touched: BTreeSet<PathBuf>,
}

/// `a/../b` without going through links.
fn straight(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => drop(out.pop()),
            Component::CurDir => {}
            c => out.push(c),
        }
    }
    out
}

fn quoted(p: &Path) -> String {
    format!("'{}'", p.display().to_string().replace('\'', "'\\''"))
}

impl<'a> Try<'a> {
    fn new(tests: &'a Tests, copies: &mut Copies, stop: &AtomicBool) -> Result<Try<'a>, String> {
        let copy = copies.copy(&tests.root, stop)?;
        let dir = copy.root.join(tests.dir.strip_prefix(&tests.root).unwrap_or(Path::new("")));
        let mut agent = Agent::new(dir);
        agent.leave_panel(); // files of a copy are no work for the user to look at
        let command = format!("export CARGO_TARGET_DIR={} PYTHONDONTWRITEBYTECODE=1\n{}", quoted(&copies.build_folder()), tests.command);
        Ok(Try { tests, copy, agent, command, touched: BTreeSet::new() })
    }

    /// Text about the copy as if it were the project, so that Qwen and the user see one place only.
    fn as_project(&self, s: &str) -> String {
        s.replace(&*self.copy.root.to_string_lossy(), &self.tests.root.to_string_lossy())
    }

    fn run_tests(&mut self, left: Duration, stop: &AtomicBool) -> String {
        self.agent.timeout = TEST_TIME.min(left);
        let call = ToolCall { id: String::new(), name: "bash".into(), arguments: Val::Obj([("command".to_string(), Val::Str(self.command.clone()))].into()).to_json() };
        let out = self.agent.run(&call, stop).1;
        lock(&consent::WEB_SEEN).note_local();
        self.as_project(&out)
    }

    /// The file in the copy that a path means, and its place in the project. None: it is outside.
    fn place(&self, path: &str) -> Option<(PathBuf, PathBuf)> {
        let full = straight(&self.agent.path(path));
        let rel = full.strip_prefix(&self.copy.root).or_else(|_| full.strip_prefix(&self.tests.root)).ok()?.to_path_buf();
        let to = self.copy.root.join(&rel);
        // a link in the copy could lead out of it
        let real = to.ancestors().find_map(|a| a.canonicalize().ok())?;
        real.starts_with(&self.copy.root).then_some((to, rel))
    }

    /// Is this the command of the tests? It may go to its own folder first and join the two outputs, as `bash` does anyway.
    fn runs_the_tests(&self, cmd: &str) -> bool {
        let cmd = cmd.trim().trim_end_matches("2>&1").trim_end();
        let rest = cmd.strip_prefix("cd ").and_then(|c| c.split_once("&&")).filter(|(dir, _)| Path::new(dir.trim().trim_matches(['"', '\''])) == self.tests.dir);
        rest.map_or(cmd, |(_, c)| c.trim_start()) == self.tests.command
    }

    /// One call of Qwen in this try.
    fn step(&mut self, cfg: &Config, c: &ToolCall, left: Duration, stop: &AtomicBool) -> (String, String) {
        let name = sanitize::clean(&c.name);
        // what is asked about anywhere else, such as private files after a skill was opened, is not for this step
        if skills::question(cfg, &self.agent, c).is_some() {
            return (format!("{}: not in this step of /sure ✗", name), NOT_HERE.into());
        }
        match c.name.as_str() {
            "read" | "grep" | "glob" | "symbols" => {
                let mut c = c.clone();
                if let Some((Val::Obj(mut args), path)) = path_of(&c.arguments) {
                    if let Some((to, _)) = self.place(&path) {
                        args.insert("path".into(), Val::Str(to.display().to_string()));
                        c.arguments = Val::Obj(args).to_json();
                    }
                }
                let out = self.agent.run(&c, stop);
                let mut seen = lock(&consent::WEB_SEEN);
                seen.note_local();
                if c.name == "read" && laptop::reads_pdf(&self.agent, &c) {
                    seen.note_strange();
                }
                (self.as_project(&out.0), self.as_project(&out.1))
            }
            "write" | "edit" => self.change(c, stop),
            "bash" if json::parse(&c.arguments).is_ok_and(|a| a.get_str("command").is_some_and(|c| self.runs_the_tests(c))) => {
                let out = self.run_tests(left, stop);
                (format!("$ {}{}", line(&self.tests.command), if out.starts_with("Error") { " ✗" } else { "" }), out)
            }
            _ => (format!("{}: not in this step of /sure ✗", name), format!("{}, by calling bash with exactly this command: {}", ONLY_THESE, self.tests.command)),
        }
    }

    fn change(&mut self, c: &ToolCall, stop: &AtomicBool) -> (String, String) {
        let Some((Val::Obj(mut args), path)) = path_of(&c.arguments) else { return self.agent.run(c, stop) };
        let shown = line(&path);
        let Some((to, rel)) = self.place(&path).filter(|(_, rel)| !rel.starts_with(".git") && !rel.starts_with("node_modules") && !rel.as_os_str().is_empty()) else {
            return (format!("✎ {} {}: outside of the project ✗", c.name, shown), OUTSIDE.into());
        };
        // through a link it could be another file
        let real = to.canonicalize().ok().and_then(|p| p.strip_prefix(&self.copy.root).map(Path::to_path_buf).ok());
        if [Some(&rel), real.as_ref()].into_iter().flatten().any(|r| is_test_file(r, &self.tests.command)) {
            return (format!("✎ {} {}: the tests stay as they are ✗", c.name, shown), TESTS_STAY.into());
        }
        let rel = real.unwrap_or(rel);
        let before = fs::read_to_string(&to).ok();
        args.insert("path".into(), Val::Str(to.display().to_string()));
        let out = self.agent.run(&ToolCall { arguments: Val::Obj(args).to_json(), ..c.clone() }, stop);
        let inline = before.as_deref().and_then(|t| inline_tests(&rel, t));
        if inline.is_some() && fs::read_to_string(&to).ok().and_then(|t| inline_tests(&rel, &t)) != inline {
            let _ = fs::write(&to, before.unwrap_or_default());
            return (format!("✎ {} {}: the tests stay as they are ✗", c.name, shown), TESTS_STAY.into());
        }
        if !out.1.starts_with("Error") {
            self.touched.insert(rel);
        }
        (self.as_project(&out.0), self.as_project(&out.1))
    }

    /// Files of the tests that are not as they were copied: a program that ran can write as well.
    fn touched_tests(&self) -> Vec<String> {
        let changed = |f: &Path, h: u64| is_test_file(f, &self.tests.command) && hash_of(&self.copy.root.join(f)) != Some(h);
        self.copy.files.iter().filter(|(f, h)| changed(f, **h)).map(|(f, _)| f.display().to_string()).collect()
    }

    /// What it changed: the place in the project and the new text. An error if one of them is no text, or if the project is
    /// not as it was copied.
    fn result(&self) -> Result<Vec<(PathBuf, String)>, String> {
        let mut files = Vec::new();
        for rel in &self.touched {
            let (new, old) = (self.copy.root.join(rel), self.tests.root.join(rel));
            let copied = self.copy.files.get(rel).copied();
            if copied == hash_of(&new) {
                continue; // changed back
            }
            // what a link from outside was copied from is no file of the project
            if old.is_symlink() || copied != hash_of(&old) {
                return Err(format!("{} in your project changed in the meantime, or is a link", rel.display()));
            }
            files.push((old, fs::read_to_string(&new).map_err(|e| format!("{}: {}", rel.display(), e))?));
        }
        Ok(files)
    }
}

/// The last characters of a long output, where the summary of the tests stands.
fn tail(s: &str) -> String {
    let n = s.chars().count();
    if n <= OUTPUT { s.to_string() } else { format!("[…]{}", s.chars().skip(n - OUTPUT).collect::<String>()) }
}

impl Sure<'_, '_> {
    /// The questions that this command gets anywhere else in the chat, and one more: after a download in this chat, the
    /// project can hold what came with it.
    fn may_run(&self, t: &Tests) -> bool {
        let call = ToolCall { id: String::new(), name: "bash".into(), arguments: Val::Obj([("command".to_string(), Val::Str(t.command.clone()))].into()).to_json() };
        let downloaded = !lock(&consent::WEB_SEEN).downloads.is_empty();
        let why = downloaded.then(|| consent::describe_whole(consent::RUNS_DOWNLOAD, &call));
        why.or_else(|| laptop::question_before(&t.command, &call, false)).is_none_or(|q| confirmed(self.tx, q, self.stop))
    }

    pub(super) fn code(&mut self, t: &Tests) -> Result<Report, String> {
        if !self.may_run(t) {
            return if self.stopped() { Err("stopped".into()) } else { Ok(Report::new("I changed nothing: the tests may not run, and without them nothing here can be checked.")) };
        }
        self.working("copying the project and running its tests…");
        let mut copies = Copies::new()?;
        let mut why: Vec<String> = Vec::new();
        let mut start = String::new();
        let mut passed_before = false;
        for n in 1..=TRIES {
            let mut a = Try::new(t, &mut copies, self.stop)?;
            if n == 1 {
                let out = a.run_tests(self.clock.left(), self.stop);
                if self.stopped() {
                    return Err("stopped".into());
                }
                if cannot_start(&out) {
                    return Err(format!("the tests do not start with \"{}\". Name the right command: /sure … tests: COMMAND", line(&t.command)));
                }
                passed_before = passed(&t.command, &out).is_ok();
                start = tail(&out);
            }
            self.working(&format!("try {} of {} in a copy of the project…", n, TRIES));
            let text = self.one_try(&mut a, &start, passed_before, &why)?;
            self.working(&format!("try {} of {}, running the tests…", n, TRIES));
            let out = a.run_tests(self.clock.left(), self.stop);
            if self.stopped() {
                return Err("stopped".into());
            }
            let result = passed(&t.command, &out).and_then(|()| match &a.touched_tests()[..] {
                [] => a.result(),
                files => Err(format!("it changed files of the tests: {}", files.join(", "))),
            });
            match result {
                Ok(files) if files.is_empty() => why.push(if passed_before { "it changed nothing, and the tests passed before".into() } else { "the tests pass now, but nothing was changed: they do not give the same result each time".into() }),
                Ok(files) => return Ok(self.offer(&a, &text, &files, n, passed_before)),
                Err(e) => why.push(line(&e)),
            }
            let _ = self.tx.send(TurnEvent::Activity(format!("try {}: {} ✗", n, why[n - 1])));
            self.best = Some(Self::none_passed(t, &text, &why));
        }
        Ok(self.best.take().unwrap_or_else(|| Report::new("Nothing was changed.")))
    }

    fn none_passed(t: &Tests, text: &str, why: &[String]) -> Report {
        let list: String = why.iter().enumerate().map(|(i, w)| format!("\n{}. {}", i + 1, w)).collect();
        Report::new(&format!("**Nothing in your project was changed**, because no try was good enough:{}\n\nWhat Qwen says about the last one, which was only in a copy:\n\n{}", list, text))
            .checked(&format!("{} in copies of the project, each with \"{}\"", count(why.len(), "try").replace("trys", "tries"), t.command))
            .agreed("no: the tests did not accept a try")
            .unsure("everything that is said here about the cause")
    }

    /// The question in the chat, with the tools of this try.
    fn one_try(&mut self, a: &mut Try, start: &str, passed_before: bool, why: &[String]) -> Result<String, String> {
        let earlier: String = why.iter().map(|w| format!("- {}\n", w)).collect();
        let remark = format!(
            "Change the files of the project with edit and write until its tests pass. Fix the cause in the code, for all inputs and not only for those in the tests. The tests themselves stay as they are. You work in a copy, and the \
             user sees the change before it counts. The only command that bash runs here is exactly: {}\nIts result {}:\n<<<\n{}\n>>>\n{}End with one or two sentences: what was wrong and what you changed.",
            a.tests.command, if passed_before { "now, so no test shows yet what the user asks for" } else { "now" }, start,
            if why.is_empty() { String::new() } else { format!("Earlier tries, which are gone, failed:\n{}Do it in another way.\n", earlier) }
        );
        let prompt = self.with_remark(&remark);
        let (cfg, clock, tx) = (&self.cfg, self.clock, self.tx);
        chat(cfg, &prompt, &mut self.history, self.stop, tx, self.unread, self.mcp, &mut |c, _, stop| {
            let out = a.step(cfg, c, clock.left(), stop);
            if let Some(d) = a.agent.step_diff.take() {
                let _ = tx.send(TurnEvent::Diff(a.as_project(&d)));
            }
            out
        })
    }

    /// Ask the user, and with a yes write the files with the normal tool: so `/undo`, `/diff` and the saved chat know them.
    fn offer(&mut self, a: &Try, text: &str, files: &[(PathBuf, String)], n: usize, passed_before: bool) -> Report {
        self.working("the tests pass, waiting for your yes…");
        let names = files.iter().map(|(p, _)| p.strip_prefix(&a.tests.root).unwrap_or(p).display().to_string()).collect::<Vec<_>>().join(", ");
        let diff = a.agent.undo.diff(&a.copy.root);
        let question = sanitize::clean(&format!("{}\n\nTests: {}\nFiles: {}\n\n{}", APPLY, a.tests.command, names, diff));
        self.clock.finish(self.stop); // the user may take their time, and nothing may end half way
        let yes = confirmed(self.tx, question, self.stop);
        let checked = format!("\"{}\" passed in a copy of the project, at try {} of {}; the files of the tests are unchanged", a.tests.command, n, TRIES);
        let limits = if passed_before { "the tests passed before the change as well, so they do not show that it does what you asked for" } else { "tests show only what they test" };
        let report = |s: &str, agreed: &str| Report::new(&format!("{}\n\n{}", text, s)).checked(&checked).agreed(agreed);
        if !yes {
            let _ = self.tx.send(TurnEvent::Diff(diff));
            let _ = self.tx.send(TurnEvent::Activity(format!("not changed in the project: {}", names)));
            return report("**You did not say yes, so nothing in your project was changed.** What was tried is gone with the copy.", "the tests and the change").clean(limits);
        }
        if let Err(e) = a.result() {
            return report(&format!("**Nothing in your project was changed**: {}.", e), "the tests and the change, but only in the copy").unsure("whether it fits the project as it is now");
        }
        let mut failed = Vec::new();
        for (path, new) in files {
            let args = Val::Obj([("path".to_string(), Val::Str(path.display().to_string())), ("content".to_string(), Val::Str(new.clone()))].into());
            let (label, out) = (self.tools)(&ToolCall { id: String::new(), name: "write".into(), arguments: args.to_json() }, false, &AtomicBool::new(false));
            let _ = self.tx.send(TurnEvent::Activity(label));
            if out.starts_with("Error") {
                failed.push(line(&out));
            }
        }
        if failed.is_empty() {
            let r = report(&format!("Changed in your project: {}. /undo takes it back.", names), "the tests and the change");
            if passed_before { r.unsure(limits) } else { r.clean(limits) }
        } else {
            report(&format!("**Not all files could be written**, /undo takes back the others: {}", failed.join("; ")), "the tests and the change, but only in the copy").unsure("the project as it is now")
        }
    }
}
