//! The `bash` tool: run a command, keep a bounded part of its output, and stop it at the time limit or when the user asks.

use super::memory_limit::{ask, fused_bash, fuse_works, memory_note, new_unit, scope_end, ScopeEnd, FUSE};
use super::{root, Agent};
use crate::sanitize;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

/// More of one output is not kept, not even for a file.
const KEEP: usize = 8 * 1024 * 1024;

/// Keeps the first and last KEEP/2 bytes of a stream and counts what was cut.
#[derive(Default)]
struct Capped {
    head: Vec<u8>,
    tail: Vec<u8>,
    total: usize,
}

impl Capped {
    fn push(&mut self, b: &[u8]) {
        self.total += b.len();
        let half = KEEP / 2;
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
        let kept = self.head.len() + self.tail.len().min(KEEP / 2);
        if self.total > kept {
            s.push_str(&format!("\n[... {} bytes cut ...]\n", self.total - kept));
        }
        let t = &self.tail[self.tail.len().saturating_sub(KEEP / 2)..];
        s.push_str(&String::from_utf8_lossy(t));
        sanitize::clean(&s)
    }
}

/// `start` with the memory limit, if there can be one: then also the limit and the name of its scope. The caller adds the
/// arguments of bash. Terminals start the same way.
pub(super) fn start_bash(mem: Option<&str>, start: &[&str]) -> (Command, Option<(String, String)>) {
    let fuse = mem.filter(|_| fuse_works()).map(|m| (m.to_string(), new_unit()));
    let mut c = match &fuse {
        Some((mem, unit)) => fused_bash(mem, unit, start),
        None => {
            let mut c = Command::new(start[0]);
            c.args(&start[1..]);
            c
        }
    };
    c.env(super::inside::MARK, "1");
    (c, fuse)
}

impl Agent {
    /// Ok(output) for exit 0; Err(output + exit code) otherwise.
    pub(super) fn bash(&self, cmd: &str, cancel: &AtomicBool) -> Result<String, String> {
        #[cfg(not(windows))]
        let start = root::bash(cmd);
        #[cfg(windows)]
        let start: &[&str] = &["powershell", "-NoProfile", "-Command"];
        let (mut c, fuse) = start_bash(self.mem.as_deref(), start);
        #[cfg(not(windows))]
        c.arg("-c").arg(format!("exec 2>&1\n{}", cmd));
        #[cfg(windows)]
        c.arg(cmd);
        let (text, code) = self.run_command(c, cancel, fuse.as_ref().map(|f| f.1.as_str()));
        let silent = text.is_empty();
        let mut text = if text.trim().is_empty() { "(no output)".to_string() } else { text };
        #[cfg(not(windows))]
        let needs_root = start.len() > 1 && root::needed(&text, code == Ok(0));
        #[cfg(windows)]
        let needs_root = false;
        text = self.fit(text, true);
        if needs_root {
            text.push_str(root::NOTE);
        }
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
    pub(super) fn run_command(&self, mut cmd: Command, cancel: &AtomicBool, unit: Option<&str>) -> (String, Result<i32, String>) {
        cmd.current_dir(&self.cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped());
        #[cfg(not(windows))]
        cmd.stderr(Stdio::null());
        #[cfg(windows)]
        cmd.stderr(Stdio::piped());
        let child = crate::sys::own_group(&mut cmd).spawn();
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
        #[cfg(windows)]
        if let Some(mut err) = child.stderr.take() {
            let b3 = buf.clone();
            std::thread::spawn(move || {
                let mut chunk = [0u8; 8192];
                while let Ok(n) = err.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    b3.lock().unwrap().push(&chunk[..n]);
                }
            });
        }
        let start = Instant::now();
        let kill = |pid: u32| {
            crate::sys::kill_group_hard(pid);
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

#[cfg(all(test, unix))]
mod tests {
    use crate::agent::tests::{call, tmpdir};
    use super::super::{BASH_TIMEOUT, OUT_CAP};
    use super::*;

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
}
