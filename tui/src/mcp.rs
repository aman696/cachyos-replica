//! Tools from MCP servers (Model Context Protocol): local programs that speak newline-delimited JSON-RPC over stdin and
//! stdout. Servers come from `mcp.toml` in kestrel's data folder; `computer-use-linux` (the desktop's windows) is built
//! in. No network transports. What a server sends is untrusted: sizes are capped and all text is cleaned.

use crate::engine::ToolCall;
use crate::json::{self, Val};
use crate::sanitize;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::time::{Duration, Instant};

const PROTOCOL: &str = "2025-06-18";
/// Versions whose tools/list and tools/call are the same for us.
const PROTOCOLS: [&str; 4] = ["2024-11-05", "2025-03-26", PROTOCOL, "2025-11-25"];
const LINE_CAP: usize = 4 * 1024 * 1024;
/// Characters of one result for the model.
const RESULT_CAP: usize = 30_000;
const DESC_CAP: usize = 1000;
/// Bytes of JSON: one tool's parameters, and all tools together (they are in every prompt).
const SCHEMA_CAP: usize = 8 * 1024;
const DEFS_CAP: usize = 100 * 1024;
const MAX_TOOLS: usize = 64;
const MAX_PAGES: usize = 20;
/// Wait this long after closing stdin, and again after SIGTERM.
const STOP_WAIT: Duration = Duration::from_millis(700);
const POLL: Duration = Duration::from_millis(30);

const PRESET: &str = "computer-use-linux";
/// From the README of github.com/agent-sh/computer-use-linux; not tried here with the real program.
const PRESET_ARGS: [&str; 1] = ["mcp"];
const PRESET_READS: [&str; 3] = ["list_windows", "focused_window", "get_app_state"];
const PRESET_ACTS: [&str; 6] = ["activate_window", "click", "set_value", "perform_action", "type_text", "press_key"];
/// Screenshot options of get_app_state (same README): not offered to the model, and always off.
const SHOT_ON: &str = "include_screenshot";
const SHOT_FILE: &str = "screenshot_file_path";

/// May this tool change something? Only the preset's three reading tools may not; configured servers cannot take their
/// names (see `add_tools`).
pub fn is_mutating(tool_name: &str) -> bool {
    !PRESET_READS.contains(&tool_name)
}

/// How to start one server.
#[derive(Debug, Clone, Default, PartialEq)]
struct Spec {
    name: String,
    command: String,
    args: Vec<String>,
    env: Vec<(String, String)>,
    /// Only these tools, by the server's own names.
    tools: Option<Vec<String>>,
    /// The built-in one: tools keep their names.
    preset: bool,
}

#[derive(Clone, Copy)]
struct Limits {
    start: Duration,
    call: Duration,
}

const LIMITS: Limits = Limits { start: Duration::from_secs(10), call: Duration::from_secs(60) };

struct Tool {
    /// As offered to the model, and as the server calls it.
    name: String,
    remote: String,
    server: usize,
    def: Val,
}

pub struct Mcp {
    servers: Vec<Server>,
    tools: Vec<Tool>,
    limits: Limits,
}

impl Mcp {
    /// Start the servers of the config file and, with `computer_use`, the built-in one. Also returns what went wrong, for
    /// the user; the servers that work are kept.
    pub fn start(computer_use: bool, cancel: &AtomicBool) -> (Mcp, Vec<String>) {
        let mut problems = Vec::new();
        let mut specs = Vec::new();
        if computer_use {
            match on_path(PRESET) {
                Some(p) => specs.push(preset(p.display().to_string())),
                None => problems.push(format!("{} is not installed (not found on PATH): no tools for the desktop's windows", PRESET)),
            }
        }
        if let Some(p) = config_path() {
            match std::fs::read_to_string(&p) {
                Ok(text) => match parse_config(&text) {
                    Ok(v) => specs.extend(v),
                    Err(e) => problems.push(format!("{}: {}; none of its servers was started", p.display(), e)),
                },
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => problems.push(format!("{}: {}", p.display(), e)),
            }
        }
        let (mcp, more) = Mcp::with_specs(specs, LIMITS, cancel);
        problems.extend(more);
        (mcp, problems)
    }

