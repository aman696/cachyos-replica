//! Laptop tools for chat mode: `bash`, `read`, `write`, `edit`, `open_result`. Full auto: Qwen runs them without asking
//! (Aman's choice). Runs in kestrel's working directory as the user.

use crate::engine::ToolCall;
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
 {"type":"function","function":{"name":"write","description":"Create or overwrite a file with the given content (parent folders are created).","parameters":{"type":"object","properties":{"path":{"type":"string"},"content":{"type":"string"}},"required":["path","content"]}}},
 {"type":"function","function":{"name":"edit","description":"Replace one exact piece of text in a file. 'old' must appear exactly once; include enough context.","parameters":{"type":"object","properties":{"path":{"type":"string"},"old":{"type":"string"},"new":{"type":"string"}},"required":["path","old","new"]}}},
 {"type":"function","function":{"name":"open_result","description":"Show finished work on the user's screen. Give ONE of: 'path' = a file made in this session (page, image, document; opens in its default app) or a folder with index.html (served locally, opens in the browser; use this when the page loads other files); 'command' = a program with its own window, or a server together with 'url' (http://127.0.0.1:PORT/...), which opens when the server answers. Commands run in the foreground (no &), without a terminal, and stop when kestrel exits. Call it again to restart after a change. If it fails you get the output.","parameters":{"type":"object","properties":{"path":{"type":"string"},"command":{"type":"string"},"url":{"type":"string"}}}}}
]"#,
    )
    .expect("static tool defs");
    v.as_arr().unwrap().to_vec()
}

pub fn is_agent_tool(name: &str) -> bool {
    matches!(name, "bash" | "read" | "write" | "edit" | "open_result")
}

pub struct Agent {
    pub cwd: PathBuf,
    pub timeout: Duration,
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
        Agent { cwd, timeout: BASH_TIMEOUT }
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
            "read" | "write" | "edit" => {
                let Some(p) = s("path").filter(|p| !p.trim().is_empty()) else {
                    return (format!("{} (no path) ✗", call.name), format!("Error: {} needs a \"path\"", call.name));
                };
                let icon = if call.name == "read" { "▤" } else { "✎" };
                let label = format!("{} {} {}", icon, call.name, short(&p, 70));
                let full = self.path(&p);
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

    /// Ok(output) for exit 0; Err(output + exit code) otherwise.
    fn bash(&self, cmd: &str, cancel: &AtomicBool) -> Result<String, String> {
        use std::os::unix::process::CommandExt;
        let mut child = Command::new("bash")
            .arg("-c")
            .arg(format!("exec 2>&1\n{}", cmd))
            .current_dir(&self.cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .map_err(|e| format!("cannot start bash: {}", e))?;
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
                break None;
            }
            std::thread::sleep(Duration::from_millis(30));
        };
        // Background jobs may keep the pipe open; don't wait for them long.
        let _ = done_rx.recv_timeout(Duration::from_secs(2));
        let text = buf.lock().unwrap().text();
        let text = if text.trim().is_empty() { "(no output)".to_string() } else { text };
        match (why, status) {
            (Some(w), _) => Err(format!("{}\n[{} after {} s]", text, w, start.elapsed().as_secs())),
            (None, Some(st)) if st.success() => Ok(text),
            (None, Some(st)) => Err(format!("{}\n[exit code {}]", text, st.code().map(|c| c.to_string()).unwrap_or("signal".into()))),
            (None, None) => Err(text),
        }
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
        assert_eq!(names, ["bash", "read", "write", "edit", "open_result"]);
        assert!(is_agent_tool("bash") && is_agent_tool("open_result") && !is_agent_tool("search"));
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
        ];
        for c in &bad {
            assert!(uses_tor(c), "{}", c);
        }
        for c in ["git log --oneline | grep factor", "grep -rn '.onion' src", "cachy-research run x 'q' --net internet", "ls 19050"] {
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
