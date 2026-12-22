//! Laptop tools for chat mode: `bash`, `read`, `glob`, `grep`, `write`, `edit`, `open_result`. Full auto: Qwen runs them without asking
//! (Aman's choice). Runs in kestrel's working directory as the user.

use crate::engine::ToolCall;
use crate::files;
use crate::json::{self, Val};
use crate::opener::{self, Target};
use crate::sanitize;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

pub const BASH_TIMEOUT: Duration = Duration::from_secs(120);
const NO_TOR: &str = "the dark web (Tor, .onion) is not available in laptop mode; it runs only in the VM. Tell the user: /mode auto, then /mode dark";
const OUT_CAP: usize = 30_000;
const READ_LINES: usize = 2000;
const LINE_CAP: usize = 4000;
/// After the shown part, count at most this many more bytes to report the number of lines.
const COUNT_CAP: usize = 64 * 1024 * 1024;

pub fn tool_defs() -> Vec<Val> {
    let v = json::parse(
        r#"[
 {"type":"function","function":{"name":"bash","description":"Run a shell command (bash) on the user's laptop in the working directory. Returns stdout+stderr and the exit code. It waits until the command ends (at most 120 s): for a server or a program with a window use open_result instead.","parameters":{"type":"object","properties":{"command":{"type":"string"}},"required":["command"]}}},
 {"type":"function","function":{"name":"read","description":"Read a text file. Lines are numbered. Optional offset (first line, 1-based) and limit (number of lines).","parameters":{"type":"object","properties":{"path":{"type":"string"},"offset":{"type":"integer"},"limit":{"type":"integer"}},"required":["path"]}}},
 {"type":"function","function":{"name":"glob","description":"Find files by name. Patterns: * ? [a-z] {a,b} and ** for any folders; without a slash the pattern is for the file name in any folder. Skips .git, target, node_modules and __pycache__.","parameters":{"type":"object","properties":{"pattern":{"type":"string"},"path":{"type":"string","description":"folder to search; default: the working directory"}},"required":["pattern"]}}},
 {"type":"function","function":{"name":"grep","description":"Search the text of files with a regular expression (ripgrep). Returns file:line:text. Skips what git ignores.","parameters":{"type":"object","properties":{"pattern":{"type":"string"},"path":{"type":"string","description":"file or folder; default: the working directory"},"glob":{"type":"string","description":"only these files, e.g. *.rs"},"case_insensitive":{"type":"boolean"}},"required":["pattern"]}}},
 {"type":"function","function":{"name":"write","description":"Create or overwrite a file with the given content (parent folders are created).","parameters":{"type":"object","properties":{"path":{"type":"string"},"content":{"type":"string"}},"required":["path","content"]}}},
 {"type":"function","function":{"name":"edit","description":"Replace one exact piece of text in a file. 'old' must appear exactly once; include enough context.","parameters":{"type":"object","properties":{"path":{"type":"string"},"old":{"type":"string"},"new":{"type":"string"}},"required":["path","old","new"]}}},
 {"type":"function","function":{"name":"open_result","description":"Show finished work on the user's screen. Give ONE of: 'path' = a file made in this session (page, image, document; opens in its default app) or a folder with index.html (served locally, opens in the browser; use this when the page loads other files); 'command' = a program with its own window, or a server together with 'url' (http://127.0.0.1:PORT/...), which opens when the server answers. Commands run in the foreground (no &), without a terminal, and stop when kestrel exits. Call it again to restart after a change. If it fails you get the output.","parameters":{"type":"object","properties":{"path":{"type":"string"},"command":{"type":"string"},"url":{"type":"string"}}}}}
]"#,
    )
    .expect("static tool defs");
    v.as_arr().unwrap().to_vec()
}

pub fn is_agent_tool(name: &str) -> bool {
    matches!(name, "bash" | "read" | "glob" | "grep" | "write" | "edit" | "open_result")
}

pub struct Agent {
    pub cwd: PathBuf,
    pub timeout: Duration,
    /// Memory limit of one `bash` command (a checked systemd size), None = no limit.
    pub mem: Option<String>,
    /// Files changed in this turn.
    pub undo: crate::undo::Snapshot,
}

fn short(s: &str, n: usize) -> String {
    let line = sanitize::clean(s).lines().next().unwrap_or("").to_string();
    let multi = s.trim_end().contains('\n');
    if line.chars().count() > n || multi {
        format!("{}…", line.chars().take(n).collect::<String>())
    } else {
        line
    }
}

/// Keeps the first and last OUT_CAP/2 bytes of a stream and counts what was cut.
#[derive(Default)]
struct Capped {
    head: Vec<u8>,
    tail: Vec<u8>,
    total: usize,
}

impl Capped {
    fn push(&mut self, b: &[u8]) {
        self.total += b.len();
        let half = OUT_CAP / 2;
        let room = half.saturating_sub(self.head.len());
        let (h, t) = b.split_at(room.min(b.len()));
        self.head.extend_from_slice(h);
        self.tail.extend_from_slice(t);
        if self.tail.len() > 2 * half {
            let cut = self.tail.len() - half;
            self.tail.drain(..cut);
        }
    }
    fn text(&self) -> String {
        let mut s = String::from_utf8_lossy(&self.head).into_owned();
        let kept = self.head.len() + self.tail.len().min(OUT_CAP / 2);
        if self.total > kept {
            s.push_str(&format!("\n[... {} bytes cut ...]\n", self.total - kept));
        }
        let t = &self.tail[self.tail.len().saturating_sub(OUT_CAP / 2)..];
        s.push_str(&String::from_utf8_lossy(t));
        sanitize::clean(&s)
    }
}

impl Agent {
    pub fn new(cwd: PathBuf) -> Self {
        Agent { cwd, timeout: BASH_TIMEOUT, mem: mem_limit(std::env::var("KESTREL_BASH_MEM").ok().as_deref()), undo: Default::default() }
    }

    fn path(&self, p: &str) -> PathBuf {
        let p = Path::new(p);
        if p.is_absolute() {
            p.to_path_buf()
        } else if let Some(rest) = p.to_str().and_then(|s| s.strip_prefix("~/")) {
            std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join(rest)
        } else {
            self.cwd.join(p)
        }
    }