    fn with_specs(specs: Vec<Spec>, limits: Limits, cancel: &AtomicBool) -> (Mcp, Vec<String>) {
        let mut mcp = Mcp { servers: Vec::new(), tools: Vec::new(), limits };
        let mut problems = Vec::new();
        // all at once: a slow server does not hold up the others
        let started: Vec<_> = std::thread::scope(|sc| {
            let jobs: Vec<_> = specs.iter().map(|s| sc.spawn(move || Server::start(s, limits.start, cancel))).collect();
            jobs.into_iter().map(|j| j.join().unwrap_or_else(|_| Err("internal error".into()))).collect()
        });
        let mut size = 0;
        for (spec, res) in specs.iter().zip(started) {
            let found = match res {
                Ok((server, list)) => {
                    mcp.servers.push(server);
                    mcp.add_tools(spec, &list, &mut size)
                }
                Err(e) => vec![e],
            };
            problems.extend(found.into_iter().map(|p| format!("MCP server {}: {}", spec.name, p)));
        }
        (mcp, problems)
    }

    /// Offer the tools of the newest server. Returns what was left out, except tools that are not on the allowlist.
    fn add_tools(&mut self, spec: &Spec, list: &[Val], size: &mut usize) -> Vec<String> {
        let mut problems = Vec::new();
        let own = own_tools();
        let mut full = 0;
        for t in list {
            let Some(remote) = t.get_str("name").filter(|n| !n.is_empty()) else { continue };
            if spec.tools.as_ref().is_some_and(|l| !l.iter().any(|n| n == remote)) {
                continue;
            }
            let name = if spec.preset { remote.to_string() } else { offered_name(&spec.name, remote) };
            let mut skip = |why: &str| problems.push(format!("tool {} left out: {}", clip(remote, 80), why));
            if name.len() > 64 {
                skip("its name is too long");
                continue;
            }
            let gui = PRESET_READS.contains(&name.as_str()) || PRESET_ACTS.contains(&name.as_str());
            if own.contains(&name) || (gui && !spec.preset) || self.is_tool(&name) {
                skip(&format!("the name {} is already used", name));
                continue;
            }
            let Some(params) = parameters(t.get("inputSchema"), spec.preset) else {
                skip("the description of its parameters is too large");
                continue;
            };
            let desc = clip(t.get_str("description").unwrap_or(""), DESC_CAP);
            let func = obj([("name", text(&name)), ("description", text(&desc)), ("parameters", params)]);
            let def = obj([("type", text("function")), ("function", func)]);
            let len = def.to_json().len();
            if self.tools.len() >= MAX_TOOLS || *size + len > DEFS_CAP {
                full += 1;
                continue;
            }
            *size += len;
            self.tools.push(Tool { name, remote: remote.to_string(), server: self.servers.len() - 1, def });
        }
        if full > 0 {
            problems.push(format!("{} tools left out: too many tools in total. Choose some with tools = [...]", full));
        }
        let has = |n: &&String| list.iter().any(|t| t.get_str("name") == Some(n.as_str()));
        let missing: Vec<&str> = spec.tools.iter().flatten().filter(|n| !has(n)).map(String::as_str).collect();
        if !missing.is_empty() {
            problems.push(format!("it has no tool {}", missing.join(", ")));
        }
        problems
    }

    pub fn tool_defs(&self) -> Vec<Val> {
        self.tools.iter().map(|t| t.def.clone()).collect()
    }

    pub fn is_tool(&self, name: &str) -> bool {
        self.tools.iter().any(|t| t.name == name)
    }

    /// Run one tool call: returns (activity line for the UI, result text for the model).
    pub fn run(&mut self, call: &ToolCall, cancel: &AtomicBool) -> (String, String) {
        let args = clip(&call.arguments, 80);
        let label = format!("⚙ {} {}", clip(&call.name, 64), if args == "{}" { "" } else { &args }).trim_end().to_string();
        match self.call(call, cancel) {
            Ok(out) => (label, out),
            Err(e) => (format!("{} ✗", label), format!("Error: {}", e)),
        }
    }

    fn call(&mut self, call: &ToolCall, cancel: &AtomicBool) -> Result<String, String> {
        let tool = self.tools.iter().find(|t| t.name == call.name).ok_or("unknown tool")?;
        let server = &mut self.servers[tool.server];
        let given = if call.arguments.trim().is_empty() { "{}" } else { &call.arguments };
        let Ok(Val::Obj(mut args)) = json::parse(given) else {
            return Err("the arguments must be one JSON object".into());
        };
        if server.preset && tool.remote == "get_app_state" {
            args.remove(SHOT_FILE);
            args.insert(SHOT_ON.into(), Val::Bool(false));
        }
        let params = obj([("name", text(&tool.remote)), ("arguments", Val::Obj(args))]);
        let res = server.request("tools/call", params, Instant::now() + self.limits.call, cancel).map_err(|e| match e {
            // the server may have done it all the same
            Fail::Stopped if is_mutating(&tool.name) => "stopped by user; the action may still have happened".to_string(),
            Fail::Timeout if is_mutating(&tool.name) => format!("no answer within {} s; the action may still have happened", self.limits.call.as_secs()),
            Fail::Stopped => "stopped by user".into(),
            Fail::Timeout => format!("no answer within {} s", self.limits.call.as_secs()),
            Fail::Other(e) => e,
        })?;
        let out = result_text(&res);
        if res.get("isError").and_then(Val::as_bool) == Some(true) { Err(out) } else { Ok(out) }
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        // all get the sign to end first, so that the waits overlap
        self.servers.iter_mut().for_each(|s| s.input = None);
    }
}

