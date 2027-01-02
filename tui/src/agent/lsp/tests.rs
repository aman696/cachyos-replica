//! With a small language server in Python that finds an error in every line with "BAD word", and in "USES word" as long as
//! lib.py on the disk does not have that word.

use super::*;
use crate::agent::tests::{call, tmpdir};
use crate::agent::Agent;
use std::fs;
use std::os::unix::fs::PermissionsExt;

const FAKE: &str = r#"
import sys, json, os, time, subprocess, signal
MODE, HERE = sys.argv[1], os.path.dirname(os.path.abspath(sys.argv[0]))
def log(t):
    with open(HERE + "/log", "a") as f: f.write(t + "\n")
def out(o):
    b = json.dumps(dict(o, jsonrpc="2.0")).encode(); d = b"Content-Length: %d\r\n\r\n" % len(b) + b
    for i in range(0, len(d), 700): sys.stdout.buffer.write(d[i:i+700]); sys.stdout.buffer.flush()
def read():
    n = 0
    while True:
        l = sys.stdin.buffer.readline()
        if not l: log("eof"); time.sleep(60 if MODE == "stubborn" else 0); sys.exit()
        if l == b"\r\n": return json.loads(sys.stdin.buffer.read(n))
        if l.lower().startswith(b"content-length:"): n = int(l.split(b":")[1])
log("pid %d" % os.getpid()); log("path " + os.environ["PATH"]); log("cwd " + os.getcwd())
if MODE == "stubborn": signal.signal(signal.SIGTERM, signal.SIG_IGN)
if MODE == "silent": time.sleep(60)
if MODE == "garbage": sys.stdout.write("hello, I am no server\n" * 100); sys.stdout.flush(); time.sleep(60)
if MODE == "child": log("pid %d" % subprocess.Popen(["setsid", "sleep", "300"]).pid)
if MODE == "hungry": x = bytearray(3 << 30); x[::4096] = b"1" * len(x[::4096])
docs, root, lib, asked, ready = {}, "", "", 0, MODE != "loads"
def load():
    global lib
    try: lib = open(root + "/lib.py").read()
    except OSError: lib = ""
def errs(u):
    r = []
    for i, l in enumerate(docs[u][1].split("\n")):
        w = l.replace("'", " ").split()
        for a, b in zip(w, w[1:]):
            if a == "BAD" or a == "USES" and b not in lib or a == "WARN" or not ready:
                r.append({"range": {"start": {"line": i, "character": 0}}, "severity": 2 if a == "WARN" else 1, "message": ("no " if a == "USES" else "bad ") + b})
    return r
def push(u):
    if MODE == "push": out({"method": "textDocument/publishDiagnostics", "params": {"uri": u.replace("_", "%5f"), "version": docs[u][0], "diagnostics": errs(u)}})
while True:
    m = read(); k = m.get("method"); p = m.get("params") or {}; i = m.get("id")
    log(json.dumps(m, sort_keys=True))
    if k == "initialize":
        root = p["rootUri"][7:]; load()
        out({"id": i, "result": {"capabilities": {} if MODE == "push" else {"diagnosticProvider": {"interFileDependencies": True}}}})
    elif k == "initialized":
        out({"id": "a", "method": "workspace/configuration", "params": {"items": [{"section": "python.analysis"}, {"section": "none"}]}})
        out({"id": 7, "method": "client/registerCapability", "params": {}})
        out({"id": 8, "method": "made/up", "params": {}})
        out({"method": "window/logMessage", "params": {"message": "x" * 5000}})
        if MODE == "loads":
            out({"method": "experimental/serverStatus", "params": {"health": "ok", "quiescent": False}}); time.sleep(0.5); ready = True
            out({"method": "experimental/serverStatus", "params": {"health": "ok", "quiescent": True}})
        if MODE == "unread": out({"method": "experimental/serverStatus", "params": {"health": "warning", "quiescent": True, "message": "cargo metadata failed"}})
    elif k in ("textDocument/didOpen", "textDocument/didChange"):
        d = p["textDocument"]; u = d["uri"]
        if MODE == "crash" and k.endswith("Change"): sys.exit(3)
        if MODE == "slow" and k.endswith("Change"): time.sleep(1.2)
        docs[u] = (d["version"], d["text"] if "text" in d else p["contentChanges"][0]["text"]); push(u)
    elif k == "workspace/didChangeWatchedFiles":
        load(); [push(u) for u in docs]
    elif k == "textDocument/diagnostic":
        asked += 1
        if asked == 1: out({"id": i, "error": {"code": -32802, "message": "ask again"}})
        else: out({"id": i, "result": {"kind": "full", "items": errs(p["textDocument"]["uri"])}})
    elif k == "shutdown":
        if MODE != "stubborn": out({"id": i, "result": None})
    elif k == "exit":
        if MODE != "stubborn": sys.exit()