    fn open_target(&self, args: &Val) -> Result<Target, String> {
        let s = |k: &str| args.get_str(k).filter(|v| !v.trim().is_empty());
        match (s("path"), s("command")) {
            (Some(p), None) => Ok(Target::Path(self.path(p))),
            (None, Some(c)) => Ok(Target::Command { command: c.into(), url: s("url").map(str::to_string), cwd: self.cwd.clone() }),
            _ => Err("open_result needs either \"path\" or \"command\" (a server also needs \"url\")".into()),
        }
    }

    /// Run one tool call: returns (activity line for the UI, result text for the model).
    pub fn run(&mut self, call: &ToolCall, cancel: &AtomicBool) -> (String, String) {
        let args = json::parse(&call.arguments).unwrap_or(Val::Null);
        let s = |k: &str| args.get_str(k).map(|v| v.to_string());
        let (label, res) = match call.name.as_str() {
            "bash" => match s("command").filter(|c| !c.trim().is_empty()) {
                None => ("$ (no command)".to_string(), Err("bash needs {\"command\": \"...\"}".to_string())),
                Some(c) if uses_tor(&c) => (format!("$ {}", short(&c, 80)), Err(NO_TOR.into())),
                Some(c) if starts_server(&c) => (
                    format!("$ {}", short(&c, 80)),
                    Err("not started: bash would wait for this server. Use open_result: with \"path\" = the folder that has index.html, or with \"command\" and \"url\"".into()),
                ),
                Some(c) => (format!("$ {}", short(&c, 80)), self.bash(&c, cancel)),
            },
            "glob" | "grep" => {
                let Some(p) = s("pattern").filter(|p| !p.is_empty()) else {
                    return (format!("◆ {} (no pattern) ✗", call.name), format!("Error: {} needs a \"pattern\"", call.name));
                };
                let path = s("path").filter(|p| !p.trim().is_empty());
                let place = path.as_ref().map_or(String::new(), |d| format!(" in {}", short(d, 40)));
                let label = format!("◆ {} {}{}", call.name, short(&p, 60), place);
                let path = path.unwrap_or_default();
                let res = if call.name == "glob" {
                    self.glob(&p, &path, cancel)
                } else {
                    self.grep(&p, &path, s("glob").as_deref(), args.get("case_insensitive").and_then(|v| v.as_bool()) == Some(true), cancel)
                };
                (label, res.map(|r| sanitize::clean(&r)))
            }
            "read" | "write" | "edit" => {
                let Some(p) = s("path").filter(|p| !p.trim().is_empty()) else {
                    return (format!("{} (no path) ✗", call.name), format!("Error: {} needs a \"path\"", call.name));
                };
                let icon = if call.name == "read" { "▤" } else { "✎" };
                let label = format!("{} {} {}", icon, call.name, short(&p, 70));
                let full = self.path(&p);
                if call.name != "read" {
                    self.undo.record(&full);
                }
                let res = match call.name.as_str() {
                    "read" => read_file(&full, args.get("offset").and_then(|v| v.as_u64()), args.get("limit").and_then(|v| v.as_u64())),
                    "write" => match s("content") {
                        None => Err("write needs \"content\"".into()),
                        Some(c) => write_file(&full, &c),
                    },
                    _ => match (s("old"), s("new")) {
                        (Some(o), Some(n)) => edit_file(&full, &o, &n),
                        _ => Err("edit needs \"old\" and \"new\"".into()),
                    },
                };
                (label, res)
            }
            "open_result" => match self.open_target(&args) {
                Ok(t @ Target::Command { .. }) if uses_tor(&call.arguments) => (opener::label(&t), Err(NO_TOR.into())),
                Ok(t) => (opener::label(&t), opener::OPENER.lock().unwrap().open(&t, cancel)),
                Err(e) => ("▶ open".to_string(), Err(e)),
            },
            other => (format!("? unknown tool {}", short(other, 30)), Err("unknown tool".into())),
        };
        match res {
            Ok(out) => (label, out),
            Err(e) => (format!("{} ✗", label), format!("Error: {}", e)),
        }
    }

    fn glob(&self, pattern: &str, path: &str, cancel: &AtomicBool) -> Result<String, String> {
        // an absolute pattern: search from its last folder without wildcards
        if path.is_empty() && pattern.starts_with(['/', '~']) {
            let wild = pattern.find(['*', '?', '[', '{']).unwrap_or(pattern.len());
            if let Some(i) = pattern[..wild].rfind('/') {
                return self.glob(&format!("./{}", &pattern[i + 1..]), &pattern[..i.max(1)], cancel);
            }
        }
        files::glob(&self.path(path), path, pattern, cancel)
    }

    fn grep(&self, pattern: &str, path: &str, filter: Option<&str>, ignore_case: bool, cancel: &AtomicBool) -> Result<String, String> {
        let path = Some(path.trim_end_matches('/')).filter(|p| !p.is_empty()).unwrap_or(path); // "/" stays
        let base = self.path(path);
        if !base.exists() {
            return Err(format!("{} does not exist", base.display()));
        }
        // the pattern is an argument and never part of the script
        let mut cmd = Command::new("bash");
        cmd.args(["-c", &format!("rg \"$@\" 2>&1 | head -n {}; exit ${{PIPESTATUS[0]}}", files::GREP_MAX + 1), "rg"]);
        cmd.args(["--no-config", "--no-heading", "--line-number", "--with-filename", "--color=never", "--hidden", "--sort=path"]);
        cmd.args(["--max-columns=300", "--max-columns-preview"]);
        if ignore_case {
            cmd.arg("--ignore-case");
        }
        if let Some(g) = filter.filter(|g| !g.trim().is_empty()) {
            cmd.arg(format!("--glob={}", g));
        }
        cmd.args(files::SKIP.map(|d| format!("--glob=!{}", d)));
        cmd.arg(format!("--regexp={}", pattern)).arg("--").arg(if path.is_empty() { Path::new("./") } else { &base });
        let (text, code) = self.run_command(cmd, cancel, None);
        let mut lines: Vec<String> = text.lines().map(|l| l.strip_prefix("./").unwrap_or(l).to_string()).collect();
        if !path.is_empty() {
            let full = base.display().to_string(); // named as the model named it
            lines.iter_mut().for_each(|l| *l = l.strip_prefix(&full).map_or(l.clone(), |r| format!("{}{}", path, r)));
        }
        let more = lines.len() > files::GREP_MAX || text.contains(" bytes cut ...]");
        lines.truncate(files::GREP_MAX);
        let mut out = lines.join("\n");
        match code {
            Err(why) => Err(format!("{}\n[{}]", out, why)),
            Ok(127) => files::grep(&base, path, pattern, filter, ignore_case, cancel),
            // not by exit code 1: rg also ends with it when head has enough
            Ok(_) if out.is_empty() => Ok("No matches.".into()),
            Ok(2) if out.contains("regex parse error") || lines.iter().all(|l| l.starts_with("rg: ")) => Err(out),
            Ok(_) => {
                if more {
                    out.push_str("\n[more matches; narrow the search]");
                }
                Ok(out)
            }
        }
    }

