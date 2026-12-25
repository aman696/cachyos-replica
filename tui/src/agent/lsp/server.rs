//! One running language server: its process with the memory limit, the messages, and how it is ended.

use super::diag::{errors, Diag};
use super::kind::{Files, Kind};
use super::wire::{framed, path_of, read_all, uri};
use super::Limits;
use crate::agent::memory_limit::{ask, fused_bash, new_unit};
use crate::json::Val;
use crate::web::Group;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(50);
/// Files that stay open in the server: the ones changed last.
const OPEN_MAX: usize = 8;
/// After its request to end, so long until it is killed.
const GOODBYE: Duration = Duration::from_millis(300);
/// A server that sends errors by itself: how long to wait for those of the other open files.
const OTHERS: Duration = Duration::from_millis(300);

/// $1: our process number, the rest: the server. Passes our messages on to it, and ends all that it started as soon as our end
/// of the pipe closes, when the server ends, or when kestrel is gone (a server that does not read would hold up `cat`).
/// `cgroup.kill` also reaches what has left the process group; only in a scope of its own.
pub(super) const TIED: &str = r#"end() { g=$(sed -n 's/^0:://p' /proc/self/cgroup); case $g in */kestrel-lsp-*) echo 1 > "/sys/fs/cgroup$g/cgroup.kill";; esac; kill -9 0; }
me=$1; shift; { tail -s 2 --pid="$me" -f /dev/null; end; } </dev/null >/dev/null 2>&1 &
{ cat; end; } 2>/dev/null | { "$@" 2>/dev/null; end; } 2>/dev/null"#;

fn obj<const N: usize>(fields: [(&str, Val); N]) -> Val {
    Val::Obj(fields.map(|(k, v)| (k.to_string(), v)).into())
}

fn text(s: &str) -> Val {
    Val::Str(s.into())
}

fn num(n: u64) -> Val {
    Val::Num(n as f64)
}

/// A file as the server knows it.
struct Doc {
    version: u64,
    text: String,
}

/// What came for one file by itself: the version it is about, if that was said, and the errors.
type Pushed = (Option<u64>, Vec<Val>);

pub(super) struct Server {
    kind: Kind,
    root: PathBuf,
    child: Group,
    unit: Option<String>,
    /// None: our end of the pipe is closed.
    input: Option<SyncSender<Vec<u8>>>,
    output: Receiver<Val>,
    next_id: u64,
    answers: BTreeMap<u64, Val>,
    pushed: BTreeMap<PathBuf, Pushed>,
    docs: BTreeMap<PathBuf, Doc>,
    /// The open files, the one changed last at the end.
    order: Vec<PathBuf>,
    version: u64,
    /// It answers when it is asked for errors; else it sends them by itself.
    pulls: bool,
    ready: bool,
    files: Files,
}