"#;

static NO: AtomicBool = AtomicBool::new(false);

struct Bench {
    dir: PathBuf,
    agent: Agent,
}

/// A project in `p`, a server in `bin`, both below a home folder. Without systemd's memory limit unless a test wants it.
fn bench(tag: &str, kind: Kind, mode: &str) -> Bench {
    let dir = tmpdir(&format!("lsp-{}", tag)).canonicalize().unwrap();
    for d in ["bin", "p"] {
        fs::create_dir(dir.join(d)).unwrap();
    }
    fs::write(dir.join("bin/fake.py"), FAKE).unwrap();
    put_server(&dir.join("bin"), kind, &format!("exec python3 {}/bin/fake.py {}", dir.display(), mode));
    let path = std::env::join_paths([dir.join("bin")].into_iter().chain(std::env::split_paths(&std::env::var_os("PATH").unwrap()))).unwrap();
    // the time limits are for a busy computer; tests that need short ones set them
    let limits = Limits { fuse: false, wait: Duration::from_secs(20), start: Duration::from_secs(20), answer: Duration::from_secs(20), idle: Duration::from_secs(60), free: || u64::MAX };
    let mut agent = Agent::new(dir.join("p"));
    agent.types = Some(Checker { top: dir.join("p"), home: Some(dir.clone()), path, limits, pool: Default::default() });
    Bench { dir, agent }
}

fn put_server(bin: &Path, kind: Kind, script: &str) {
    let prog = bin.join(kind.program());
    fs::write(&prog, format!("#!/bin/bash\n{}\n", script)).unwrap();
    fs::set_permissions(&prog, fs::Permissions::from_mode(0o755)).unwrap();
}

impl Drop for Bench {
    fn drop(&mut self) {
        self.types().pool.stop();
    }
}

impl Bench {
    fn types(&mut self) -> &mut Checker {
        self.agent.types.as_mut().unwrap()
    }
    fn run(&mut self, tool: &str, args: &[(&str, &str)]) -> String {
        let args = crate::json::Val::Obj(args.iter().map(|(k, v)| (k.to_string(), crate::json::Val::Str(v.to_string()))).collect());
        self.agent.run(&call(tool, &args.to_json()), &NO).1
    }
    fn write(&mut self, file: &str, text: &str) -> String {
        self.run("write", &[("path", file), ("content", text)])
    }
    fn edit(&mut self, file: &str, old: &str, new: &str) -> String {
        self.run("edit", &[("path", file), ("old", old), ("new", new)])
    }
    fn put(&self, file: &str, text: &str) {
        fs::write(self.dir.join("p").join(file), text).unwrap();
    }
    fn log(&self) -> String {
        fs::read_to_string(self.dir.join("bin/log")).unwrap_or_default()
    }
    fn pids(&self) -> Vec<String> {
        self.log().lines().filter_map(|l| l.strip_prefix("pid ").map(str::to_string)).collect()
    }
    /// The line for the user when a server is given up.
    fn notice(&mut self) -> String {
        until(|| !lock(&self.types().pool).notices.is_empty());
        self.types().notices().join("|")
    }
}

fn until(mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < end, "it took too long");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn running(pid: &str) -> bool {
    fs::read_to_string(format!("/proc/{}/stat", pid)).is_ok_and(|s| s.rsplit_once(") ").is_some_and(|(_, r)| !r.starts_with(['Z', 'X'])))
}