    /// Ok(output) for exit 0; Err(output + exit code) otherwise.
    fn bash(&self, cmd: &str, cancel: &AtomicBool) -> Result<String, String> {
        let fuse = self.mem.as_deref().filter(|_| fuse_works()).map(|m| (m, new_unit()));
        let mut c = match &fuse {
            Some((mem, unit)) => fused_bash(mem, unit),
            None => Command::new("bash"),
        };
        c.arg("-c").arg(format!("exec 2>&1\n{}", cmd));
        let (text, code) = self.run_command(c, cancel, fuse.as_ref().map(|f| f.1.as_str()));
        let silent = text.is_empty();
        let text = if text.trim().is_empty() { "(no output)".to_string() } else { text };
        if let Some((mem, unit)) = &fuse {
            let end = scope_end(unit);
            if end == ScopeEnd::Unknown {
                *FUSE.lock().unwrap() = None; // probe again before the next command
            }
            if let Some(note) = memory_note(end, mem, &code, silent) {
                return Err(format!("{}\n[{}]", text, note));
            }
        }
        match code {
            Ok(0) => Ok(text),
            Ok(-1) => Err(format!("{}\n[exit code signal]", text)),
            Ok(n) => Err(format!("{}\n[exit code {}]", text, n)),
            Err(why) => Err(format!("{}\n[{}]", text, why)),
        }
    }

    /// Output and exit code (-1: killed by a signal), or why it was stopped. `unit`: the scope the command runs in.
    fn run_command(&self, mut cmd: Command, cancel: &AtomicBool, unit: Option<&str>) -> (String, Result<i32, String>) {
        use std::os::unix::process::CommandExt;
        let child = cmd
            .current_dir(&self.cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn();
        let mut child = match child {
            Ok(c) => c,
            Err(e) => return (String::new(), Err(format!("cannot start bash: {}", e))),
        };
        let buf = Arc::new(Mutex::new(Capped::default()));
        let mut out = child.stdout.take().unwrap();
        let b2 = buf.clone();
        let (done_tx, done_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut chunk = [0u8; 8192];
            while let Ok(n) = out.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                b2.lock().unwrap().push(&chunk[..n]);
            }
            let _ = done_tx.send(());
        });
        let start = Instant::now();
        let kill = |pid: u32| {
            let _ = Command::new("kill").arg("-KILL").arg(format!("-{}", pid)).stderr(Stdio::null()).status();
        };
        let mut why = None;
        let status = loop {
            if let Ok(Some(st)) = child.try_wait() {
                break Some(st);
            }
            if cancel.load(Ordering::SeqCst) {
                why = Some("stopped by user");
            } else if start.elapsed() > self.timeout {
                why = Some("timed out");
            }
            if why.is_some() {
                kill(child.id());
                let _ = child.wait();
                if let Some(u) = unit {
                    // also what left the process group (setsid)
                    let _ = ask(Command::new("systemctl").args(["--user", "kill", "--signal=KILL", u]));
                }
                break None;
            }
            std::thread::sleep(Duration::from_millis(30));
        };
        // Background jobs may keep the pipe open; don't wait for them long.
        let _ = done_rx.recv_timeout(Duration::from_secs(2));
        let text = buf.lock().unwrap().text();
        match why {
            Some(w) => (text, Err(format!("{} after {} s", w, start.elapsed().as_secs()))),
            None => (text, Ok(status.and_then(|s| s.code()).unwrap_or(-1))),
        }
    }
}

// The memory fuse of `bash`: a systemd scope with a memory limit, so that a runaway build cannot take down the model
// engine or the browser. It is NOT a sandbox: files, network, credentials and environment are those of kestrel.

const MEM_DEFAULT: &str = "4G";
/// How long systemd may take to answer.
const ASK_TIMEOUT: Duration = Duration::from_secs(2);
/// Result of the probe; None = not probed, or systemd stopped answering since.
static FUSE: Mutex<Option<bool>> = Mutex::new(None);

/// KESTREL_BASH_MEM: a whole number with K, M, G or T, or a percentage of the RAM; "off" = None.
/// Anything else, and limits in which not even a shell can work (under 16M), give the default.
fn mem_limit(var: Option<&str>) -> Option<String> {
    let v = var.unwrap_or("").trim().to_ascii_uppercase();
    if v == "OFF" {
        return None;
    }
    let ok = v.char_indices().last().is_some_and(|(i, unit)| {
        let (num, digits) = (v[..i].parse::<u64>().unwrap_or(0), v[..i].bytes().all(|b| b.is_ascii_digit()));
        let kib = match unit {
            '%' => return digits && (1..=100).contains(&num),
            'K' => 1,
            'M' => 1 << 10,
            'G' => 1 << 20,
            'T' => 1 << 30,
            _ => return false,
        };
        // at most 1024T: far from an overflow in systemd
        digits && num.checked_mul(kib).is_some_and(|k| (16 << 10..=1 << 40).contains(&k))
    });
    Some(if ok { v } else { MEM_DEFAULT.into() })
}

