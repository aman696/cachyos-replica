//! One running MCP server: its process, JSON-RPC over its stdin and stdout, the time limits, and how it is ended.

use super::config::Spec;
use super::tools::{clip, obj, text};
use crate::json::{self, Val};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::time::{Duration, Instant};

const PROTOCOL: &str = "2025-06-18";
/// Versions whose tools/list and tools/call are the same for us.
const PROTOCOLS: [&str; 4] = ["2024-11-05", "2025-03-26", PROTOCOL, "2025-11-25"];
const LINE_CAP: usize = 4 * 1024 * 1024;
const MAX_PAGES: usize = 20;
/// Wait this long after closing stdin, and again after SIGTERM.
const STOP_WAIT: Duration = Duration::from_millis(700);
const POLL: Duration = Duration::from_millis(30);

enum Msg {
    Line(Vec<u8>),
    TooLong,
    End,
}

#[derive(Debug)]
pub(super) enum Fail {
    Stopped,
    Timeout,
    Other(String),
}

/// One running server. Two threads do the reading and writing, so a server that hangs never blocks a call.
pub(super) struct Server {
    child: Child,
    /// None: stdin is closed.
    pub(super) input: Option<SyncSender<String>>,
    output: Receiver<Msg>,
    next_id: u64,
    /// Why it cannot be used any more.
    dead: Option<String>,
    /// A request was given up, so its answer may still come.
    late: bool,
    pub(super) preset: bool,
}

impl Server {
    /// Start it, shake hands and get its tools.
    pub(super) fn start(spec: &Spec, limit: Duration, cancel: &AtomicBool) -> Result<(Server, Vec<Val>), String> {
        let mut child = Command::new(&spec.command)
            .args(&spec.args)
            .envs(spec.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .map_err(|e| format!("cannot start {}: {}", spec.command, e))?;
        let (mut stdin, stdout) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        // both queues are short: a server that floods us, or does not read, waits instead of filling memory
        let (input, lines) = mpsc::sync_channel::<String>(32);
        let (tx, output) = mpsc::sync_channel(4);
        std::thread::spawn(move || {
            for l in lines {
                if stdin.write_all(l.as_bytes()).and_then(|_| stdin.flush()).is_err() {
                    break;
                }
            }
        });
        std::thread::spawn(move || read_lines(stdout, tx));
        let mut s = Server { child, input: Some(input), output, next_id: 1, dead: None, late: false, preset: spec.preset };
        let list = s.handshake(limit, cancel).map_err(|e| match e {
            Fail::Stopped => "stopped by user".to_string(),
            Fail::Timeout => format!("no answer within {} s while starting", limit.as_secs()),
            Fail::Other(e) => e,
        })?;
        Ok((s, list))
    }

    fn handshake(&mut self, limit: Duration, cancel: &AtomicBool) -> Result<Vec<Val>, Fail> {
        let me = obj([("name", text("kestrel")), ("version", text(env!("CARGO_PKG_VERSION")))]);
        let hello = obj([("protocolVersion", text(PROTOCOL)), ("capabilities", obj([])), ("clientInfo", me)]);
        let r = self.request("initialize", hello, Instant::now() + limit, cancel)?;
        let version = r.get_str("protocolVersion").unwrap_or("(none)");
        if !PROTOCOLS.contains(&version) {
            return Err(Fail::Other(format!("it speaks an unknown MCP version: {}", clip(version, 30))));
        }
        self.send(obj([("method", text("notifications/initialized"))])).map_err(Fail::Other)?;
        let end = Instant::now() + limit; // for all pages together
        let mut list = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let params = cursor.as_ref().map_or(obj([]), |c| obj([("cursor", text(c))]));
            let r = self.request("tools/list", params, end, cancel)?;
            list.extend_from_slice(r.get("tools").and_then(Val::as_arr).ok_or(Fail::Other("its list of tools is malformed".into()))?);
            let next = r.get_str("nextCursor").map(str::to_string);
            if next.is_none() || next == cursor {
                break;
            }
            cursor = next;
        }
        Ok(list)
    }

    /// Queue one message; never waits.
    fn send(&mut self, mut msg: Val) -> Result<(), String> {
        if let Val::Obj(m) = &mut msg {
            m.insert("jsonrpc".into(), text("2.0"));
        }
        match self.input.as_ref().map(|i| i.try_send(msg.to_json() + "\n")) {
            Some(Err(mpsc::TrySendError::Full(_))) => Err("the server does not read its input".into()),
            // if it has ended, the reader says so
            _ => Ok(()),
        }
    }