#[test]
fn only_new_errors_are_told_and_only_once() {
    for mode in ["pull", "push"] {
        let mut b = bench(&format!("new-{}", mode), Kind::Python, mode);
        b.put("a_b.py", "x = 'BAD old'\ny = 1\n");
        let out = b.edit("a_b.py", "y = 1", "z = 0\ny = 'BAD thing WARN me'");
        assert!(out.contains("pyright finds 1 error that was not there") && out.contains("a_b.py line 3: bad thing\n    y = 'BAD thing WARN me'\n"), "{}: {}", mode, out);
        // it stays, and is old now, also when it moves
        assert!(!b.edit("a_b.py", "z = 0", "z = 0\nw = 0").contains("pyright"), "{}", mode);
        // a new file has no old errors; one of another file is not told again
        let out = b.write("n.py", "a = 'BAD new'\n");
        assert!(out.contains("n.py line 1: bad new") && !out.contains("a_b.py"), "{}: {}", mode, out);
        // repaired, then broken again: that is new
        assert!(!b.edit("n.py", "BAD", "good").contains("pyright"));
        assert!(b.edit("n.py", "good", "BAD").contains("bad new"), "{}", mode);
        assert_eq!(b.pids().len(), 1, "one server for all");
    }
}

#[test]
fn an_edit_that_breaks_another_open_file_and_changes_by_commands_are_noticed() {
    let mut b = bench("others", Kind::Python, "pull");
    b.put("lib.py", "one = 1\n");
    assert!(!b.write("a.py", "x = 'USES one'\n").contains("pyright"));
    let out = b.edit("lib.py", "one", "two");
    assert!(out.contains("a.py line 1: no one"), "{}", out);
    // a file that a command changed
    b.put("lib.py", "three = 3 # other size\n");
    assert!(!b.write("c.py", "x = 'USES three'\n").contains("c.py line"), "{}", b.log());
    // errors that a command put into an open file are not those of the next edit
    b.put("c.py", "x = 'BAD hand'\n");
    assert!(!b.write("d.py", "x = 1\n").contains("bad hand"));
}

#[test]
fn the_server_gets_proper_answers() {
    let mut b = bench("asks", Kind::Python, "pull");
    b.write("a.py", "x = 1\n");
    until(|| b.log().contains("\"id\": 8"));
    let log = b.log();
    let answer = |id: &str| log.lines().find(|l| l.contains(&format!("\"id\": {}", id)) && !l.contains("\"method\"")).unwrap_or_else(|| panic!("{}: {}", id, log)).to_string();
    assert!(answer("\"a\"").contains("typeCheckingMode") && answer("\"a\"").contains(", null]"));
    assert!(answer("7,").contains("\"result\": null") && answer("8,").contains("-32601"));
    assert!(log.contains("\ncwd /\n"), "not started in the project");
}

#[test]
fn a_file_that_does_not_parse_waits_for_the_next_edit() {
    let mut b = bench("held", Kind::Python, "pull");
    b.put("a.py", "x = 1\n");
    let out = b.write("a.py", "x = (1 # BAD thing\n");
    assert!(out.contains("does not parse") && !out.contains("pyright"), "{}", out);
    let out = b.write("a.py", "x = (1) # BAD thing\n");
    assert!(out.contains("bad thing"), "{}", out);
}

#[test]
fn a_late_answer_comes_with_the_next_step() {
    let mut b = bench("late", Kind::Python, "slow");
    b.put("a.py", "x = 1\n");
    b.put("b.txt", "text\n");
    b.types().limits.wait = Duration::from_millis(50);
    let t = Instant::now();
    assert!(!b.edit("a.py", "1", "'BAD one'").contains("pyright"));
    assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
    let pool = b.types().pool.clone();
    let there = || lock(&pool).slots.get(&Kind::Python).is_some_and(|s| !s.found.is_empty());
    until(there);
    // a command's last line says how it ended, so nothing is put under it
    assert!(!b.run("bash", &[("command", "true")]).contains("pyright"));
    let out = b.run("read", &[("path", "b.txt")]);
    assert!(out.contains("text") && out.contains("a.py line 1: bad one"), "{}", out);
    assert!(!b.run("read", &[("path", "b.txt")]).contains("pyright"), "told once");
    // changed since by a command: nobody knows whether it is still so
    b.edit("a.py", "'BAD one'", "'BAD two'");
    until(there);
    b.put("a.py", "x = 1\n");
    assert!(!b.run("read", &[("path", "b.txt")]).contains("pyright"));
    // too slow several times in a row: no more waiting
    b.types().limits.wait = Duration::from_secs(20);
    lock(&pool).slots.get_mut(&Kind::Python).unwrap().misses = MISSES;
    let t = Instant::now();
    b.edit("a.py", "1", "2");
    assert!(t.elapsed() < Duration::from_secs(1));
}