/// Run a short helper; its output if it ended well within ASK_TIMEOUT. Only for small outputs (they stay in the pipe).
fn ask(cmd: &mut Command) -> Option<String> {
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                let mut out = String::new();
                child.stdout.take()?.read_to_string(&mut out).ok()?;
                return st.success().then_some(out);
            }
            Ok(None) if start.elapsed() < ASK_TIMEOUT => std::thread::sleep(Duration::from_millis(1)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// `systemd-run` up to "--". It execs the command, so pid, process group, stdin and stdout stay the same.
fn scope_command(systemd_run: &str, mem: &str) -> Command {
    let mut c = Command::new(systemd_run);
    // without expand-environment=no systemd-run itself would replace ${X} in the user's command
    c.args(["--user", "--scope", "--quiet", "--expand-environment=no", "-p"]).arg(format!("MemoryMax={}", mem)).args(["-p", "MemorySwapMax=0"]);
    c
}

/// Does a scope start here, and does its limit reach the kernel?
fn probe(systemd_run: &str) -> bool {
    let show = "cat \"/sys/fs/cgroup$(sed -n 's/^0:://p' /proc/self/cgroup)/memory.max\"";
    ask(scope_command(systemd_run, "64M").args(["--", "bash", "-c", show])).is_some_and(|o| o.trim() == "67108864")
}

/// Probed once per process: no systemd, no user manager (CI, containers, some ssh logins) or a systemd before 254 = no fuse.
fn fuse_works() -> bool {
    *FUSE.lock().unwrap().get_or_insert_with(|| probe("systemd-run"))
}

/// A scope name that was never used: background jobs can keep an old scope alive.
fn new_unit() -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    format!("kestrel-bash-{}-{}-{}.scope", std::process::id(), t, N.fetch_add(1, Ordering::SeqCst))
}

/// `bash` in a scope of its own; the caller adds the arguments of bash.
fn fused_bash(mem: &str, unit: &str) -> Command {
    let mut c = scope_command("systemd-run", mem);
    c.arg(format!("--unit={}", unit)).args(["--", "env"]);
    // systemd-run sets this one variable: put it back
    match std::env::var_os("INVOCATION_ID") {
        Some(id) => {
            let mut v = std::ffi::OsString::from("INVOCATION_ID=");
            v.push(id);
            c.arg(v)
        }
        None => c.args(["-u", "INVOCATION_ID"]),
    };
    c.arg("bash");
    c
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum ScopeEnd {
    Normal,
    /// Killed at the memory limit of the scope.
    OverLimit,
    /// Killed for memory, but the scope never came near its limit: the whole computer was short of memory.
    SystemOom,
    /// systemd does not answer.
    Unknown,
}

/// How the scope ended. systemd keeps a scope that ran out of memory as "failed" until it is reset; others vanish.
fn scope_end(unit: &str) -> ScopeEnd {
    let start = Instant::now();
    loop {
        let mut show = Command::new("systemctl");
        show.args(["--user", "show", "-p", "Result,ActiveState,ControlGroup,MemoryPeak,MemoryMax", unit]);
        let Some(out) = ask(&mut show) else { return ScopeEnd::Unknown };
        let get = |k: &str| out.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).unwrap_or("");
        match get("ActiveState") {
            "inactive" => return ScopeEnd::Normal,
            "failed" => {
                let _ = ask(Command::new("systemctl").args(["--user", "reset-failed", unit]));
                return match (get("Result"), get("MemoryPeak").parse::<u64>(), get("MemoryMax").parse::<u64>()) {
                    ("oom-kill", Ok(peak), Ok(max)) if peak < max / 10 * 9 => ScopeEnd::SystemOom,
                    ("oom-kill", ..) => ScopeEnd::OverLimit,
                    _ => ScopeEnd::Normal,
                };
            }
            // still there: background jobs, or systemd has not noticed the end yet
            _ => {
                let events = std::fs::read_to_string(format!("/sys/fs/cgroup{}/memory.events", get("ControlGroup")));
                let killed = events.as_ref().map(|e| e.lines().any(|l| l.strip_prefix("oom_kill ").is_some_and(|n| n != "0")));
                match killed {
                    Ok(false) => return ScopeEnd::Normal,
                    Ok(true) if start.elapsed() > ASK_TIMEOUT => return ScopeEnd::OverLimit,
                    Err(_) if start.elapsed() > ASK_TIMEOUT => return ScopeEnd::Normal,
                    _ => std::thread::sleep(Duration::from_millis(10)),
                }
            }
        }
    }
}

/// What to tell the model when memory (or a lost systemd) explains the end of the command.
fn memory_note(end: ScopeEnd, mem: &str, code: &Result<i32, String>, silent: bool) -> Option<String> {
    let advice = "use fewer parallel jobs, keep big files out of /tmp (files there count as memory), or ask the user to raise KESTREL_BASH_MEM";
    match (end, code) {
        (_, Err(_)) => None, // stopped by the user or by the time limit
        (ScopeEnd::OverLimit, _) => Some(format!("the whole command was killed: over the {} memory limit of kestrel; {}", mem, advice)),
        (ScopeEnd::SystemOom, _) => Some("killed: the computer ran out of memory; use fewer parallel jobs".into()),
        (ScopeEnd::Unknown, Ok(-1 | 137 | 143)) => Some(format!("killed by a signal, possibly over the {} memory limit of kestrel; if so, {}", mem, advice)),
        (ScopeEnd::Unknown, Ok(1)) if silent => {
            Some("exit code 1; the systemd user manager does not answer, so the command may not have started. Check before you run it again".into())
        }
        _ => None,
    }
}

/// The dark web is for the VM only. This catches the usual ways to it from a shell; a script Qwen writes could still
/// open the Tor port, so the system prompt forbids it too.
fn uses_tor(cmd: &str) -> bool {
    let low = cmd.to_lowercase();
    let words: Vec<&str> = low.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let fetches = ["curl", "wget", "http", "https"].iter().any(|w| words.contains(w));
    words.iter().any(|w| matches!(*w, "9050" | "9150" | "torsocks" | "torify" | "torbrowser"))
        || words.windows(2).any(|w| w == ["net", "tor"] || (w[1] == "onion" && matches!(w[0].len(), 16 | 56)))
        || (fetches && low.contains(".onion"))
        || starts_dark_kestrel(&low)
}

/// `kestrel dark`, or the abliterated VM mode, whose router may pick the dark web by itself.
fn starts_dark_kestrel(low: &str) -> bool {
    low.split(['&', ';', '|', '\n', '(', ')']).any(|part| {
        let mut words = part.split_whitespace().map(|w| w.trim_matches(['"', '\'', '`']));
        if !words.any(|w| w == "kestrel" || w.ends_with("/kestrel")) {
            return false;
        }
        let rest: Vec<&str> = words.collect();
        rest.first() == Some(&"dark") || (rest.contains(&"--abliterated") && !rest.contains(&"--chat"))
    })
}