    /// Send a request and wait for its answer. Each has a new number, so a late answer to an earlier one is ignored.
    pub(super) fn request(&mut self, method: &str, params: Val, end: Instant, cancel: &AtomicBool) -> Result<Val, Fail> {
        if let Some(d) = &self.dead {
            return Err(Fail::Other(d.clone()));
        }
        if cancel.load(Ordering::SeqCst) {
            return Err(Fail::Stopped);
        }
        let id = self.next_id;
        self.next_id += 1;
        self.send(obj([("id", Val::Num(id as f64)), ("method", text(method)), ("params", params)])).map_err(Fail::Other)?;
        loop {
            let why = if cancel.load(Ordering::SeqCst) {
                Fail::Stopped
            } else if Instant::now() >= end {
                Fail::Timeout
            } else {
                match self.output.recv_timeout(POLL) {
                    Ok(Msg::Line(l)) => {
                        if let Some(res) = self.incoming(&l, id) {
                            return res.map_err(Fail::Other);
                        }
                    }
                    // it carries no number: after a request that timed out it is most likely the late answer to that one
                    Ok(Msg::TooLong) if std::mem::take(&mut self.late) => {}
                    Ok(Msg::TooLong) => return Err(Fail::Other(format!("the server's answer is larger than {} MiB; the action may still have happened", LINE_CAP >> 20))),
                    Ok(Msg::End) | Err(RecvTimeoutError::Disconnected) => {
                        let d = format!("the server has ended ({}); its tools are gone until kestrel is restarted", self.stop());
                        self.dead = Some(d.clone());
                        return Err(Fail::Other(d));
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                }
                continue;
            };
            self.late = true;
            let reason = if matches!(why, Fail::Stopped) { "stopped by user" } else { "timed out" };
            let params = obj([("requestId", Val::Num(id as f64)), ("reason", text(reason))]);
            let _ = self.send(obj([("method", text("notifications/cancelled")), ("params", params)]));
            return Err(why);
        }
    }

    /// Handle one line: the answer to request `id`, if it is that. Lines that are not JSON (a log) are ignored.
    fn incoming(&mut self, line: &[u8], id: u64) -> Option<Result<Val, String>> {
        let msgs = match json::parse(&String::from_utf8_lossy(line)).ok()? {
            Val::Arr(a) => a, // version 2025-03-26 has batches
            v => vec![v],
        };
        let mut answer = None;
        for m in msgs {
            let from = m.get("id").filter(|i| matches!(i, Val::Num(_)) || i.as_str().is_some_and(|s| s.len() <= 200));
            if let Some(method) = m.get_str("method") {
                let Some(from) = from.cloned() else { continue }; // a notification
                let reply = if method == "ping" {
                    ("result", obj([]))
                } else {
                    ("error", obj([("code", Val::Num(-32601.0)), ("message", text("method not found"))]))
                };
                let _ = self.send(obj([("id", from), reply]));
            } else if from.and_then(Val::as_u64) == Some(id) {
                answer = Some(match (m.get("error"), m.get("result")) {
                    (Some(e), _) if *e != Val::Null => Err(format!(
                        "the server refused: {} (code {})",
                        clip(e.get_str("message").unwrap_or("no reason given"), 2000),
                        e.get("code").and_then(Val::as_f64).unwrap_or(0.0)
                    )),
                    (_, Some(r)) => Ok(r.clone()),
                    _ => Err("the server's answer has no result".into()),
                });
            }
        }
        answer
    }

    /// End the server and everything in its process group: close stdin, then SIGTERM, then SIGKILL. The child is collected
    /// last: until then its number, which is also the group's, cannot be given to another process.
    fn stop(&mut self) -> String {
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        self.input = None;
        if self.dead.is_none() {
            let group = -(self.child.id() as i32);
            if !self.ends_within(STOP_WAIT) {
                unsafe { kill(group, 15) };
                self.ends_within(STOP_WAIT);
            }
            unsafe { kill(group, 9) };
        }
        self.child.wait().map_or("unknown status".into(), |s| s.to_string())
    }

    fn ends_within(&self, d: Duration) -> bool {
        let end = Instant::now() + d;
        while running(self.child.id()) {
            if Instant::now() >= end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        true
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Is the process there, and not only waiting to be collected?
fn running(pid: u32) -> bool {
    let stat = std::fs::read_to_string(format!("/proc/{}/stat", pid)).unwrap_or_default();
    // "PID (NAME) STATE ...": the name may have brackets too
    stat.rsplit_once(") ").is_some_and(|(_, r)| !r.starts_with(['Z', 'X']))
}

/// Pass on the server's lines. A line over the cap is reported at once and dropped as it comes.
fn read_lines(out: impl Read, tx: SyncSender<Msg>) {
    let mut r = BufReader::with_capacity(64 * 1024, out);
    let mut line = Vec::new();
    let mut skip = false;
    loop {
        let buf = match r.fill_buf() {
            Ok(b) if !b.is_empty() => b,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            _ => break,
        };
        let nl = buf.iter().position(|&b| b == b'\n');
        let part = &buf[..nl.unwrap_or(buf.len())];
        if !skip && line.len() + part.len() > LINE_CAP {
            skip = true;
            line = Vec::new();
            if tx.send(Msg::TooLong).is_err() {
                return;
            }
        }
        if !skip {
            line.extend_from_slice(part);
        }
        let used = part.len() + nl.is_some() as usize;
        r.consume(used);
        if nl.is_some() {
            if !skip && !line.is_empty() && tx.send(Msg::Line(std::mem::take(&mut line))).is_err() {
                return;
            }
            skip = false;
        }
    }
    let _ = tx.send(Msg::End);
}

#[cfg(test)]
impl Server {
    /// Without a running program behind it.
    pub(super) fn idle() -> Server {
        let child = Command::new("true").process_group(0).spawn().unwrap();
        Server { child, input: None, output: mpsc::sync_channel(1).1, next_id: 1, dead: None, late: false, preset: false }
    }
}

#[cfg(test)]
mod tests {
    use super::super::fake_server::{call, fake, spec, start, NO};
    use super::super::{Limits, Mcp};
    use super::*;
    use crate::engine::ToolCall;
    use std::path::Path;

    fn gone(pid: u32) -> bool {
        let t = Instant::now();
        while running(pid) && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(POLL);
        }
        !running(pid)
    }

    #[test]
    fn timeout_then_a_correct_call() {
        let (mut m, _) = start(vec![spec("ok")], Duration::from_millis(300));
        let out = call(&mut m, "fake_slow", "{}").1;
        assert!(out.contains("no answer within") && out.contains("may still have happened"), "{}", out);
        m.limits.call = Duration::from_secs(20);
        assert_eq!(call(&mut m, "fake_echo", r#"{"text":"b"}"#).1, "echo b");
        assert!(call(&mut m, "fake_log", "{}").1.contains("timed out"));
    }

    #[test]
    fn cancel_is_quick_and_the_late_answer_is_ignored() {
        let mut m = fake("ok");
        let stop = AtomicBool::new(false);
        let slow = ToolCall { id: "c".into(), name: "fake_slow".into(), arguments: "{}".into() };
        let (out, took) = std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(150));
                stop.store(true, Ordering::SeqCst);
            });
            let t = Instant::now();
            (m.run_step(&slow, false, &stop).1, t.elapsed())
        });
        assert!(out.contains("stopped by user") && took < Duration::from_millis(500), "{} {:?}", out, took);
        assert_eq!(call(&mut m, "fake_echo", r#"{"text":"next"}"#).1, "echo next");
        assert!(call(&mut m, "fake_log", "{}").1.contains(r#""method": "notifications/cancelled""#));
    }

    #[test]
    fn oversized_line_is_an_error_and_the_server_stays() {
        let mut m = fake("ok");
        assert!(call(&mut m, "fake_big", "{}").1.contains("larger than 4 MiB"));
        assert_eq!(call(&mut m, "fake_echo", r#"{"text":"c"}"#).1, "echo c");
    }

    #[test]
    fn endless_line_does_not_fill_memory() {
        let (tx, rx) = mpsc::sync_channel(4);
        let data = std::io::repeat(b'x').take(3 * LINE_CAP as u64).chain(&b"\nok\n\nlast\nrest"[..]);
        std::thread::spawn(move || read_lines(data, tx));
        assert!(matches!(rx.recv(), Ok(Msg::TooLong)));
        assert!(matches!(rx.recv(), Ok(Msg::Line(l)) if l == b"ok"));
        assert!(matches!(rx.recv(), Ok(Msg::Line(l)) if l == b"last"));
        assert!(matches!(rx.recv(), Ok(Msg::End)));
    }

    #[test]
    fn dead_server_is_reported() {
        let mut m = fake("ok");
        for _ in 0..2 {
            let out = call(&mut m, "fake_quit", "{}").1;
            assert!(out.contains("the server has ended (exit status: 4)"), "{}", out);
        }
    }

    #[test]
    fn silent_server_times_out_at_start() {
        let limits = Limits { start: Duration::from_millis(300), call: Duration::from_secs(1) };
        let (m, p) = Mcp::with_specs(vec![spec("mute")], limits, &NO);
        assert!(m.tool_defs().is_empty() && p[0].contains("while starting"), "{:?}", p);
    }

    #[test]
    fn drop_stops_the_server_and_its_children() {
        // "stubborn" ignores the closed stdin, and after `child` also SIGTERM
        for mode in ["ok", "stubborn"] {
            let mut m = fake(mode);
            let out = call(&mut m, "fake_child", "{}").1;
            let pids: Vec<u32> = out.split(' ').map(|p| p.parse().unwrap()).collect();
            assert!(pids.len() == 2 && pids.iter().all(|p| running(*p)));
            drop(m);
            assert!(!Path::new(&format!("/proc/{}", pids[0])).exists());
            assert!(gone(pids[1]), "{}", mode);
        }
    }
}