#[test]
fn rust_is_not_waited_for_until_the_project_is_read() {
    let mut b = bench("loads", Kind::Rust, "loads");
    b.put("Cargo.toml", "");
    b.put("a.rs", "// some words here\n");
    assert!(!b.edit("a.rs", "some", "BAD").contains("rust-analyzer"));
    let pool = b.types().pool.clone();
    until(|| lock(&pool).slots.get(&Kind::Rust).is_some_and(|s| s.ready));
    let out = b.run("read", &[("path", "a.rs")]);
    // while it reads the project it finds errors everywhere
    assert!(out.contains("finds 1 error") && out.contains("a.rs line 1: bad words"), "{}", out);
    assert!(b.edit("a.rs", "here", "BAD more").contains("bad more"), "now it is waited for");
    assert!(b.log().contains(r#""buildScripts": {"enable": false"#));
}

#[test]
fn a_server_that_fails_is_given_up_with_one_line() {
    for (mode, kind, why) in [
        ("crash", Kind::Python, "ended by itself"), ("silent", Kind::Python, "did not answer in time"), ("garbage", Kind::Python, "ended by itself"), ("unread", Kind::Rust, "cannot read this project"),
    ] {
        let mut b = bench(&format!("fails-{}", mode), kind, mode);
        if mode == "silent" {
            b.types().limits.start = Duration::from_millis(500);
        }
        b.put("Cargo.toml", "");
        let file = if kind == Kind::Rust { "a.rs" } else { "a.py" };
        b.put(file, "\n");
        assert!(!b.write(file, "\n\n").contains("[kestrel"), "{}", mode);
        let told = b.notice();
        assert!(told.contains(why) && told.matches("no more type errors").count() == 1, "{}: {}", mode, told);
        let pids = b.pids();
        until(|| !pids.iter().any(|p| running(p)));
        let t = Instant::now();
        assert!(!b.write(file, "\n").contains("[kestrel") && t.elapsed() < Duration::from_secs(1) && b.pids().len() == pids.len(), "{}: started again", mode);
        assert!(b.types().notices().is_empty());
    }
}

#[test]
fn stopping_leaves_no_process() {
    for (mode, fuse) in [("pull", false), ("stubborn", false), ("child", true)] {
        if fuse && !fuse_works() {
            eprintln!("skipped: no systemd user manager");
            continue;
        }
        let mut b = bench(&format!("stop-{}", mode), Kind::Python, mode);
        b.types().limits.fuse = fuse;
        b.write("a.py", "x = 1\n");
        let pids = b.pids();
        assert!(pids.len() == 1 + usize::from(mode == "child") && pids.iter().all(|p| running(p)), "{} {:?} {:?}", mode, pids, b.types().notices());
        let t = Instant::now();
        b.types().pool.stop();
        assert!(t.elapsed() < Duration::from_secs(3));
        until(|| !pids.iter().any(|p| running(p)));
        assert!(mode != "pull" || b.log().contains("\"exit\""), "asked politely first");
        // that was no failure: the next edit starts it again
        assert!(b.types().notices().is_empty());
        assert!(b.write("b.py", "x = 'BAD again'\n").contains("bad again"));
    }
}

#[test]
fn a_kestrel_that_is_killed_leaves_no_server() {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    // the second server does not read, so the pipe to it is full
    for (server, full) in [("cat", false), ("sleep 300", true)] {
        let d = tmpdir(&format!("lsp-killed-{}", full));
        let mut kestrel = Command::new("sleep").arg("300").spawn().unwrap();
        let script = format!("echo $$ > {}/pid; exec {}", d.display(), server);
        let mut c = Command::new("bash");
        c.args(["-c", server::TIED, "x", &kestrel.id().to_string(), "bash", "-c", &script]).stdin(Stdio::piped()).stdout(Stdio::null()).process_group(0);
        let mut c = c.spawn().unwrap();
        let mut input = c.stdin.take().unwrap();
        let pid = || fs::read_to_string(d.join("pid")).unwrap_or_default().trim().to_string();
        until(|| !pid().is_empty());
        if full {
            // more than two pipes and cat's buffer hold: `cat` waits for the server, and does not see that ours is closed
            let data = vec![b'x'; 2_000_000];
            std::thread::spawn(move || std::io::Write::write_all(&mut input, &data));
            std::thread::sleep(Duration::from_millis(300));
            assert!(running(&pid()));
            kestrel.kill().unwrap();
            kestrel.wait().unwrap();
        } else {
            drop(input);
        }
        until(|| !running(&pid()));
        c.wait().unwrap();
        let _ = kestrel.kill();
        let _ = kestrel.wait();
    }
}

#[test]
fn it_ends_when_idle_and_comes_back() {
    let mut b = bench("idle", Kind::Python, "pull");
    b.types().limits.idle = Duration::from_millis(200);
    b.put("a.py", "x = 'BAD old'\n");
    b.write("b.py", "x = 1\n");
    let pid = b.pids().remove(0);
    until(|| !running(&pid));
    let out = b.edit("a.py", "old'", "old' # BAD new");
    assert!(out.contains("bad new") && !out.contains("bad old\n") && b.pids().len() == 2, "{}", out);
    assert!(b.types().notices().is_empty());
}

#[test]
fn memory_is_limited_and_watched() {
    // too little to start
    let mut b = bench("mem-start", Kind::Python, "pull");
    b.types().limits.free = || 2 << 30;
    b.write("a.py", "x = 1\n");
    assert!(b.notice().contains("2.5 GiB of free memory to start") && b.log().is_empty());
    // it gets low while the server has nothing to do
    static FREE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(u64::MAX);
    let mut b = bench("mem-low", Kind::Python, "pull");
    b.types().limits.free = || FREE.load(Ordering::SeqCst);
    b.write("a.py", "x = 1\n");
    let pid = b.pids().remove(0);
    assert!(running(&pid));
    FREE.store(1 << 30, Ordering::SeqCst);
    assert!(b.notice().contains("running out of memory"));
    until(|| !running(&pid));
}

/// Takes 1 GiB for a moment: cargo test over_its_limit -- --ignored
#[test]
#[ignore]
fn a_server_over_its_limit_is_killed() {
    if !fuse_works() {
        return eprintln!("skipped: no systemd user manager");
    }
    let mut b = bench("mem-over", Kind::Python, "hungry");
    b.types().limits.fuse = true;
    b.write("a.py", "x = 1\n");
    let told = b.notice();
    assert!(told.contains("more than 1 GiB"), "{}", told);
}

#[test]
fn a_server_in_the_project_is_never_started() {
    let mut b = bench("inside", Kind::Python, "pull");
    let own = b.dir.join("p/node_modules/.bin");
    fs::create_dir_all(&own).unwrap();
    put_server(&own, Kind::Python, &format!("echo pid 1 >> {}/bin/log", b.dir.display()));
    let good = b.types().path.clone();
    b.types().path = std::env::join_paths([own.clone(), "/usr/bin".into(), "/bin".into()]).unwrap();
    b.write("a.py", "x = 'BAD x'\n");
    assert!(lock(&b.types().pool).slots.is_empty() && b.types().notices().is_empty(), "no server: not a word");
    // with one of the user's own behind it that one is taken, and cannot find the project's programs either
    b.types().path = std::env::join_paths([own].into_iter().chain(std::env::split_paths(&good))).unwrap();
    assert!(b.write("a.py", "x = 'BAD y'\n").contains("bad y"));
    assert!(!b.log().contains("pid 1\n") && !b.log().contains("node_modules"), "{}", b.log());
}

#[test]
fn a_project_that_could_start_programs_gets_no_server() {
    let mut b = bench("risky", Kind::Rust, "pull");
    b.put("Cargo.toml", "");
    b.put("rust-analyzer.toml", "[cargo.buildScripts]\nenable = true\n");
    b.write("a.rs", "\n");
    assert!(b.notice().contains("rust-analyzer.toml") && b.log().is_empty());
}

#[test]
fn off_by_default() {
    assert!(Checker::wanted(Path::new("/")).is_none(), "tests have no settings");
    assert!(is_on("on") && is_on(" 1 ") && !is_on("off") && !is_on(""));
    assert!(Agent::new("/".into()).types.is_none());
}