/// The usual local web servers. In bash they would block until the time limit, or be left running after kestrel.
fn starts_server(cmd: &str) -> bool {
    cmd.split(['&', ';', '|', '\n', '(', ')', '{', '}']).any(|part| {
        // VAR=value and wrappers in front
        let mut words = part.split_whitespace().skip_while(|w| w.contains('=') || matches!(*w, "nohup" | "setsid" | "exec" | "env"));
        let prog = words.next().unwrap_or("");
        let rest = words.collect::<Vec<_>>().join(" ");
        match prog.rsplit('/').next().unwrap_or("") {
            p if p.starts_with("python") => rest.contains("-m http.server"),
            "npm" | "pnpm" | "yarn" => matches!(rest.as_str(), "start" | "dev" | "run dev" | "run start"),
            "flask" => rest.starts_with("run"),
            _ => false,
        }
    })
}

/// Numbered lines of a text file. Reads in small pieces: a huge file or a huge single line never fills memory
/// or the model's context.
fn read_file(p: &Path, offset: Option<u64>, limit: Option<u64>) -> Result<String, String> {
    let err = |e: std::io::Error| format!("{}: {}", p.display(), e);
    let meta = std::fs::metadata(p).map_err(err)?;
    if meta.is_dir() {
        return Err(format!("{} is a folder; use bash ls", p.display()));
    }
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", p.display()));
    }
    let mut r = BufReader::with_capacity(64 * 1024, std::fs::File::open(p).map_err(err)?);
    let from = offset.unwrap_or(1).max(1);
    let n = limit.unwrap_or(READ_LINES as u64).min(READ_LINES as u64);
    let mut out = String::new();
    let mut line: Vec<u8> = Vec::new(); // at most LINE_CAP bytes of the current line
    let (mut no, mut len, mut shown, mut scanned) = (1u64, 0usize, 0u64, 0usize);
    let (mut full, mut counted_all) = (false, true);
    loop {
        let buf = r.fill_buf().map_err(err)?;
        let eof = buf.is_empty();
        if eof && len == 0 {
            break;
        }
        let nl = buf.iter().position(|&b| b == b'\n');
        let part = &buf[..nl.unwrap_or(buf.len())];
        let wanted = no >= from && shown < n && !full;
        if wanted {
            line.extend_from_slice(&part[..part.len().min(LINE_CAP - line.len())]);
        }
        len += part.len();
        let used = part.len() + nl.is_some() as usize;
        r.consume(used);
        if nl.is_some() || eof {
            if wanted {
                let cut = if len > line.len() { format!(" [... line cut, {} bytes in total ...]", len) } else { String::new() };
                out.push_str(&format!("{}\t{}{}\n", no, String::from_utf8_lossy(&line).trim_end_matches('\r'), cut));
                shown += 1;
                if out.len() > OUT_CAP {
                    out.push_str("[... cut; use offset/limit ...]\n");
                    full = true;
                }
            }
            line.clear();
            len = 0;
            no += 1;
            if eof {
                break;
            }
        } else {
            len = len.max(1); // inside a line
        }
        if full || shown >= n {
            scanned += used;
            if scanned > COUNT_CAP {
                counted_all = false;
                break;
            }
        }
    }
    let total = no - 1;
    if shown == 0 {
        return Ok(format!("(no lines; file has {} lines)", total));
    }
    if !counted_all {
        out.push_str(&format!("[file has more than {} lines]\n", total));
    } else if from - 1 + shown < total {
        out.push_str(&format!("[file has {} lines]\n", total));
    }
    Ok(sanitize::clean(&out))
}

fn write_file(p: &Path, content: &str) -> Result<String, String> {
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {}", dir.display(), e))?;
    }
    std::fs::write(p, content).map_err(|e| format!("{}: {}", p.display(), e))?;
    Ok(format!("Wrote {} bytes to {}", content.len(), p.display()))
}