/// The text of a tools/call result.
fn result_text(res: &Val) -> String {
    let mut parts: Vec<String> = Vec::new();
    for c in res.get("content").and_then(Val::as_arr).unwrap_or(&[]) {
        parts.push(match (c.get_str("type"), c.get_str("text")) {
            (Some("text"), Some(t)) => sanitize::clean(t),
            (kind, _) => format!("[{} left out: only text is passed on]", clip(kind.unwrap_or("content"), 20)),
        });
    }
    if let (true, Some(v)) = (parts.is_empty(), res.get("structuredContent")) {
        parts.push(sanitize::clean(&v.to_json()));
    }
    let all = parts.join("\n");
    let total = all.chars().count();
    if all.trim().is_empty() {
        "(no output)".into()
    } else if total > RESULT_CAP {
        format!("{}\n[... cut: the first {} of {} characters ...]", all.chars().take(RESULT_CAP).collect::<String>(), RESULT_CAP, total)
    } else {
        all
    }
}

/// One line of at most `n` characters.
fn clip(s: &str, n: usize) -> String {
    let line = sanitize::clean(s).split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() > n { format!("{}…", line.chars().take(n.saturating_sub(1)).collect::<String>()) } else { line }
}

fn text(s: &str) -> Val {
    Val::Str(s.to_string())
}