impl Server {
    /// Start it and wait until it has read the project. `stop`: must it end now?
    pub(super) fn start(kind: Kind, root: &Path, prog: &Path, path: &OsStr, files: Files, limits: &Limits, stop: &dyn Fn() -> Result<(), String>) -> Result<Server, String> {
        let unit = limits.fuse.then(|| new_unit().replace("kestrel-bash", "kestrel-lsp"));
        let mut cmd = match &unit {
            Some(u) => fused_bash(&kind.memory().to_string(), u, &["nice", "-n", "10"]),
            None => Command::new("env"),
        };
        cmd.args(["bash", "-c", TIED, "kestrel-lsp"]).arg(std::process::id().to_string()).arg(prog).args(kind.args());
        // not in the project: a program could take files of the folder it is started in for its own
        cmd.current_dir("/").env("PATH", path).env("CARGO_NET_OFFLINE", "true").env(crate::agent::inside::MARK, "1");
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).process_group(0).spawn().map_err(|e| format!("it cannot be started: {}", e))?;
        let (mut stdin, stdout) = (child.stdin.take().ok_or("no stdin")?, child.stdout.take().ok_or("no stdout")?);
        // short queues: a server that floods us, or does not read, waits instead of filling the memory
        let (input, queue) = mpsc::sync_channel::<Vec<u8>>(64);
        let (tx, output) = mpsc::sync_channel(16);
        std::thread::spawn(move || {
            for m in queue {
                if stdin.write_all(&m).and_then(|_| stdin.flush()).is_err() {
                    break;
                }
            }
        });
        std::thread::spawn(move || read_all(stdout, tx));
        let mut s = Server {
            kind,
            root: root.to_path_buf(),
            child: Group(child),
            unit,
            input: Some(input),
            output,
            next_id: 1,
            answers: BTreeMap::new(),
            pushed: BTreeMap::new(),
            docs: BTreeMap::new(),
            order: Vec::new(),
            version: 0,
            pulls: false,
            ready: !kind.tells_when_ready(),
            files,
        };
        let end = Instant::now() + limits.start;
        let hello = s.request("initialize", s.hello(), end, stop)?;
        s.pulls = hello.get("capabilities").and_then(|c| c.get("diagnosticProvider")).is_some_and(|p| !matches!(p, Val::Null | Val::Bool(false)));
        s.tell("initialized", obj([]))?;
        s.tell("workspace/didChangeConfiguration", obj([("settings", s.sections())]))?;
        s.until_ready(end, stop)?;
        Ok(s)
    }

    /// The settings with the name of their part in front.
    fn sections(&self) -> Val {
        let part = if self.kind == Kind::Rust { "rust-analyzer" } else { "python" };
        obj([(part, self.kind.settings(&self.root))])
    }

    fn hello(&self) -> Val {
        let on = || Val::Bool(true);
        let folder = obj([("uri", text(&uri(&self.root))), ("name", text("project"))]);
        let can = obj([
            ("textDocument", obj([("synchronization", obj([])), ("publishDiagnostics", obj([("versionSupport", on())])), ("diagnostic", obj([]))])),
            ("workspace", obj([("configuration", on()), ("workspaceFolders", on()), ("didChangeWatchedFiles", obj([("dynamicRegistration", on())]))])),
            ("experimental", obj([("serverStatusNotification", on())])),
        ]);
        obj([
            ("processId", num(std::process::id().into())),
            ("clientInfo", obj([("name", text("kestrel"))])),
            ("rootUri", text(&uri(&self.root))),
            ("workspaceFolders", Val::Arr(vec![folder])),
            ("capabilities", can),
            ("initializationOptions", if self.kind == Kind::Rust { self.kind.settings(&self.root) } else { obj([]) }),
        ])
    }

    /// Queue one message; never waits.
    fn send(&mut self, mut msg: Val) -> Result<(), String> {
        if let Val::Obj(m) = &mut msg {
            m.insert("jsonrpc".into(), text("2.0"));
        }
        match self.input.as_ref().map(|i| i.try_send(framed(&msg))) {
            Some(Err(TrySendError::Full(_))) => Err("it does not read what it is sent".into()),
            // if it has ended, the reader says so
            _ => Ok(()),
        }
    }

    fn tell(&mut self, method: &str, params: Val) -> Result<(), String> {
        self.send(obj([("method", text(method)), ("params", params)]))
    }

    /// Send a request and wait for its answer: the result, or the error as it came.
    fn request(&mut self, method: &str, params: Val, end: Instant, stop: &dyn Fn() -> Result<(), String>) -> Result<Val, String> {
        match self.try_request(method, params, end, stop)? {
            Ok(v) => Ok(v),
            Err(code) => Err(format!("it refused {} (code {})", method, code)),
        }
    }

    /// The same; the inner error is the number of a refusal.
    fn try_request(&mut self, method: &str, params: Val, end: Instant, stop: &dyn Fn() -> Result<(), String>) -> Result<Result<Val, i64>, String> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(obj([("id", num(id)), ("method", text(method)), ("params", params)]))?;
        loop {
            if let Some(m) = self.answers.remove(&id) {
                return Ok(match m.get("error").filter(|e| **e != Val::Null) {
                    Some(e) => Err(e.get("code").and_then(Val::as_f64).unwrap_or(0.0) as i64),
                    None => Ok(m.get("result").cloned().unwrap_or(Val::Null)),
                });
            }
            self.listen(end, stop)?;
        }
    }

    /// Wait a moment for a message and take it in. An error: the server is of no use any more.
    fn listen(&mut self, end: Instant, stop: &dyn Fn() -> Result<(), String>) -> Result<(), String> {
        stop()?;
        if Instant::now() >= end {
            return Err("it did not answer in time".into());
        }
        match self.output.recv_timeout(POLL) {
            Ok(m) => self.take(m),
            Err(RecvTimeoutError::Timeout) => Ok(()),
            Err(RecvTimeoutError::Disconnected) => Err("it has ended by itself".into()),
        }
    }

    fn take(&mut self, m: Val) -> Result<(), String> {
        let id = m.get("id").filter(|i| matches!(i, Val::Num(_) | Val::Str(_))).cloned();
        let params = m.get("params").cloned().unwrap_or(Val::Null);
        match (m.get_str("method"), id) {
            (Some(method), Some(id)) => {
                let reply = self.reply(method, &params).map_or_else(|| ("error", obj([("code", Val::Num(-32601.0)), ("message", text("method not found"))])), |r| ("result", r));
                self.send(obj([("id", id), reply]))
            }
            (Some("textDocument/publishDiagnostics"), None) => {
                if let Some(p) = params.get_str("uri").and_then(path_of).filter(|p| self.docs.contains_key(p)) {
                    self.pushed.insert(p, (params.get("version").and_then(Val::as_u64), params.get("diagnostics").and_then(Val::as_arr).unwrap_or(&[]).to_vec()));
                }
                Ok(())
            }
            (Some("experimental/serverStatus"), None) => {
                self.ready = params.get("quiescent").and_then(Val::as_bool) == Some(true);
                // without the packages of the project, every use of one would look like an error
                let unread = params.get_str("message").is_some_and(|m| m.contains("metadata"));
                if params.get_str("health") == Some("error") || params.get_str("health") == Some("warning") && unread {
                    return Err("it cannot read this project (does cargo check --offline work?)".into());
                }
                Ok(())
            }
            (None, Some(id)) => {
                // only what is still waited for: an answer that nobody takes would stay
                if let Some(id) = id.as_u64().filter(|i| *i + 1 == self.next_id) {
                    self.answers.insert(id, m);
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// The answer to a request of the server. None: kestrel does not know it.
    fn reply(&self, method: &str, params: &Val) -> Option<Val> {
        let all = self.sections();
        // "python.analysis" is the part analysis of the part python
        let part = |item: &Val| item.get_str("section").map_or(Some(&all), |s| s.split('.').try_fold(&all, |v, k| v.get(k))).cloned().unwrap_or(Val::Null);
        Some(match method {
            "workspace/configuration" => Val::Arr(params.get("items").and_then(Val::as_arr).unwrap_or(&[]).iter().map(part).collect()),
            "workspace/workspaceFolders" => self.hello().get("workspaceFolders").cloned()?,
            // a server changes no files here
            "workspace/applyEdit" => obj([("applied", Val::Bool(false))]),
            "client/registerCapability" | "client/unregisterCapability" | "window/workDoneProgress/create" | "window/showMessageRequest" | "workspace/diagnostic/refresh"
            | "workspace/semanticTokens/refresh" | "workspace/inlayHint/refresh" | "workspace/codeLens/refresh" => Val::Null,
            _ => return None,
        })
    }

    fn until_ready(&mut self, end: Instant, stop: &dyn Fn() -> Result<(), String>) -> Result<(), String> {
        while !self.ready {
            self.listen(end, stop)?;
        }
        Ok(())
    }

    /// Take in what has come meanwhile, so that a server that is not asked never waits for us.
    pub(super) fn idle(&mut self) -> Result<(), String> {
        loop {
            match self.output.try_recv() {
                Ok(m) => self.take(m)?,
                Err(mpsc::TryRecvError::Empty) => return Ok(()),
                Err(mpsc::TryRecvError::Disconnected) => return Err("it has ended by itself".into()),
            }
        }
    }

    /// Tell it which files of the project are new, changed or gone since the last time: commands change them, too.
    pub(super) fn files_are(&mut self, now: Files) -> Result<(), String> {
        let mut changes = Vec::new();
        let mut add = |p: &Path, how: u64| changes.push(obj([("uri", text(&uri(p))), ("type", num(how))]));
        for (p, m) in &now {
            match self.files.get(p) {
                None => add(p, 1),
                Some(old) if old != m => add(p, 2),
                _ => {}
            }
        }
        self.files.keys().filter(|p| !now.contains_key(*p)).for_each(|p| add(p, 3));
        self.files = now;
        if changes.is_empty() { Ok(()) } else { self.tell("workspace/didChangeWatchedFiles", obj([("changes", Val::Arr(changes))])) }
    }

    pub(super) fn text_of(&self, file: &Path) -> Option<&str> {
        self.docs.get(file).map(|d| d.text.as_str())
    }

    pub(super) fn open_files(&self) -> Vec<PathBuf> {
        self.order.clone()
    }

    /// This is the text of the file now, whatever the disk says.
    pub(super) fn set(&mut self, file: &Path, now: &str) -> Result<(), String> {
        self.order.retain(|p| p != file);
        self.order.push(file.to_path_buf());
        if self.docs.get(file).is_some_and(|d| d.text == now) {
            return Ok(());
        }
        self.version += 1;
        let (version, is_new) = (self.version, !self.docs.contains_key(file));
        self.docs.insert(file.to_path_buf(), Doc { version, text: now.into() });
        self.pushed.remove(file);
        let at = |more: Vec<(&str, Val)>| {
            let base = [("uri", text(&uri(file))), ("version", num(version))];
            Val::Obj(base.into_iter().chain(more).map(|(k, v)| (k.to_string(), v)).collect())
        };
        if is_new {
            self.tell("textDocument/didOpen", obj([("textDocument", at(vec![("languageId", text(self.kind.language())), ("text", text(now))]))]))?;
        } else {
            self.tell("textDocument/didChange", obj([("textDocument", at(vec![])), ("contentChanges", Val::Arr(vec![obj([("text", text(now))])]))]))?;
        }
        while self.order.len() > OPEN_MAX {
            let old = self.order.remove(0);
            self.close(&old)?;
        }
        Ok(())
    }

    pub(super) fn close(&mut self, file: &Path) -> Result<(), String> {
        self.order.retain(|p| p != file);
        self.pushed.remove(file);
        match self.docs.remove(file) {
            Some(_) => self.tell("textDocument/didClose", obj([("textDocument", obj([("uri", text(&uri(file)))]))])),
            None => Ok(()),
        }
    }

    /// The errors in all open files, first those of the file changed last.
    pub(super) fn errors(&mut self, end: Instant, stop: &dyn Fn() -> Result<(), String>) -> Result<Vec<(PathBuf, Vec<Diag>)>, String> {
        self.until_ready(end, stop)?;
        let files: Vec<PathBuf> = self.order.iter().rev().cloned().collect();
        let mut out = Vec::new();
        let mut others = None;
        for f in files {
            let list = if self.pulls { self.pull(&f, end, stop)? } else { self.pushed_for(&f, &mut others, end, stop)? };
            let Some(list) = list else { continue };
            let mut all = errors(&list, self.text_of(&f).unwrap_or_default());
            all.retain(|d| self.kind.trusts(&d.code, &self.root));
            out.push((f, all));
        }
        Ok(out)
    }

    fn pull(&mut self, file: &Path, end: Instant, stop: &dyn Fn() -> Result<(), String>) -> Result<Option<Vec<Val>>, String> {
        /// "ask again": the content changed, or the server gave it up
        const AGAIN: [i64; 2] = [-32801, -32802];
        loop {
            match self.try_request("textDocument/diagnostic", obj([("textDocument", obj([("uri", text(&uri(file)))]))]), end, stop)? {
                Ok(v) => return Ok(v.get("items").and_then(Val::as_arr).map(<[Val]>::to_vec)),
                Err(code) if AGAIN.contains(&code) => {
                    std::thread::sleep(POLL);
                    self.until_ready(end, stop)?;
                }
                Err(code) => return Err(format!("it refused to look for errors (code {})", code)),
            }
        }
    }

    /// Wait for the errors of the present text. `others`: the first file is there, and until when the rest may take.
    fn pushed_for(&mut self, file: &Path, others: &mut Option<Instant>, end: Instant, stop: &dyn Fn() -> Result<(), String>) -> Result<Option<Vec<Val>>, String> {
        let version = self.docs.get(file).map_or(0, |d| d.version);
        loop {
            if let Some((v, list)) = self.pushed.get(file) {
                if v.is_none_or(|v| v >= version) {
                    let list = list.clone();
                    others.get_or_insert(Instant::now() + OTHERS);
                    return Ok(Some(list));
                }
            }
            if others.is_some_and(|o| Instant::now() >= o) {
                return Ok(None);
            }
            self.listen(end, stop)?;
        }
    }

    /// The name of its scope.
    pub(super) fn unit(&self) -> Option<String> {
        self.unit.clone()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let end = Instant::now() + GOODBYE;
        if self.request("shutdown", Val::Null, end, &|| Ok(())).is_ok() {
            let _ = self.tell("exit", Val::Null);
        }
        self.input = None; // `cat` ends, and with it all that is left
        while crate::pdf::exited(&self.child).is_none() && Instant::now() < end + GOODBYE {
            std::thread::sleep(Duration::from_millis(5));
        }
        if let Some(u) = self.unit.as_ref().filter(|_| crate::pdf::exited(&self.child).is_none()) {
            let _ = ask(Command::new("systemctl").args(["--user", "kill", "--signal=KILL", u]));
        }
        // the group is killed when `child` is dropped
    }
}