fn edit_file(p: &Path, old: &str, new: &str) -> Result<String, String> {
    let text = std::fs::read_to_string(p).map_err(|e| format!("{}: {}", p.display(), e))?;
    if old.is_empty() {
        return Err("\"old\" is empty".into());
    }
    match text.matches(old).count() {
        0 => Err("old text not found in file".into()),
        1 => {
            std::fs::write(p, text.replacen(old, new, 1)).map_err(|e| format!("{}: {}", p.display(), e))?;
            Ok(format!("Edited {}", p.display()))
        }
        n => Err(format!("old text found {} times; include more context so it is unique", n)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(name: &str, args: &str) -> ToolCall {
        ToolCall { id: "c1".into(), name: name.into(), arguments: args.into() }
    }

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("kestrel-agent-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn defs_list_the_tools() {
        let names: Vec<String> = tool_defs().iter().map(|d| d.get("function").unwrap().get_str("name").unwrap().to_string()).collect();
        assert_eq!(names, ["bash", "read", "glob", "grep", "write", "edit", "open_result"]);
        assert!(is_agent_tool("bash") && is_agent_tool("open_result") && !is_agent_tool("search"));
    }

    #[test]
    fn glob_finds_files() {
        let d = tmpdir("glob");
        for f in ["src/b.rs", "src/ui/a.rs", "target/x.rs", ".git/x.rs", "node_modules/x.rs", "py/__pycache__/x.rs", ".github/c.rs"] {
            write_file(&d.join(f), "").unwrap();
        }
        std::os::unix::fs::symlink(&d, d.join("src/loop")).unwrap();
        let mut a = Agent::new(d.clone());
        let mut run = |j: &str| a.run(&call("glob", j), &AtomicBool::new(false));
        assert_eq!(run(r#"{"pattern":"*.rs"}"#), ("◆ glob *.rs".into(), ".github/c.rs\nsrc/b.rs\nsrc/ui/a.rs\n".into()));
        assert_eq!(run(r#"{"pattern":"**/*.rs","path":"src"}"#).1, "src/b.rs\nsrc/ui/a.rs\n");
        assert_eq!(run(&format!(r#"{{"pattern":"{}/src/*.rs"}}"#, d.display())).1, format!("{}/src/b.rs\n", d.display()));
        assert!(run(r#"{"pattern":"*.zig"}"#).1.contains("No files"));
        assert!(run(r#"{"pattern":"*","path":"nope"}"#).0.ends_with('✗') && run("{}").0.ends_with('✗'));
        for i in 0..300 {
            write_file(&d.join(format!("many/{:03}.txt", i)), "").unwrap();
        }
        let out = run(r#"{"pattern":"*.txt"}"#).1;
        assert!(out.starts_with("many/000.txt\n") && out.lines().count() == crate::files::GLOB_MAX + 1 && out.contains("100 more"), "{}", out);
    }

    #[test]
    fn grep_finds_text() {
        let d = tmpdir("grep");
        write_file(&d.join("src/a.rs"), "fn main() {}\nlet Needle = 1;\n").unwrap();
        write_file(&d.join("b.txt"), "a needle; $(touch hacked) 'quote'\n").unwrap();
        write_file(&d.join("target/c.txt"), "needle\n").unwrap();
        write_file(&d.join("many.log"), &format!("{}\n", "row".repeat(500)).repeat(1000)).unwrap();
        let mut a = Agent::new(d.clone());
        let mut run = |j: &str| a.run(&call("grep", j), &AtomicBool::new(false));
        let (label, out) = run(r#"{"pattern":"needle"}"#);
        assert_eq!(label, "◆ grep needle");
        assert!(out.contains("b.txt:1:a needle") && !out.contains("a.rs") && !out.contains("target") && !out.contains("./"), "{}", out);
        let out = run(r#"{"pattern":"needle","case_insensitive":true,"glob":"*.rs"}"#).1;
        assert!(out.contains("src/a.rs:2:") && !out.contains("b.txt"), "{}", out);
        assert!(run(r#"{"pattern":"needle","path":"b.txt"}"#).1.contains("b.txt:1:"));
        for p in ["src", "src/", "src//", "./src/"] {
            let out = run(&format!(r#"{{"pattern":"Needle","path":"{}"}}"#, p)).1;
            assert!(out.contains("src/a.rs:2:") && !out.contains("src//a.rs"), "{}: {}", p, out);
        }
        assert!(run(r#"{"pattern":"$(touch hacked) 'quote'"}"#).0.contains("grep"));
        assert!(!d.join("hacked").exists(), "a pattern is never run");
        assert!(run(r#"{"pattern":"zzzz"}"#).1.contains("No matches"));
        assert!(run(r#"{"pattern":"-zzzz"}"#).1.contains("No matches"));
        assert!(run(r#"{"pattern":"(","glob":"*.txt"}"#).0.starts_with("◆ grep ("));
        assert!(run(r#"{"pattern":"x","path":"nope"}"#).0.ends_with('✗') && run("{}").0.ends_with('✗'));
        let out = run(r#"{"pattern":"row"}"#).1;
        assert!(out.len() < OUT_CAP + 500 && out.lines().count() <= crate::files::GREP_MAX + 3 && out.contains("more"), "{}", out.len());
    }

    #[test]
    fn write_and_edit_are_recorded_for_undo() {
        let d = tmpdir("undo").canonicalize().unwrap();
        write_file(&d.join("a.txt"), "one two").unwrap();
        let mut a = Agent::new(d.clone());
        let no = AtomicBool::new(false);
        a.run(&call("edit", r#"{"path":"a.txt","old":"one","new":"1"}"#), &no);
        a.run(&call("edit", r#"{"path":"a.txt","old":"two","new":"2"}"#), &no);
        a.run(&call("write", r#"{"path":"sub/new.txt","content":"x"}"#), &no);
        a.run(&call("edit", r#"{"path":"none.txt","old":"a","new":"b"}"#), &no);
        let s = std::mem::take(&mut a.undo).finish().unwrap();
        assert_eq!(s.undo(&d, false).unwrap().len(), 2);
        assert_eq!(std::fs::read_to_string(d.join("a.txt")).unwrap(), "one two");
        assert!(!d.join("sub").exists());
    }

    #[test]
    fn open_result_reads_its_arguments() {
        let a = Agent::new("/work".into());
        let t = |j: &str| a.open_target(&json::parse(j).unwrap());
        assert_eq!(t(r#"{"path":"game/index.html"}"#), Ok(Target::Path("/work/game/index.html".into())));
        assert_eq!(
            t(r#"{"command":"python app.py","url":"http://127.0.0.1:5000/"}"#),
            Ok(Target::Command { command: "python app.py".into(), url: Some("http://127.0.0.1:5000/".into()), cwd: "/work".into() })
        );
        assert!(t("{}").is_err() && t(r#"{"url":"http://127.0.0.1:5000/"}"#).is_err() && t(r#"{"path":"a","command":"b"}"#).is_err());
        let (label, out) = Agent::new(tmpdir("open")).run(&call("open_result", r#"{"path":"nope.html"}"#), &AtomicBool::new(false));
        assert!(label.starts_with("▶ open ") && label.ends_with("nope.html ✗") && out.starts_with("Error"), "{} {}", label, out);
    }

    #[test]
    fn bash_runs_in_cwd_and_reports_exit() {
        let d = tmpdir("bash");
        let mut a = Agent::new(d.clone());
        let (label, out) = a.run(&call("bash", r#"{"command":"pwd; echo oops >&2; exit 3"}"#), &AtomicBool::new(false));
        assert_eq!(label, "$ pwd; echo oops >&2; exit 3 ✗");
        assert!(out.contains(d.to_str().unwrap()), "{}", out);
        assert!(out.contains("oops"));
        assert!(out.contains("exit code 3"));
        let (label, out) = a.run(&call("bash", r#"{"command":"echo hi"}"#), &AtomicBool::new(false));
        assert_eq!(label, "$ echo hi");
        assert!(out.starts_with("hi"), "{}", out);
    }

    #[test]
    fn bash_times_out_and_caps_output() {
        let mut a = Agent::new(tmpdir("slow"));
        a.timeout = Duration::from_millis(500);
        let t = std::time::Instant::now();
        let (label, out) = a.run(&call("bash", r#"{"command":"sleep 30"}"#), &AtomicBool::new(false));
        assert!(t.elapsed() < Duration::from_secs(5));
        assert!(label.ends_with('✗') && out.contains("timed out"), "{}", out);
        a.timeout = BASH_TIMEOUT;
        let (_, out) = a.run(&call("bash", r#"{"command":"yes x | head -c 200000"}"#), &AtomicBool::new(false));
        assert!(out.len() < OUT_CAP + 200, "{}", out.len());
        assert!(out.contains("bytes cut"));
    }

    #[test]
    fn memory_limit_is_checked() {
        let m = |v: &str| mem_limit(Some(v));
        assert_eq!(mem_limit(None).as_deref(), Some("4G"));
        assert_eq!(m("off"), None);
        assert_eq!(m(" OFF "), None);
        for (v, want) in [("8G", "8G"), ("512m", "512M"), ("16384K", "16384K"), ("1T", "1T"), ("50%", "50%"), ("100%", "100%")] {
            assert_eq!(m(v).as_deref(), Some(want));
        }
        for v in ["", "4", "G", "%", "0G", "0%", "101%", "1K", "15M", "-1G", "+8G", "1.5G", "8GB", "8 G", "infinity", "8G -p PrivateNetwork=1", "8G\n", "99999999999999999999G", "18446744073709551615T", "2000T", "8é"] {
            assert_eq!(m(v).as_deref(), Some(if v == "8G\n" { "8G" } else { "4G" }), "{:?}", v);
        }
    }

    #[test]
    fn probe_fails_quickly_without_systemd() {
        assert!(!probe("/nonexistent/systemd-run"));
        assert!(!probe("false") && !probe("true")); // starts, but shows no limit
        let hang = tmpdir("probe").join("hang");
        std::fs::write(&hang, "#!/bin/sh\nexec sleep 30\n").unwrap();
        std::fs::set_permissions(&hang, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let t = Instant::now();
        assert!(!probe(hang.to_str().unwrap()));
        assert!(t.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn memory_notes_claim_only_what_is_known() {
        let note = |end, code| memory_note(end, "4G", &code, true).unwrap_or_default();
        assert!(note(ScopeEnd::OverLimit, Ok(137)).starts_with("the whole command was killed: over the 4G memory limit of kestrel; use fewer"));
        assert!(note(ScopeEnd::OverLimit, Ok(0)).starts_with("the whole command was killed: over"));
        assert!(note(ScopeEnd::SystemOom, Ok(-1)).contains("computer ran out"));
        assert!(note(ScopeEnd::Unknown, Ok(-1)).contains("possibly"));
        assert!(note(ScopeEnd::Unknown, Ok(1)).contains("may not have started"));
        assert_eq!(note(ScopeEnd::Unknown, Ok(2)), "");
        assert_eq!(note(ScopeEnd::Normal, Ok(-1)), "");
        assert_eq!(note(ScopeEnd::OverLimit, Err("timed out".into())), "");
    }

    /// An agent with the fuse, or None (test skipped) where there is no systemd user manager.
    fn fused(tag: &str, mem: &str) -> Option<Agent> {
        if !fuse_works() {
            eprintln!("skipped: no systemd user manager");
            return None;
        }
        let mut a = Agent::new(tmpdir(tag));
        a.mem = Some(mem.into());
        Some(a)
    }

    fn sh(a: &Agent, cmd: &str) -> Result<String, String> {
        a.bash(cmd, &AtomicBool::new(false))
    }

    #[test]
    fn fuse_kills_a_command_over_the_limit() {
        let Some(a) = fused("oom", "64M") else { return };
        let hog = "head -c 300000000 /dev/zero | tail -c 299999999 >/dev/null";
        for cmd in [format!("echo begin; {}; sleep 5", hog), format!("echo begin; ({}) || true", hog)] {
            let out = sh(&a, &cmd).unwrap_err();
            assert!(out.starts_with("begin") && out.contains("[the whole command was killed: over the 64M memory limit of kestrel;"), "{}", out);
        }
        // other ends are not blamed on memory
        assert_eq!(sh(&a, "kill -9 $$").unwrap_err(), "(no output)\n[exit code signal]");
        assert_eq!(sh(&a, "exit 137").unwrap_err(), "(no output)\n[exit code 137]");
        assert_eq!(sh(&a, "sleep 1 >/dev/null & exit 3").unwrap_err(), "(no output)\n[exit code 3]");
    }

    #[test]
    fn fuse_changes_nothing_else() {
        let Some(a) = fused("same", "256M") else { return };
        let mut plain = Agent::new(a.cwd.clone());
        plain.mem = None;
        // $$, ${HOME} and % must reach bash as written
        let state = "env | grep -v '^_=' | sort; pwd; umask; nice; ulimit -a; ulimit -Ha; grep -E '^(Uid|Gid|Groups|Cap|NoNew|Seccomp:|SigIgn|SigBlk)' /proc/self/status; readlink /proc/self/ns/*; echo \"${HOME} $HOME 50%\"; [ $$ = $(cut -d' ' -f5 /proc/$$/stat) ] && echo leader; echo err >&2; readlink /proc/$$/fd/0";
        let out = sh(&a, state).unwrap();
        assert_eq!(out, sh(&plain, state).unwrap());
        assert!(out.contains("leader\nerr\n/dev/null"), "{}", out);
        assert!(sh(&a, "cat /proc/self/cgroup").unwrap().contains("/kestrel-bash-"));
        assert!(!sh(&plain, "cat /proc/self/cgroup").unwrap().contains("/kestrel-bash-"));
    }

    #[test]
    fn stopping_kills_everything_in_the_scope() {
        let Some(mut a) = fused("stop", "256M") else { return };
        a.timeout = Duration::from_millis(700);
        let t = Instant::now();
        let out = sh(&a, "sleep 61 & echo $!; setsid sleep 62 & echo $!; sleep 63").unwrap_err();
        assert!(t.elapsed() < Duration::from_secs(5) && out.contains("timed out"), "{}", out);
        let pids: Vec<&str> = out.lines().filter(|l| l.parse::<u32>().is_ok()).collect();
        assert_eq!(pids.len(), 2, "{}", out);
        std::thread::sleep(Duration::from_millis(200));
        for p in pids {
            let cmdline = std::fs::read_to_string(format!("/proc/{}/cmdline", p)).unwrap_or_default();
            assert!(!cmdline.contains("sleep"), "{} still runs", p);
        }
    }

    /// cargo test fuse_overhead -- --ignored --nocapture
    #[test]
    #[ignore]
    fn fuse_overhead() {
        let Some(mut a) = fused("time", "4G") else { return };
        for _ in 0..2 {
            let t = Instant::now();
            for _ in 0..50 {
                sh(&a, "true").unwrap();
            }
            println!("mem {:?}: {:?} per command", a.mem, t.elapsed() / 50);
            a.mem = None;
        }
        let t = Instant::now();
        assert!(probe("systemd-run"));
        println!("probe: {:?}", t.elapsed());
    }

    #[test]
    fn servers_are_sent_to_open_result() {
        for c in ["python3 -m http.server 8123", "cd x && python -m http.server &", "PORT=3000 npm run dev", "flask run", "cd x && (python3 -m http.server 8471 >/dev/null 2>&1 &) && sleep 1", "nohup python3 -m http.server &", "{ npm start; }"] {
            assert!(starts_server(c), "{}", c);
        }
        for c in ["grep -rn http.server .", "npm run build", "pkill -f 'http.server'", "echo flask run"] {
            assert!(!starts_server(c), "{}", c);
        }
        let t = Instant::now();
        let (label, out) = Agent::new(tmpdir("server")).run(&call("bash", r#"{"command":"python3 -m http.server 0"}"#), &AtomicBool::new(false));
        assert!(t.elapsed() < Duration::from_secs(1) && label.ends_with('✗') && out.contains("open_result"), "{}", out);
    }

    #[test]
    fn laptop_commands_never_use_tor() {
        let onion = "a2".repeat(28);
        let bad = [
            "curl --socks5-hostname 127.0.0.1:9050 https://example.org".to_string(),
            "torsocks wget x".into(),
            "cachy-research run x 'q' --net tor".into(),
            "~/cachyos-replica/bin/kestrel --net=tor hi".into(),
            "kestrel --force-net  tor hi".into(),
            format!("echo {}.onion", onion),
            "curl http://short.onion/".into(),
            "kestrel dark 'who runs x'".into(),
            "cd /tmp && ~/cachyos-replica/bin/kestrel dark --plain hi".into(),
            "bash -c \"kestrel dark hi\"".into(),
            "kestrel --plain --abliterated hi".into(),
        ];
        for c in &bad {
            assert!(uses_tor(c), "{}", c);
        }
        for c in ["git log --oneline | grep factor", "grep -rn '.onion' src", "cachy-research run x 'q' --net internet", "ls 19050",
            "kestrel abl --plain hi", "kestrel --abliterated --chat hi", "cd kestrel && grep -rn dark src", "ls ~/kestrel; echo dark"] {
            assert!(!uses_tor(c), "{}", c);
        }
        for tool in ["bash", "open_result"] {
            let args = format!(r#"{{"command":"{}"}}"#, bad[0]);
            let (label, out) = Agent::new(tmpdir("tor")).run(&call(tool, &args), &AtomicBool::new(false));
            assert!(label.ends_with('✗') && out.contains("dark web"), "{} {}", label, out);
        }
    }

    #[test]
    fn bash_stops_on_cancel() {
        let mut a = Agent::new(tmpdir("cancel"));
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let c2 = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            c2.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        let t = std::time::Instant::now();
        let (_, out) = a.run(&call("bash", r#"{"command":"sleep 30"}"#), &cancel);
        assert!(t.elapsed() < Duration::from_secs(5));
        assert!(out.contains("stopped"), "{}", out);
    }

    #[test]
    fn write_read_edit_roundtrip() {
        let d = tmpdir("files");
        let mut a = Agent::new(d.clone());
        let no = AtomicBool::new(false);
        let (label, out) = a.run(&call("write", r#"{"path":"sub/a.txt","content":"one\ntwo\nthree\n"}"#), &no);
        assert_eq!(label, "✎ write sub/a.txt");
        assert!(out.contains("14 bytes"), "{}", out);
        assert_eq!(std::fs::read_to_string(d.join("sub/a.txt")).unwrap(), "one\ntwo\nthree\n");
        let (label, out) = a.run(&call("read", r#"{"path":"sub/a.txt"}"#), &no);
        assert_eq!(label, "▤ read sub/a.txt");
        assert!(out.contains("1\tone") && out.contains("3\tthree"), "{}", out);
        let (_, out) = a.run(&call("read", r#"{"path":"sub/a.txt","offset":2,"limit":1}"#), &no);
        assert!(out.contains("2\ttwo") && !out.contains("one") && !out.contains("three"), "{}", out);
        let (label, _) = a.run(&call("edit", r#"{"path":"sub/a.txt","old":"two","new":"2"}"#), &no);
        assert_eq!(label, "✎ edit sub/a.txt");
        assert_eq!(std::fs::read_to_string(d.join("sub/a.txt")).unwrap(), "one\n2\nthree\n");
    }

    #[test]
    fn read_is_bounded() {
        let d = tmpdir("bounded");
        let p = d.join("one-line.json");
        std::fs::write(&p, "x".repeat(5_000_000)).unwrap();
        let out = read_file(&p, None, None).unwrap();
        assert!(out.len() < 5000 && out.contains("5000000 bytes in total"), "{}", out.len());
        std::fs::write(&p, "abc def\n".repeat(50_000)).unwrap();
        let out = read_file(&p, None, None).unwrap();
        assert!(out.len() < OUT_CAP + 200 && out.contains("[file has 50000 lines]"), "{}", out.len());
        let out = read_file(&p, Some(49_999), None).unwrap();
        assert_eq!(out, "49999\tabc def\n50000\tabc def\n");
        std::fs::write(&p, "a\r\n\nlast").unwrap();
        assert_eq!(read_file(&p, None, None).unwrap(), "1\ta\n2\t\n3\tlast\n");
        std::fs::write(&p, "").unwrap();
        assert_eq!(read_file(&p, None, None).unwrap(), "(no lines; file has 0 lines)");
        assert!(read_file(Path::new("/dev/zero"), None, None).unwrap_err().contains("not a regular file"));
    }

    #[test]
    fn edit_needs_unique_match_and_errors_are_marked() {
        let d = tmpdir("edit");
        std::fs::write(d.join("b.txt"), "x x").unwrap();
        let mut a = Agent::new(d.clone());
        let no = AtomicBool::new(false);
        let (label, out) = a.run(&call("edit", r#"{"path":"b.txt","old":"x","new":"y"}"#), &no);
        assert!(label.ends_with('✗') && out.contains("2 times"), "{}", out);
        let (_, out) = a.run(&call("edit", r#"{"path":"b.txt","old":"z","new":"y"}"#), &no);
        assert!(out.contains("not found"), "{}", out);
        let (label, out) = a.run(&call("read", r#"{"path":"nope.txt"}"#), &no);
        assert!(label.ends_with('✗') && out.starts_with("Error"), "{}", out);
        let (_, out) = a.run(&call("bash", "{}"), &no);
        assert!(out.starts_with("Error"));
        // absolute paths work too
        let abs = d.join("c.txt");
        let args = format!(r#"{{"path":"{}","content":"z"}}"#, abs.display());
        a.run(&call("write", &args), &no);
        assert_eq!(std::fs::read_to_string(abs).unwrap(), "z");
    }
}