fn obj<const N: usize>(fields: [(&str, Val); N]) -> Val {
    Val::Obj(fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

/// Names of kestrel's own tools.
fn own_tools() -> Vec<String> {
    let web = crate::web::tool_defs();
    let mut defs = crate::agent::tool_defs();
    defs.extend(crate::memory::tool_defs());
    defs.extend_from_slice(web.as_arr().unwrap_or(&[]));
    defs.iter().filter_map(|d| Some(d.get("function")?.get_str("name")?.to_string())).collect()
}

/// SERVER_TOOL, with only the characters the model's API allows.
fn offered_name(server: &str, tool: &str) -> String {
    let tool: String = tool.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
    format!("{}_{}", server, tool)
}

/// A tool's parameters for the model; None if they are too large even without descriptions.
fn parameters(schema: Option<&Val>, preset: bool) -> Option<Val> {
    let mut v = schema.map_or(Val::Null, |s| tidy(s, true));
    let Val::Obj(m) = &mut v else {
        return Some(obj([("type", text("object")), ("properties", Val::Obj(BTreeMap::new()))]));
    };
    m.remove("$schema");
    m.insert("type".into(), text("object"));
    if !matches!(m.get("properties"), Some(Val::Obj(_))) {
        m.insert("properties".into(), Val::Obj(BTreeMap::new()));
    }
    if preset {
        if let Some(Val::Obj(p)) = m.get_mut("properties") {
            p.retain(|k, _| k != SHOT_ON && k != SHOT_FILE);
        }
        if let Some(Val::Arr(r)) = m.get_mut("required") {
            r.retain(|k| !matches!(k.as_str(), Some(SHOT_ON | SHOT_FILE)));
        }
    }
    if v.to_json().len() > SCHEMA_CAP {
        v = tidy(&v, false);
    }
    (v.to_json().len() <= SCHEMA_CAP).then_some(v)
}

/// Clean all text in a schema; optionally without its descriptions.
fn tidy(v: &Val, describe: bool) -> Val {
    match v {
        Val::Str(s) => Val::Str(sanitize::clean(s)),
        Val::Arr(a) => Val::Arr(a.iter().map(|v| tidy(v, describe)).collect()),
        // a parameter may itself be named "description": then the value is an object
        Val::Obj(m) => Val::Obj(
            m.iter()
                .filter(|(k, v)| describe || *k != "description" || v.as_str().is_none())
                .map(|(k, v)| (sanitize::clean(k), if k == "description" && v.as_str().is_some() { text(&clip(v.as_str().unwrap_or(""), 400)) } else { tidy(v, describe) }))
                .collect(),
        ),
        v => v.clone(),
    }
}

enum Msg {
    Line(Vec<u8>),
    TooLong,
    End,
}

#[derive(Debug)]
enum Fail {
    Stopped,
    Timeout,
    Other(String),
}

/// One running server. Two threads do the reading and writing, so a server that hangs never blocks a call.
struct Server {
    child: Child,
    /// None: stdin is closed.
    input: Option<SyncSender<String>>,
    output: Receiver<Msg>,
    next_id: u64,
    /// Why it cannot be used any more.
    dead: Option<String>,
    /// A request was given up, so its answer may still come.
    late: bool,
    preset: bool,
}

impl Server {
    /// Start it, shake hands and get its tools.
    fn start(spec: &Spec, limit: Duration, cancel: &AtomicBool) -> Result<(Server, Vec<Val>), String> {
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
    fn request(&mut self, method: &str, params: Val, end: Instant, cancel: &AtomicBool) -> Result<Val, Fail> {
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

fn preset(command: String) -> Spec {
    let tools = PRESET_READS.iter().chain(&PRESET_ACTS).map(|t| t.to_string()).collect();
    Spec { name: PRESET.into(), command, args: PRESET_ARGS.map(String::from).to_vec(), env: Vec::new(), tools: Some(tools), preset: true }
}

/// Only absolute folders of PATH count: never a program from the working directory.
fn on_path(prog: &str) -> Option<PathBuf> {
    let runs = |p: &Path| p.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
    std::env::split_paths(&std::env::var_os("PATH")?).filter(|d| d.is_absolute()).map(|d| d.join(prog)).find(|p| runs(p))
}

fn config_path() -> Option<PathBuf> {
    let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).or(std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
    Some(data?.join("kestrel/mcp.toml"))
}

/// The small part of TOML that mcp.toml may use, each entry on one line:
///   [server.NAME]
///   command = "program"          # a name on PATH or an absolute path
///   args = ["a", "b"]
///   env = {KEY = "value"}        # or a table [server.NAME.env]
///   tools = ["only", "these"]
fn parse_config(src: &str) -> Result<Vec<Spec>, String> {
    let mut specs: Vec<(usize, Spec)> = Vec::new();
    let mut seen: Vec<String> = Vec::new(); // keys and tables of the current server
    let mut in_env = false;
    for (i, raw) in src.lines().enumerate() {
        let n = i + 1;
        let mut c = Cur(raw.trim_start_matches('\u{feff}').trim());
        let at = |e: String| format!("line {}: {}", n, e);
        if c.end() {
            continue;
        }
        if c.eat('[') {
            const HEAD: &str = "expected [server.NAME] or [server.NAME.env]";
            let head = c.0.split_once(']').filter(|(_, rest)| Cur(rest).end()).ok_or_else(|| at(HEAD.into()))?.0;
            let mut parts = head.trim().split('.');
            let (Some("server"), Some(name), sub, None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
                return Err(at(HEAD.into()));
            };
            if !is_key(name) || name.len() > 32 {
                return Err(at("a server's name has 1 to 32 letters, digits, _ or -".into()));
            }
            in_env = match sub {
                None => {
                    if specs.iter().any(|(_, s)| s.name == name) {
                        return Err(at(format!("server {} is there twice", name)));
                    }
                    specs.push((n, Spec { name: name.into(), ..Spec::default() }));
                    seen.clear();
                    false
                }
                Some("env") if specs.last().is_some_and(|(_, s)| s.name == name) => {
                    if seen.iter().any(|k| k == "env") {
                        return Err(at("env is there twice".into()));
                    }
                    seen.push("env".into());
                    true
                }
                Some("env") => return Err(at(format!("[server.{}.env] must follow [server.{}]", name, name))),
                Some(_) => return Err(at(HEAD.into())),
            };
            continue;
        }
        let key = c.key().map_err(at)?;
        let Some((_, spec)) = specs.last_mut() else {
            return Err(at("a [server.NAME] line must come first".into()));
        };
        if in_env {
            if spec.env.iter().any(|(k, _)| *k == key) {
                return Err(at(format!("{} is there twice", key)));
            }
            spec.env.push((key, c.string().map_err(at)?));
        } else {
            if seen.contains(&key) {
                return Err(at(format!("{} is there twice", key)));
            }
            match key.as_str() {
                "command" => {
                    spec.command = c.string().map_err(at)?;
                    // a relative path would run whatever the current project has there
                    if spec.command.is_empty() || (spec.command.contains('/') && !spec.command.starts_with('/')) {
                        return Err(at("command must be a program's name or an absolute path".into()));
                    }
                }
                "args" => spec.args = c.strings().map_err(at)?,
                "tools" => spec.tools = Some(c.strings().map_err(at)?),
                "env" => spec.env = c.table().map_err(at)?,
                "url" | "type" | "transport" | "headers" => return Err(at(format!("{}: only local servers with a command are supported", key))),
                _ => return Err(at(format!("unknown key {} (known: command, args, env, tools)", key))),
            }
            seen.push(key);
        }
        if !c.end() {
            return Err(at(format!("unexpected text after the value: {}", clip(c.0, 40))));
        }
    }
    if let Some((n, s)) = specs.iter().find(|(_, s)| s.command.is_empty()) {
        return Err(format!("line {}: server {} has no command", n, s.name));
    }
    Ok(specs.into_iter().map(|(_, s)| s).collect())
}

fn is_key(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// The rest of one line of the config file.
struct Cur<'a>(&'a str);

impl Cur<'_> {
    fn eat(&mut self, c: char) -> bool {
        self.0 = self.0.trim_start();
        let rest = self.0.strip_prefix(c);
        self.0 = rest.unwrap_or(self.0);
        rest.is_some()
    }

    /// Nothing more but a comment.
    fn end(&self) -> bool {
        let r = self.0.trim_start();
        r.is_empty() || r.starts_with('#')
    }

    /// `KEY =`
    fn key(&mut self) -> Result<String, String> {
        self.0 = self.0.trim_start();
        let len = self.0.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-')).unwrap_or(self.0.len());
        let key = self.0[..len].to_string();
        self.0 = &self.0[len..];
        if key.is_empty() || !self.eat('=') {
            return Err("expected key = value".into());
        }
        Ok(key)
    }

    fn string(&mut self) -> Result<String, String> {
        if self.eat('\'') {
            let (s, rest) = self.0.split_once('\'').ok_or("the text has no closing '")?;
            self.0 = rest;
            return Ok(s.into());
        }
        if !self.eat('"') {
            return Err("expected a text in \"quotes\"".into());
        }
        let mut out = String::new();
        let mut it = self.0.char_indices();
        while let Some((i, c)) = it.next() {
            match c {
                '"' => {
                    self.0 = &self.0[i + 1..];
                    return Ok(out);
                }
                '\\' => out.push(match it.next().map(|(_, e)| e) {
                    Some(e @ ('"' | '\\')) => e,
                    Some('n') => '\n',
                    Some('t') => '\t',
                    _ => return Err("only \\\" \\\\ \\n \\t are known after a backslash; or use 'single quotes'".into()),
                }),
                c => out.push(c),
            }
        }
        Err("the text has no closing \"".into())
    }

    /// Items up to `close`, with commas between them.
    fn items<T>(&mut self, close: char, mut item: impl FnMut(&mut Self) -> Result<T, String>) -> Result<Vec<T>, String> {
        let mut out = Vec::new();
        while !self.eat(close) {
            if self.end() {
                return Err(format!("no closing {} on this line", close));
            }
            out.push(item(self)?);
            if !self.eat(',') && !self.0.starts_with(close) {
                return Err(format!("expected , or {} on this line", close));
            }
        }
        Ok(out)
    }

    fn strings(&mut self) -> Result<Vec<String>, String> {
        if !self.eat('[') {
            return Err("expected a list: [\"a\", \"b\"]".into());
        }
        self.items(']', Self::string)
    }

    fn table(&mut self) -> Result<Vec<(String, String)>, String> {
        if !self.eat('{') {
            return Err("expected {KEY = \"value\"}".into());
        }
        let v = self.items('}', |c| Ok((c.key()?, c.string()?)))?;
        match v.iter().enumerate().find(|(i, (k, _))| v[..*i].iter().any(|(o, _)| o == k)) {
            Some((_, (k, _))) => Err(format!("{} is there twice", k)),
            None => Ok(v),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static NO: AtomicBool = AtomicBool::new(false);

    /// A small server. Its tools are named after what they do; `ids` returns what it was told about cancelled calls.
    const FAKE: &str = r#"
import sys, json, os, time, subprocess, signal
MODE = sys.argv[1]
if MODE == "die": sys.exit(3)
if MODE == "mute": time.sleep(60)
def out(o): sys.stdout.write(json.dumps(o) + "\n"); sys.stdout.flush()
def tool(n, **p): return {"name": n, "description": "does \x1b]0;x\x07" + n, "inputSchema": {"type": "object", "properties": p}}
S = {"type": "string"}
names = ["echo", "fail", "slow", "big", "long", "quit", "image", "log", "child", "bad.name", "refuse"]
if MODE == "preset": names = ["list_windows", "click", "screenshot", "run_shell", "bash"]
pages = [[tool(n, text=S) for n in names[:4]], [tool(n, text=S) for n in names[4:]]]
if MODE == "preset": pages[1].append(tool("get_app_state", include_screenshot={"type": "boolean"}, screenshot_file_path=S, title=S))
seen = []
sys.stderr.write("noise " * 50000)
print("this is not JSON", flush=True)
for line in sys.stdin:
    m = json.loads(line); k = m.get("method"); i = m.get("id"); p = m.get("params", {})
    def res(t, **more): out({"jsonrpc": "2.0", "id": i, "result": dict({"content": [{"type": "text", "text": t}]}, **more)})
    if i is None or k is None: seen.append(m); continue
    if k == "initialize":
        out({"jsonrpc": "2.0", "id": i, "result": {"protocolVersion": "1999" if MODE == "old" else p["protocolVersion"], "capabilities": {"tools": {}}}})
    elif k == "tools/list":
        if "cursor" in p: out({"jsonrpc": "2.0", "id": i, "result": {"tools": pages[1]}})
        else: out({"jsonrpc": "2.0", "id": i, "result": {"tools": pages[0], "nextCursor": "two"}})
    elif k == "tools/call":
        n = p["name"]; a = p["arguments"]
        if n == "echo":
            out({"jsonrpc": "2.0", "method": "notifications/message", "params": {}})
            out({"jsonrpc": "2.0", "id": i + 1000, "result": {"content": [{"type": "text", "text": "not yours"}]}})
            out({"jsonrpc": "2.0", "id": "s1", "method": "ping"})
            out({"jsonrpc": "2.0", "id": 7, "method": "sampling/createMessage", "params": {}})
            res("echo \x1b[2J" + a.get("text", ""))
        elif n == "fail": res("it broke", isError=True)
        elif n == "refuse": out({"jsonrpc": "2.0", "id": i, "error": {"code": -32602, "message": "bad\x1b[2J params"}})
        elif n == "slow": time.sleep(0.6); res("late answer")
        elif n == "big": sys.stdout.write("x" * (5 << 20) + "\n"); sys.stdout.flush()
        elif n == "long": res("é" * 40000)
        elif n == "quit": sys.exit(4)
        elif n == "image": out({"jsonrpc": "2.0", "id": i, "result": {"content": [{"type": "image", "data": "QUJD", "mimeType": "image/png"}, {"type": "text", "text": "caption"}]}})
        elif n == "log": res(json.dumps(seen))
        elif n == "child":
            signal.signal(signal.SIGTERM, signal.SIG_IGN)
            c = subprocess.Popen(["sleep", "300"], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL); res("%d %d" % (os.getpid(), c.pid))
        else: res(n + " " + json.dumps(a, sort_keys=True))
if MODE == "stubborn": time.sleep(300)
"#;

    fn spec(mode: &str) -> Spec {
        Spec { name: "fake".into(), command: "python3".into(), args: ["-c", FAKE, mode].map(String::from).to_vec(), ..Spec::default() }
    }
    /// Longer limits than the tests need: the CI may be slow. `call` is for the timeout test.
    fn start(specs: Vec<Spec>, call: Duration) -> (Mcp, Vec<String>) {
        Mcp::with_specs(specs, Limits { start: Duration::from_secs(20), call }, &NO)
    }
    fn fake(mode: &str) -> Mcp {
        let (m, p) = start(vec![spec(mode)], Duration::from_secs(20));
        assert!(p.is_empty(), "{:?}", p);
        m
    }
    fn call(m: &mut Mcp, name: &str, args: &str) -> (String, String) {
        m.run(&ToolCall { id: "c".into(), name: name.into(), arguments: args.into() }, &NO)
    }
    fn names(m: &Mcp) -> Vec<String> {
        m.tool_defs().iter().map(|d| d.get("function").unwrap().get_str("name").unwrap().to_string()).collect()
    }
    fn gone(pid: u32) -> bool {
        let t = Instant::now();
        while running(pid) && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(POLL);
        }
        !running(pid)
    }

    #[test]
    fn lists_all_pages_with_prefix() {
        let m = fake("ok");
        let want = ["echo", "fail", "slow", "big", "long", "quit", "image", "log", "child", "bad_name", "refuse"].map(|n| format!("fake_{}", n));
        assert_eq!(names(&m), want);
        assert!(m.is_tool("fake_echo") && !m.is_tool("echo"));
        let d = &m.tool_defs()[0];
        assert_eq!(d.get_str("type"), Some("function"));
        let f = d.get("function").unwrap();
        assert_eq!(f.get_str("description"), Some("does echo"));
        assert!(f.get("parameters").unwrap().get("properties").unwrap().get("text").is_some());
    }

    #[test]
    fn calls_and_errors() {
        let mut m = fake("ok");
        let (label, out) = call(&mut m, "fake_echo", r#"{"text":"hi"}"#);
        assert_eq!((label.as_str(), out.as_str()), (r#"⚙ fake_echo {"text":"hi"}"#, "echo hi"));
        assert_eq!(call(&mut m, "fake_bad_name", ""), ("⚙ fake_bad_name".into(), "bad.name {}".into()));
        let (label, out) = call(&mut m, "fake_fail", "{}");
        assert!(label.ends_with('✗') && out == "Error: it broke", "{} {}", label, out);
        assert_eq!(call(&mut m, "fake_refuse", "{}").1, "Error: the server refused: bad params (code -32602)");
        assert!(call(&mut m, "fake_echo", "[1]").1.contains("one JSON object"));
        assert!(call(&mut m, "echo", "{}").1.contains("unknown tool"));
        assert_eq!(call(&mut m, "fake_image", "{}").1, "[image left out: only text is passed on]\ncaption");
        let long = call(&mut m, "fake_long", "{}").1;
        assert!(long.contains("the first 30000 of 40000 characters") && long.chars().count() < 30_100);
        // the answers to the server's own requests
        let log = json::parse(&call(&mut m, "fake_log", "{}").1).unwrap();
        let by_id = |id: Val| log.as_arr().unwrap().iter().find(|r| r.get("id") == Some(&id)).unwrap().clone();
        assert_eq!(by_id(text("s1")).get("result"), Some(&obj([])));
        assert_eq!(by_id(Val::Num(7.0)).get("error").unwrap().get("code"), Some(&Val::Num(-32601.0)));
        assert_eq!(log.as_arr().unwrap()[0].get_str("method"), Some("notifications/initialized"));
    }

    #[test]
    fn preset_offers_only_its_tools() {
        let s = Spec { command: "python3".into(), args: spec("preset").args, ..preset(String::new()) };
        let (mut m, p) = start(vec![s], Duration::from_secs(20));
        assert_eq!(names(&m), ["list_windows", "click", "get_app_state"]);
        assert!(p.len() == 1 && p[0].contains("no tool focused_window"), "{:?}", p);
        assert!(!m.tool_defs()[2].to_json().contains("screenshot"));
        for t in ["screenshot", "run_shell", "bash"] {
            assert!(!m.is_tool(t) && call(&mut m, t, "{}").1.contains("unknown tool"));
        }
        let out = call(&mut m, "get_app_state", r#"{"include_screenshot":true,"screenshot_file_path":"/tmp/x","title":"a"}"#).1;
        assert_eq!(out, r#"get_app_state {"include_screenshot": false, "title": "a"}"#);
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
            (m.run(&slow, &stop).1, t.elapsed())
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
    fn broken_servers_do_not_stop_the_good_one() {
        let named = |n: &str, s: Spec| Spec { name: n.into(), ..s };
        let missing = Spec { command: "/nonexistent/server".into(), ..Spec::default() };
        let specs = vec![named("none", missing), named("dies", spec("die")), named("old", spec("old")), spec("ok")];
        let (mut m, p) = start(specs, Duration::from_secs(20));
        assert_eq!(p.len(), 3, "{:?}", p);
        assert!(p[0].starts_with("MCP server none: cannot start /nonexistent/server"));
        assert!(p[1].contains("exit status: 3") && p[2].contains("unknown MCP version: 1999"), "{:?}", p);
        assert_eq!(call(&mut m, "fake_echo", r#"{"text":"d"}"#).1, "echo d");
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

    #[test]
    fn only_three_tools_are_harmless() {
        assert!(PRESET_READS.iter().all(|t| !is_mutating(t)));
        assert!(PRESET_ACTS.iter().all(|t| is_mutating(t)));
        for t in ["", "x", "fake_list_windows", "List_windows", "get_app_state2"] {
            assert!(is_mutating(t), "{}", t);
        }
    }

    /// Offer tools without a running program behind them.
    fn add(name: &str, list: Vec<Val>) -> (Mcp, Vec<String>) {
        let mut m = Mcp { servers: Vec::new(), tools: Vec::new(), limits: LIMITS };
        let child = Command::new("true").process_group(0).spawn().unwrap();
        m.servers.push(Server { child, input: None, output: mpsc::sync_channel(1).1, next_id: 1, dead: None, late: false, preset: false });
        let p = m.add_tools(&Spec { name: name.into(), ..Spec::default() }, &list, &mut 0);
        (m, p)
    }
    fn tool(name: &str) -> Val {
        obj([("name", text(name))])
    }

    #[test]
    fn names_never_collide() {
        // a server named "list" must not get the harmless name list_windows
        let (m, p) = add("list", vec![tool("windows"), tool("a.b"), tool("a/b"), tool(&"n".repeat(80))]);
        assert_eq!(names(&m), ["list_a_b"]);
        assert_eq!(p.len(), 3, "{:?}", p);
        let (m, p) = add("open", vec![tool("result")]);
        assert!(names(&m).is_empty() && p[0].contains("open_result is already used"), "{:?}", p);
        assert!(["bash", "read", "search", "open", "find", "remember", "forget"].iter().all(|n| own_tools().iter().any(|o| o == n)));
    }

    #[test]
    fn many_or_huge_tools_are_capped() {
        let (m, p) = add("s", (0..100).map(|i| tool(&format!("t{}", i))).collect());
        assert!(m.tool_defs().len() == MAX_TOOLS && p[0].starts_with("36 tools left out"), "{:?}", p);
        let with = |n: usize, field: Val| {
            let props = Val::Obj((0..n).map(|i| (format!("parameter{}", i), field.clone())).collect());
            obj([("name", text("t")), ("description", text(&"d".repeat(5000))), ("inputSchema", obj([("properties", props)]))])
        };
        // too large only with its descriptions: they go
        let (m, p) = add("s", vec![with(50, obj([("type", text("string")), ("description", text(&"e".repeat(300)))]))]);
        let f = m.tool_defs()[0].get("function").unwrap().clone();
        assert!(p.is_empty() && f.get_str("description").unwrap().chars().count() == DESC_CAP);
        assert!(!f.get("parameters").unwrap().to_json().contains("eee"));
        let (m, p) = add("s", vec![with(2000, obj([("type", text("string"))]))]);
        assert!(m.tool_defs().is_empty() && p[0].contains("too large"), "{:?}", p);
    }

    #[test]
    fn config_good() {
        let src = "# servers\n[server.files]\ncommand = \"/usr/bin/files\" # here\nargs = [\"--dir\", 'C:\\x', \"a \\\"b\\\" # c\",]\nenv = { A = \"1\", B-2 = \"\" }\ntools = []\n\n[server.db_1]\n  command='db'\n[server.db_1.env]\nKEY = \"v=1\"\n";
        let v = parse_config(src).unwrap();
        let s = |x: &str| x.to_string();
        let files = Spec {
            name: s("files"),
            command: s("/usr/bin/files"),
            args: vec![s("--dir"), s("C:\\x"), s("a \"b\" # c")],
            env: vec![(s("A"), s("1")), (s("B-2"), s(""))],
            tools: Some(vec![]),
            preset: false,
        };
        let db = Spec { name: s("db_1"), command: s("db"), env: vec![(s("KEY"), s("v=1"))], ..Spec::default() };
        assert_eq!(v, [files, db]);
        assert_eq!(parse_config("\n# nothing\n"), Ok(vec![]));
    }

    #[test]
    fn config_bad() {
        for (src, line, why) in [
            ("command = \"x\"", 1, "must come first"),
            ("[other]", 1, "expected [server.NAME]"),
            ("[server.a b]\ncommand = \"x\"", 1, "name"),
            ("[server.a] x", 1, "expected [server.NAME]"),
            ("[server.a]\nurl = \"https://x\"", 2, "only local servers"),
            ("[server.a]\nfoo = \"x\"", 2, "unknown key foo"),
            ("[server.a]\ncommand = x", 2, "quotes"),
            ("[server.a]\ncommand = \"x", 2, "no closing \""),
            ("[server.a]\ncommand = \"./x\"", 2, "absolute path"),
            ("[server.a]\ncommand = \"x\" y", 2, "unexpected text"),
            ("[server.a]\ncommand = \"x\"\ncommand = \"y\"", 3, "twice"),
            ("[server.a]\ncommand = \"x\"\nargs = [\"a\"", 3, "expected , or ]"),
            ("[server.a]\ncommand = \"x\"\nargs = [", 3, "no closing ]"),
            ("[server.a]\ncommand = \"x\"\nargs = [1]", 3, "quotes"),
            ("[server.a]\ncommand = \"x\"\nenv = {A = \"1\", A = \"2\"}", 3, "twice"),
            ("[server.a]\ncommand = \"\\q\"", 2, "backslash"),
            ("\n[server.a]\nargs = []", 2, "has no command"),
            ("[server.a]\ncommand = \"x\"\n[server.a]", 3, "twice"),
            ("[server.a]\ncommand = \"x\"\n[server.b.env]", 3, "must follow"),
        ] {
            let e = parse_config(src).unwrap_err();
            assert!(e.starts_with(&format!("line {}: ", line)) && e.contains(why), "{:?} gave {}", src, e);
        }
    }

    #[test]
    fn finds_programs_on_path() {
        assert!(on_path("sh").is_some_and(|p| p.is_absolute()));
        assert_eq!(on_path("no-such-program-kestrel"), None);
    }
}
