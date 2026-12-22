//! Native Rust `/proc` engine gate (mirrors `vm/relay/engine_gate.py`) + loopback HTTP/1.1 Qwen client.

use crate::json::{self, Val};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::env;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::os::fd::AsRawFd;
use std::os::unix::fs::FileExt;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::thread;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

pub const DEFAULT_PORT: u16 = 8095;
pub const DEFAULT_MODEL: &str = "qwen4-35b-a3b-ud-iq3_xxs";
/// Has run-qwen4.sh; another folder: KESTREL_QWEN_DIR.
const DEFAULT_QWEN_DIR: &str = "/mnt/shared/AI/qwen4";
pub const ABLITERATED_CFG: &str = "strata-linux/install/strata-qwen4-35b-a3b-abliterated-huihui.json";

/// GiB of memory for the experts in the launcher's low-RAM profile.
const LOW_RAM_GIB: &str = "6";
/// What the launcher makes of --lowram for the engine.
const LOW_RAM_FLAG: &str = "--resident-budget-gib";

pub fn qwen_dir() -> PathBuf {
    qwen_dir_from(env::var_os("KESTREL_QWEN_DIR"))
}

fn qwen_dir_from(set: Option<std::ffi::OsString>) -> PathBuf {
    set.filter(|s| !s.is_empty()).map_or_else(|| DEFAULT_QWEN_DIR.into(), PathBuf::from)
}

const FORBIDDEN_ARGS: &[&str] = &[
    "--mcp-config",
    "--mcp",
    "--web",
    "--tools-config",
    "--allow-remote",
];
const FORBIDDEN_LLAMA_ARGS: &[&str] = &[
    "--mcp",
    "--mcp-config",
    "--mcp-servers-config",
    "--mcp-servers-json",
    "--tools",
    "--tools-config",
    "--tools-runtime",
    "--allow-unauthenticated-tools",
    "-ag",
    "--agent",
    "--ui-agent",
    "--webui",
    "--ui",
    "--webui-mcp-proxy",
    "--ui-mcp-proxy",
    "--ui-mcp-proxy-allow-private-urls",
    "--media-path",
    "--path",
    "--api-key-file",
    "--allow-remote",
    "--web",
];
const LOOPBACK_HEX: &[&str] = &["0100007F", "00000000000000000000000001000000"];

fn find_listener_pid(port: u16) -> Option<u32> {
    let want_port = format!("{:04X}", port);
    let mut inodes = HashSet::new();
    for tab in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let Ok(txt) = fs::read_to_string(tab) else {
            continue;
        };
        for line in txt.lines().skip(1) {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() < 10 || cols[3] != "0A" {
                continue;
            }
            if let Some((_, phex)) = cols[1].split_once(':') {
                if phex.eq_ignore_ascii_case(&want_port) {
                    inodes.insert(cols[9].to_string());
                }
            }
        }
    }
    if inodes.is_empty() {
        return None;
    }
    let Ok(rd) = fs::read_dir("/proc") else {
        return None;
    };
    let mut owners = Vec::new();
    for ent in rd.flatten() {
        let name = ent.file_name();
        let Some(ns) = name.to_str() else { continue };
        let Ok(pid) = ns.parse::<u32>() else { continue };
        let Ok(fds) = fs::read_dir(ent.path().join("fd")) else {
            continue;
        };
        for fd in fds.flatten() {
            if let Ok(link) = fs::read_link(fd.path()) {
                if let Some(inner) = link
                    .to_str()
                    .and_then(|s| s.strip_prefix("socket:["))
                    .and_then(|s| s.strip_suffix(']'))
                {
                    if inodes.contains(inner) {
                        owners.push(pid);
                        break;
                    }
                }
            }
        }
    }
    owners.into_iter().min()
}

fn read_cmdline(pid: u32) -> Result<Vec<String>, ()> {
    let raw = fs::read(format!("/proc/{}/cmdline", pid)).map_err(|_| ())?;
    Ok(raw
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect())
}

fn process_tree(root: u32) -> Vec<u32> {
    let mut kids: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut ppid_map: HashMap<u32, u32> = HashMap::new();
    if let Ok(rd) = fs::read_dir("/proc") {
        for ent in rd.flatten() {
            let Some(ns) = ent.file_name().to_str().map(str::to_string) else {
                continue;
            };
            let Ok(pid) = ns.parse::<u32>() else { continue };
            let Ok(st) = fs::read_to_string(ent.path().join("stat")) else {
                continue;
            };
            if let Some((_, rest)) = st.rsplit_once(')') {
                let f: Vec<&str> = rest.split_whitespace().collect();
                if f.len() >= 2 {
                    if let Ok(ppid) = f[1].parse::<u32>() {
                        kids.entry(ppid).or_default().push(pid);
                        ppid_map.insert(pid, ppid);
                    }
                }
            }
        }
    }
    // Walk up to 4 levels looking for serve/server.py, then verify its parent's descendant tree (mirrors engine_gate.py).
    let mut top = root;
    let mut cur = root;
    for _ in 0..4 {
        if let Ok(c) = read_cmdline(cur) {
            if c.iter().any(|a| a.ends_with("serve/server.py")) {
                if let Some(&pp) = ppid_map.get(&cur) {
                    if pp > 1 {
                        top = pp;
                    }
                }
                break;
            }
        }
        let Some(&pp) = ppid_map.get(&cur) else { break };
        if pp <= 1 {
            break;
        }
        cur = pp;
    }
    let mut out = Vec::new();
    let mut todo = vec![top];
    let mut seen = HashSet::new();
    while let Some(p) = todo.pop() {
        if !seen.insert(p) {
            continue;
        }
        out.push(p);
        if let Some(cs) = kids.get(&p) {
            todo.extend(cs);
        }
    }
    out
}

fn check_listen_loopback(pids: &[u32], port: u16) -> (bool, Vec<String>) {
    let mut inodes = HashSet::new();
    for &pid in pids {
        if let Ok(fds) = fs::read_dir(format!("/proc/{}/fd", pid)) {
            for fd in fds.flatten() {
                if let Ok(link) = fs::read_link(fd.path()) {
                    if let Some(inner) = link
                        .to_str()
                        .and_then(|s| s.strip_prefix("socket:["))
                        .and_then(|s| s.strip_suffix(']'))
                    {
                        inodes.insert(inner.to_string());
                    }
                }
            }
        }
    }
    let mut found_port = false;
    let mut wide = Vec::new();
    for tab in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let Ok(txt) = fs::read_to_string(tab) else {
            continue;
        };
        for line in txt.lines().skip(1) {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() < 10 || cols[3] != "0A" || !inodes.contains(cols[9]) {
                continue;
            }
            if let Some((addr, phex)) = cols[1].split_once(':') {
                let pnum = u16::from_str_radix(phex, 16).unwrap_or(0);
                if pnum == port {
                    found_port = true;
                }
                if !LOOPBACK_HEX.iter().any(|h| h.eq_ignore_ascii_case(addr)) {
                    wide.push(format!("{}:{}", addr, pnum));
                }
            }
        }
    }
    (found_port, wide)
}

/// Fail-closed check matching `vm/relay/engine_gate.py`. Returns `Ok(())` or `Err(reason)`.
pub fn verify_port(port: u16) -> Result<(), String> {
    let Some(listener) = find_listener_pid(port) else {
        return Err(format!("nothing (owned by this user) listens on port {}", port));
    };
    let pids = process_tree(listener);
    let mut problems = Vec::new();
    let allow_llama = env::var("CACHY_ALLOW_LLAMA_SERVER").ok().as_deref() == Some("1");
    let mut servers = Vec::new();
    let mut llama_servers = Vec::new();
    let mut cmds: Vec<(u32, Vec<String>)> = Vec::new();
    for &pid in &pids {
        match read_cmdline(pid) {
            Ok(c) => {
                if c.iter().any(|a| a.ends_with("serve/server.py")) {
                    servers.push((pid, c.clone()));
                }
                if allow_llama
                    && c.first()
                        .map(|s| Path::new(s).file_name().and_then(|n| n.to_str()) == Some("llama-server"))
                        .unwrap_or(false)
                {
                    llama_servers.push((pid, c.clone()));
                }
                cmds.push((pid, c));
            }
            Err(_) => problems.push(format!("cannot read cmdline of {}", pid)),
        }
    }
    if servers.len() == 1 {
        let (pid, ref c) = servers[0];
        if !c.iter().any(|a| a == "--offline") {
            problems.push("server lacks --offline".to_string());
        }
        let bad: Vec<&str> = c
            .iter()
            .filter_map(|a| {
                let flag = a.split('=').next().unwrap_or(a);
                FORBIDDEN_ARGS.iter().copied().find(|&f| f == flag)
            })
            .collect();
        if !bad.is_empty() {
            problems.push(format!("server has forbidden args {:?}", bad));
        }
        let host_ok = c
            .iter()
            .position(|a| a == "--host")
            .and_then(|i| c.get(i + 1))
            .map(|h| h == "127.0.0.1")
            .unwrap_or(false);
        if !host_ok {
            problems.push("server not bound to --host 127.0.0.1".to_string());
        }
        if let Ok(raw_env) = fs::read(format!("/proc/{}/environ", pid)) {
            let mcp_env: Vec<String> = raw_env
                .split(|&b| b == 0)
                .filter_map(|entry| {
                    let key = entry.split(|&b| b == b'=').next()?;
                    let ks = String::from_utf8_lossy(key).into_owned();
                    if ks.to_ascii_uppercase().contains("MCP") {
                        Some(ks)
                    } else {
                        None
                    }
                })
                .collect();
            if !mcp_env.is_empty() {
                problems.push(format!("server environment has MCP variables {:?}", mcp_env));
            }
        } else {
            problems.push("cannot read server environment".to_string());
        }
    } else if allow_llama && llama_servers.len() == 1 {
        let (pid, ref c) = llama_servers[0];
        if !c.iter().any(|a| a == "--no-webui" || a == "--no-ui") {
            problems.push("llama-server lacks --no-webui".to_string());
        }
        if !c
            .iter()
            .any(|a| a == "--no-webui-mcp-proxy" || a == "--no-ui-mcp-proxy")
        {
            problems.push("llama-server lacks --no-webui-mcp-proxy".to_string());
        }
        let host_ok = c
            .iter()
            .enumerate()
            .filter(|(_, a)| *a == "--host")
            .all(|(i, _)| c.get(i + 1).map(|h| h == "127.0.0.1").unwrap_or(false))
            && c.iter().any(|a| a == "--host");
        if !host_ok {
            problems.push("llama-server not bound strictly to --host 127.0.0.1".to_string());
        }
        let bad: Vec<&str> = c
            .iter()
            .filter_map(|a| {
                let flag = a.split('=').next().unwrap_or(a);
                if flag.starts_with("--mcp") {
                    Some(flag)
                } else {
                    FORBIDDEN_LLAMA_ARGS.iter().copied().find(|&f| f == flag)
                }
            })
            .collect();
        if !bad.is_empty() {
            problems.push(format!("llama-server has forbidden args {:?}", bad));
        }
        if let Ok(raw_env) = fs::read(format!("/proc/{}/environ", pid)) {
            let bad_env: Vec<String> = raw_env
                .split(|&b| b == 0)
                .filter_map(|entry| {
                    let key = entry.split(|&b| b == b'=').next()?;
                    let ks = String::from_utf8_lossy(key).into_owned();
                    let up = ks.to_ascii_uppercase();
                    if up.contains("MCP")
                        || matches!(
                            up.as_str(),
                            s if s.starts_with("LLAMA_ARG_TOOLS")
                                || s.starts_with("LLAMA_ARG_AGENT")
                                || s.starts_with("LLAMA_ARG_UI_MCP_PROXY")
                                || s.starts_with("LLAMA_ARG_UI_AGENT")
                                || s.starts_with("LLAMA_ARG_ALLOW_UNAUTHENTICATED_TOOLS")
                                || s.starts_with("LLAMA_ARG_MEDIA_PATH")
                                || s.starts_with("LLAMA_ARG_STATIC_PATH")
                        )
                    {
                        Some(ks)
                    } else {
                        None
                    }
                })
                .collect();
            if !bad_env.is_empty() {
                problems.push(format!("llama-server environment has forbidden vars {:?}", bad_env));
            }
        } else {
            problems.push("cannot read llama-server environment".to_string());
        }
    } else if allow_llama {
        problems.push(format!(
            "expected exactly 1 Strata or llama-server process, found Strata={} llama={}",
            servers.len(),
            llama_servers.len()
        ));
    } else {
        problems.push(format!(
            "expected exactly 1 Strata server process, found {}",
            servers.len()
        ));
    }
    let mcp_pids: Vec<u32> = cmds
        .iter()
        .filter(|(_, c)| c.iter().any(|a| a.to_ascii_lowercase().contains("mcp")))
        .map(|(p, _)| *p)
        .collect();
    if !mcp_pids.is_empty() {
        problems.push(format!("MCP-like processes in the engine tree: {:?}", mcp_pids));
    }
    let (found_port, wide) = check_listen_loopback(&pids, port);
    if !found_port {
        problems.push(format!("no engine socket listening on port {}", port));
    }
    if !wide.is_empty() {
        problems.push(format!("engine listens beyond loopback: {:?}", wide));
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("; "))
    }
}

fn mentions_abliterated(cmds: &[Vec<String>]) -> bool {
    cmds.iter().flatten().any(|a| a.to_ascii_lowercase().contains("abliterated"))
}

/// The model on `port` must be the kind that was asked for: normal Qwen gets full laptop access in chat mode, so an
/// abliterated model that happens to be running must not take its place (and the reverse). Strata's command lines
/// name the model files.
pub fn check_model(port: u16, want_abliterated: bool) -> Result<(), String> {
    model_matches(mentions_abliterated(&server_cmds(port)?), want_abliterated)
}

fn server_cmds(port: u16) -> Result<Vec<Vec<String>>, String> {
    let pid = find_listener_pid(port).ok_or("the model server is gone")?;
    Ok(process_tree(pid).into_iter().filter_map(|p| read_cmdline(p).ok()).collect())
}

/// With low RAM asked for, a server that runs without it must not be used. The reverse is fine: it only is slower.
fn check_low_ram(port: u16, want: bool) -> Result<(), String> {
    if want { low_ram_matches(&server_cmds(port)?) } else { Ok(()) }
}

fn low_ram_matches(cmds: &[Vec<String>]) -> Result<(), String> {
    match cmds.iter().flatten().any(|a| a.split('=').next() == Some(LOW_RAM_FLAG)) {
        true => Ok(()),
        false => Err("Qwen is running without the low-RAM profile, but it was asked for".into()),
    }
}

fn model_matches(running_abliterated: bool, want_abliterated: bool) -> Result<(), String> {
    match (running_abliterated, want_abliterated) {
        (true, false) => Err("the abliterated model is running, but normal Qwen was asked for; use --abliterated to work with it".into()),
        (false, true) => Err("normal Qwen is running, but the abliterated model was asked for".into()),
        _ => Ok(()),
    }
}

/// SIGTERM the launcher we started and wait: it stops the server and engine itself (up to ~15 s).
fn stop_child(child: &mut std::process::Child) {
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    unsafe { kill(child.id() as i32, 15) };
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end {
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
}

/// Wait until `ready`. On failure (time out, stop request, launcher exit) the launcher is stopped, never left behind.
fn wait_started(mut child: std::process::Child, wait_s: u64, stop: &AtomicBool, ready: &mut dyn FnMut() -> bool) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(wait_s);
    let mut next_check = Instant::now();
    loop {
        if Instant::now() >= next_check {
            if ready() {
                // Reap the launcher in the background when it ends; it keeps running for now.
                thread::spawn(move || {
                    let _ = child.wait();
                });
                return Ok(());
            }
            next_check = Instant::now() + Duration::from_millis(1500);
        }
        if let Ok(Some(st)) = child.try_wait() {
            return Err(format!("run-qwen4.sh ended early ({}); is another Strata run active?", st));
        }
        let why = if stop.load(std::sync::atomic::Ordering::SeqCst) {
            "stopped while Qwen was starting".to_string()
        } else if Instant::now() >= deadline {
            format!("timed out waiting {}s for offline Qwen; stopped it again", wait_s)
        } else {
            thread::sleep(Duration::from_millis(100));
            continue;
        };
        stop_child(&mut child);
        return Err(why);
    }
}

fn launch_args(abliterated: bool, low_ram: bool) -> Vec<&'static str> {
    let mut args = vec!["run-qwen4.sh", "--ctx", "131072"];
    if abliterated {
        args.extend(["--runcfg", ABLITERATED_CFG]);
    }
    if low_ram {
        args.extend(["--lowram", LOW_RAM_GIB]);
    }
    args
}

fn stop_qwen(dir: &Path) {
    let _ = Command::new("bash")
        .args(["run-qwen4.sh", "--stop"])
        .current_dir(dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

const LOCK_SH: i32 = 1;
const LOCK_EX: i32 = 2;

/// Never waits. When a held lock cannot be changed to `kind`, it is lost.
fn try_lock(f: &fs::File, kind: i32) -> bool {
    extern "C" {
        fn flock(fd: i32, op: i32) -> i32;
    }
    const LOCK_NB: i32 = 4;
    unsafe { flock(f.as_raw_fd(), kind | LOCK_NB) == 0 }
}

/// Start time of a process in clock ticks since boot: with the PID it names one process, also after the PID is reused.
fn start_time(pid: u32) -> Option<u64> {
    let stat = fs::read_to_string(format!("/proc/{}/stat", pid)).ok()?;
    stat.rsplit_once(')')?.1.split_whitespace().nth(19)?.parse().ok()
}

/// This kestrel's share in the Qwen on `port`. The last kestrel to leave stops Qwen, if a kestrel started it.
/// Two files in $XDG_RUNTIME_DIR, never deleted (the locks go with the process, also when it is killed):
/// - `.users`: locked shared by every kestrel that uses Qwen, exclusive by the one that stops it. Its text is
///   "PID START" of the launcher that a kestrel started, the process `run-qwen4.sh --stop` ends.
/// - `.start`: locked while a kestrel looks for Qwen and starts it, so that only one does.
///
/// Without that folder each kestrel only stops what it started itself.
pub struct EngineUse {
    port: u16,
    dir: PathBuf,
    /// (.start, .users)
    files: Option<(fs::File, fs::File)>,
    started: Option<(u32, u64)>,
}

impl EngineUse {
    pub fn new(port: u16, dir: PathBuf, runtime: Option<PathBuf>) -> Self {
        let open = |kind: &str| {
            let path = runtime.as_ref().filter(|d| d.is_absolute())?.join(format!("kestrel-engine-{}.{}", port, kind));
            fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path).ok()
        };
        let files = open("start").zip(open("users"));
        EngineUse { port, dir, files, started: None }
    }

    /// Use the running Qwen or start it. Call `finish` at the end, also after an error.
    pub fn attach(
        &mut self,
        abliterated: bool,
        low_ram: bool,
        restart: bool,
        wait_s: u64,
        stop: &AtomicBool,
        status: &mut dyn FnMut(&str),
    ) -> Result<bool, String> {
        if let Some((start, users)) = &self.files {
            // Another one may be starting Qwen (wait_s) or stopping it (15 s).
            let end = Instant::now() + Duration::from_secs(wait_s + 30);
            wait_lock(start, LOCK_EX, end, stop, status)?;
            wait_lock(users, LOCK_SH, end, stop, status)?;
        }
        let res = self.ensure(abliterated, low_ram, restart, wait_s, stop, status);
        if let Some((start, users)) = &self.files {
            if res.is_ok() {
                try_lock(users, LOCK_SH); // --restart made it exclusive; nobody can come between while we hold .start
            }
            const LOCK_UN: i32 = 8;
            try_lock(start, LOCK_UN);
        }
        res
    }

    /// Stop Qwen if this is the last kestrel that uses it and a kestrel started it.
    pub fn finish(self, status: &mut dyn FnMut(&str)) {
        if self.must_stop() {
            status("stopping Qwen server that kestrel started...");
            stop_qwen(&self.dir);
        }
        // Only now the lock goes: a kestrel that starts meanwhile waits until Qwen is gone.
    }

    fn only_user(&self) -> bool {
        self.files.as_ref().is_none_or(|(_, users)| try_lock(users, LOCK_EX))
    }

    fn must_stop(&self) -> bool {
        // When two leave at once, each gives up its shared lock before it asks, so the later one gets the lock.
        self.only_user() && self.started.into_iter().chain(self.marker()).any(|(pid, t)| start_time(pid) == Some(t))
    }

    fn marker(&self) -> Option<(u32, u64)> {
        let mut buf = [0u8; 64];
        let n = self.files.as_ref()?.1.read_at(&mut buf, 0).ok()?;
        let (pid, t) = std::str::from_utf8(&buf[..n]).ok()?.trim_end().split_once(' ')?;
        Some((pid.parse().ok()?, t.parse().ok()?))
    }

    fn mark_started(&mut self, pid: u32) {
        self.started = start_time(pid).map(|t| (pid, t));
        if let (Some((_, users)), Some((pid, t))) = (&self.files, self.started) {
            let _ = users.set_len(0).and_then(|()| users.write_all_at(format!("{} {}\n", pid, t).as_bytes(), 0));
        }
    }

    fn ensure(
        &mut self,
        abliterated: bool,
        low_ram: bool,
        restart: bool,
        wait_s: u64,
        stop: &AtomicBool,
        status: &mut dyn FnMut(&str),
    ) -> Result<bool, String> {
        let port = self.port;
        match verify_port(port).and_then(|()| check_model(port, abliterated)).and_then(|()| check_low_ram(port, low_ram)) {
            Ok(()) => return Ok(false),
            Err(why) => {
                if !why.contains("nothing (owned by this user) listens") {
                    if !restart {
                        return Err(format!(
                            "running server refused ({}); add --restart to switch",
                            why
                        ));
                    }
                    if !self.only_user() {
                        return Err(format!(
                            "running server refused ({}), and --restart is not possible: another kestrel is using it (a window or a watch run); close that one first",
                            why
                        ));
                    }
                    status("Stopping the running Qwen server...");
                    stop_qwen(&self.dir);
                    let mut stopped = false;
                    for _ in 0..20 {
                        if let Err(e) = verify_port(port) {
                            if e.contains("nothing (owned by this user) listens") {
                                stopped = true;
                                break;
                            }
                        }
                        thread::sleep(Duration::from_millis(500));
                    }
                    if !stopped {
                        return Err(format!("existing server on port {} did not stop cleanly", port));
                    }
                }
            }
        }
        let mut cmd = Command::new("bash");
        cmd.args(launch_args(abliterated, low_ram))
            .current_dir(&self.dir)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            // Own group: Ctrl-C must not reach the launcher as well, a second signal would interrupt its cleanup.
            .process_group(0);
        status(if abliterated {
            "Starting abliterated Qwen offline..."
        } else {
            "Starting Qwen offline..."
        });
        let child = cmd
            .spawn()
            .map_err(|e| format!("failed to launch run-qwen4.sh: {}", e))?;
        self.mark_started(child.id());
        wait_started(child, wait_s, stop, &mut || verify_port(port).is_ok())?;
        status("Qwen ready (offline, verified by engine gate).");
        Ok(true)
    }
}

fn wait_lock(f: &fs::File, kind: i32, end: Instant, stop: &AtomicBool, status: &mut dyn FnMut(&str)) -> Result<(), String> {
    let mut told = false;
    while !try_lock(f, kind) {
        if stop.load(std::sync::atomic::Ordering::SeqCst) {
            return Err("stopped while waiting for another kestrel".into());
        }
        if Instant::now() >= end {
            return Err("another kestrel is still starting or stopping Qwen; try again later".into());
        }
        if !told {
            status("Waiting: another kestrel is starting or stopping Qwen...");
            told = true;
        }
        thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// Non-streamed convenience wrapper (router and other non-UI callers): collects the streamed answer.
pub fn chat_completions(
    port: u16,
    model: &str,
    messages: &[(String, String)],
    max_tokens: u64,
    temperature: f64,
    reasoning_effort: &str,
) -> Result<String, String> {
    let never = AtomicBool::new(false);
    chat_stream(port, model, messages, max_tokens, temperature, reasoning_effort, &never, &mut |_| {}).map(|s| s.trim().to_string())
}

#[cfg(test)]
pub fn decode_chunked_bytes(input: &[u8]) -> Result<Vec<u8>, String> {
    ChunkDec::default().feed(input)
}

#[cfg(test)]
pub fn decode_chunked(input: &str) -> String {
    let mut d = ChunkDec::default();
    let b = d.feed(input.as_bytes()).unwrap_or_default();
    String::from_utf8_lossy(&b).into_owned()
}

// ---------------------------------------------------------------- streaming (SSE)

#[derive(Clone, Debug, PartialEq)]
pub enum StreamEvent {
    Thinking(String),
    Token(String),
    Done {
        prompt_tokens: u64,
        completion_tokens: u64,
        /// Time spent writing the reply (the engine's own clock), not reading the prompt.
        secs: f64,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum SseItem {
    Delta {
        reasoning: Option<String>,
        content: Option<String>,
    },
    Usage {
        prompt: u64,
        completion: u64,
    },
    /// Writing time in ms; Strata sends it in a chunk of its own, before the usage chunk.
    WriteMs(f64),
    ToolCall {
        index: u64,
        id: Option<String>,
        name: Option<String>,
        args: String,
    },
    End,
}

/// Writing time in ms from the engine's `timings`.
fn decode_ms(v: &Val) -> Option<f64> {
    v.get("timings").and_then(|t| t.get("predicted_ms")).and_then(|x| x.as_f64()).filter(|ms| *ms > 0.0)
}

/// Incremental parser for `text/event-stream` bodies (already de-chunked).
#[derive(Default)]
pub struct SseParser {
    buf: Vec<u8>,
}

impl SseParser {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<SseItem> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        while let Some(nl) = self.buf.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=nl).collect();
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end_matches(['\r', '\n']);
            let Some(payload) = line.strip_prefix("data:") else { continue };
            let payload = payload.trim();
            if payload == "[DONE]" {
                out.push(SseItem::End);
                continue;
            }
            let Ok(v) = json::parse(payload) else { continue };
            if let Some(d) = v
                .get("choices")
                .and_then(|c| c.as_arr())
                .and_then(|a| a.first())
                .and_then(|c| c.get("delta"))
            {
                let pick = |k: &str| d.get_str(k).filter(|s| !s.is_empty()).map(str::to_string);
                let reasoning = pick("reasoning_content").or_else(|| pick("reasoning"));
                let content = pick("content");
                if reasoning.is_some() || content.is_some() {
                    out.push(SseItem::Delta { reasoning, content });
                }
            }
            if let Some(tcs) = v
                .get("choices")
                .and_then(|c| c.as_arr())
                .and_then(|a| a.first())
                .and_then(|c| c.get("delta"))
                .and_then(|d| d.get("tool_calls"))
                .and_then(|t| t.as_arr())
            {
                for (i, tc) in tcs.iter().enumerate() {
                    let f = tc.get("function");
                    out.push(SseItem::ToolCall {
                        index: tc.get("index").and_then(|x| x.as_u64()).unwrap_or(i as u64),
                        id: tc.get_str("id").map(str::to_string),
                        name: f.and_then(|f| f.get_str("name")).map(str::to_string),
                        args: f.and_then(|f| f.get_str("arguments")).unwrap_or("").to_string(),
                    });
                }
            }
            if let Some(u) = v.get("usage").filter(|u| u.as_obj().is_some()) {
                out.push(SseItem::Usage {
                    prompt: u.get("prompt_tokens").and_then(|x| x.as_u64()).unwrap_or(0),
                    completion: u.get("completion_tokens").and_then(|x| x.as_u64()).unwrap_or(0),
                });
            }
            out.extend(decode_ms(&v).map(SseItem::WriteMs));
        }
        out
    }
}

/// One tool call requested by the model.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

/// Joins streamed tool-call fragments by index.
#[derive(Default)]
pub struct ToolAcc {
    calls: Vec<(u64, ToolCall)>,
}

impl ToolAcc {
    pub fn push(&mut self, index: u64, id: Option<String>, name: Option<String>, args: String) {
        let pos = match self.calls.iter().position(|(i, _)| *i == index) {
            Some(p) => p,
            None => {
                self.calls.push((index, ToolCall { id: String::new(), name: String::new(), arguments: String::new() }));
                self.calls.len() - 1
            }
        };
        let c = &mut self.calls[pos].1;
        if let Some(i) = id {
            c.id = i;
        }
        if let Some(n) = name {
            c.name.push_str(&n);
        }
        if c.arguments.len() < 1024 * 1024 {
            c.arguments.push_str(&args);
        }
    }
    pub fn finish(self) -> Vec<ToolCall> {
        self.calls
            .into_iter()
            .enumerate()
            .map(|(k, (_, mut c))| {
                if c.id.is_empty() {
                    c.id = format!("call_{}", k);
                }
                c
            })
            .filter(|c| !c.name.is_empty())
            .collect()
    }
}

/// A chat message as JSON (role + content).
pub fn msg(role: &str, content: &str) -> Val {
    let mut m = BTreeMap::new();
    m.insert("role".to_string(), Val::Str(role.to_string()));
    m.insert("content".to_string(), Val::Str(content.to_string()));
    Val::Obj(m)
}

/// Streaming request body with full JSON messages and optional tools. `thinking`: most tokens for thinking (None: the
/// engine decides).
pub fn chat_body_msgs(model: &str, messages: &[Val], tools: Option<&Val>, max_tokens: u64, temperature: f64, reasoning_effort: &str, thinking: Option<u64>) -> String {
    let mut ctk = BTreeMap::new();
    ctk.insert("enable_thinking".to_string(), Val::Bool(reasoning_effort != "off"));
    let mut b = BTreeMap::new();
    b.insert("model".to_string(), Val::Str(model.to_string()));
    b.insert("messages".to_string(), Val::Arr(messages.to_vec()));
    b.insert("max_tokens".to_string(), Val::Num(max_tokens as f64));
    b.insert("temperature".to_string(), Val::Num(temperature));
    if let Some(n) = thinking {
        b.insert("thinking_budget".to_string(), Val::Num(n as f64));
    }
    if !reasoning_effort.is_empty() {
        b.insert("reasoning_effort".to_string(), Val::Str(reasoning_effort.to_string()));
    }
    b.insert("chat_template_kwargs".to_string(), Val::Obj(ctk));
    if let Some(t) = tools {
        b.insert("tools".to_string(), t.clone());
        b.insert("tool_choice".to_string(), Val::Str("auto".into()));
        b.insert("parallel_tool_calls".to_string(), Val::Bool(false));
    }
    b.insert("stream".to_string(), Val::Bool(true));
    let mut so = BTreeMap::new();
    so.insert("include_usage".to_string(), Val::Bool(true));
    b.insert("stream_options".to_string(), Val::Obj(so));
    Val::Obj(b).to_json()
}

/// Splits inline `<think>...</think>` text into Thinking/Token events, buffering partial tags.
#[derive(Default)]
pub struct ThinkSplitter {
    pending: String,
    in_think: bool,
}

impl ThinkSplitter {
    pub fn push(&mut self, content: &str) -> Vec<StreamEvent> {
        self.pending.push_str(content);
        let mut out = Vec::new();
        loop {
            let tag = if self.in_think { "</think>" } else { "<think>" };
            let emit = |t: String, think: bool| if think { StreamEvent::Thinking(t) } else { StreamEvent::Token(t) };
            // Some templates put <think> in the prompt, so only "</think>" arrives: never show that tag.
            if !self.in_think {
                if let Some(j) = self.pending.find("</think>") {
                    if self.pending.find("<think>").map(|i| j < i).unwrap_or(true) {
                        let before: String = self.pending[..j].to_string();
                        if !before.is_empty() {
                            out.push(emit(before, false));
                        }
                        self.pending.drain(..j + "</think>".len());
                        continue;
                    }
                }
            }
            if let Some(i) = self.pending.find(tag) {
                let before: String = self.pending[..i].to_string();
                if !before.is_empty() {
                    out.push(emit(before, self.in_think));
                }
                self.pending.drain(..i + tag.len());
                self.in_think = !self.in_think;
                continue;
            }
            // keep the longest suffix that could start the tag
            let keep = (1..8)
                .rev()
                .find(|&n| {
                    self.pending.len() >= n
                        && self.pending.is_char_boundary(self.pending.len() - n)
                        && (tag.starts_with(&self.pending[self.pending.len() - n..])
                            || (!self.in_think && "</think>".starts_with(&self.pending[self.pending.len() - n..])))
                })
                .unwrap_or(0);
            let cut = self.pending.len() - keep;
            if cut > 0 {
                let t: String = self.pending.drain(..cut).collect();
                out.push(emit(t, self.in_think));
            }
            return out;
        }
    }
}

/// Incremental HTTP chunked-transfer decoder.
#[derive(Default)]
struct ChunkDec {
    buf: Vec<u8>,
    need: Option<usize>,
    done: bool,
}

impl ChunkDec {
    fn feed(&mut self, bytes: &[u8]) -> Result<Vec<u8>, String> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        loop {
            if self.done {
                return Ok(out);
            }
            match self.need {
                None => {
                    let Some(p) = self.buf.windows(2).position(|w| w == b"\r\n") else { return Ok(out) };
                    let line = String::from_utf8_lossy(&self.buf[..p]).to_string();
                    let hex = line.split(';').next().unwrap_or("").trim();
                    let n = usize::from_str_radix(hex, 16).map_err(|_| format!("bad chunk size '{}'", hex))?;
                    self.buf.drain(..p + 2);
                    if n == 0 {
                        self.done = true;
                    } else {
                        self.need = Some(n);
                    }
                }
                Some(n) => {
                    if self.buf.len() < n + 2 {
                        return Ok(out);
                    }
                    out.extend_from_slice(&self.buf[..n]);
                    self.buf.drain(..n + 2);
                    self.need = None;
                }
            }
        }
    }
}

fn chat_body(model: &str, messages: &[(String, String)], max_tokens: u64, temperature: f64, reasoning_effort: &str, stream: bool) -> String {
    let mut msg_vals = Vec::with_capacity(messages.len());
    for (role, content) in messages {
        let mut m = BTreeMap::new();
        m.insert("role".to_string(), Val::Str(role.clone()));
        m.insert("content".to_string(), Val::Str(content.clone()));
        msg_vals.push(Val::Obj(m));
    }
    let mut ctk = BTreeMap::new();
    ctk.insert("enable_thinking".to_string(), Val::Bool(reasoning_effort != "off"));
    let mut b = BTreeMap::new();
    b.insert("model".to_string(), Val::Str(model.to_string()));
    b.insert("messages".to_string(), Val::Arr(msg_vals));
    b.insert("max_tokens".to_string(), Val::Num(max_tokens as f64));
    b.insert("temperature".to_string(), Val::Num(temperature));
    b.insert("reasoning_effort".to_string(), Val::Str(reasoning_effort.to_string()));
    b.insert("chat_template_kwargs".to_string(), Val::Obj(ctk));
    if stream {
        b.insert("stream".to_string(), Val::Bool(true));
        let mut so = BTreeMap::new();
        so.insert("include_usage".to_string(), Val::Bool(true));
        b.insert("stream_options".to_string(), Val::Obj(so));
    }
    Val::Obj(b).to_json()
}

const STREAM_MAX_BYTES: usize = 16 * 1024 * 1024;
pub const STREAM_MAX_SECS: u64 = 600;

/// Streamed `/v1/chat/completions` on loopback. Emits Thinking/Token as they arrive and Done at the end.
/// Returns the answer text (thinking excluded), or Err("stopped") when `cancel` is set.
#[allow(clippy::too_many_arguments)]
pub fn chat_stream(
    port: u16,
    model: &str,
    messages: &[(String, String)],
    max_tokens: u64,
    temperature: f64,
    reasoning_effort: &str,
    cancel: &AtomicBool,
    on_event: &mut dyn FnMut(StreamEvent),
) -> Result<String, String> {
    let body = chat_body(model, messages, max_tokens, temperature, reasoning_effort, true);
    chat_stream_full(port, &body, cancel, on_event).map(|(a, _)| a)
}

/// Send one streaming chat request; returns the answer text and any tool calls.
pub fn chat_stream_full(port: u16, body: &str, cancel: &AtomicBool, on_event: &mut dyn FnMut(StreamEvent)) -> Result<(String, Vec<ToolCall>), String> {
    use std::sync::atomic::Ordering;
    let t0 = Instant::now();
    let mut stream = TcpStream::connect(("127.0.0.1", port)).map_err(|e| format!("connect 127.0.0.1:{} failed: {}", port, e))?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    let req = format!(
        "POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\nAccept: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        port,
        body.len(),
        body
    );
    stream.write_all(req.as_bytes()).map_err(|e| format!("write failed: {}", e))?;

    let mut head: Vec<u8> = Vec::new();
    let mut header: Option<(String, bool, bool)> = None; // (status line, chunked, is_sse)
    let mut dec = ChunkDec::default();
    let mut sse = SseParser::new();
    let mut think = ThinkSplitter::default();
    let mut plain_body: Vec<u8> = Vec::new();
    let mut answer = String::new();
    let (mut pt, mut ct) = (0u64, 0u64);
    let mut write_ms: Option<f64> = None;
    let mut total = 0usize;
    let mut buf = [0u8; 8192];
    let mut ended = false;
    let mut tools = ToolAcc::default();
    let mut handle = |item: SseItem, answer: &mut String, pt: &mut u64, ct: &mut u64, ended: &mut bool, on_event: &mut dyn FnMut(StreamEvent)| match item {
        SseItem::Delta { reasoning, content } => {
            if let Some(r) = reasoning {
                on_event(StreamEvent::Thinking(r));
            }
            if let Some(c) = content {
                for ev in think.push(&c) {
                    if let StreamEvent::Token(t) = &ev {
                        answer.push_str(t);
                    }
                    on_event(ev);
                }
            }
        }
        SseItem::Usage { prompt, completion } => {
            *pt = prompt;
            *ct = completion;
        }
        SseItem::WriteMs(ms) => write_ms = Some(ms),
        SseItem::ToolCall { index, id, name, args } => tools.push(index, id, name, args),
        SseItem::End => *ended = true,
    };
    while !ended {
        if cancel.load(Ordering::SeqCst) {
            return Err("stopped".into());
        }
        if t0.elapsed() > Duration::from_secs(STREAM_MAX_SECS) {
            return Err(format!("Qwen reply timed out after {}s", STREAM_MAX_SECS));
        }
        let n = match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted) => continue,
            Err(e) => return Err(format!("read failed: {}", e)),
        };
        total += n;
        if total > STREAM_MAX_BYTES {
            return Err("Qwen reply over 16 MiB".into());
        }
        let data: Vec<u8> = if header.is_none() {
            head.extend_from_slice(&buf[..n]);
            let Some(sep) = head.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
            let h = String::from_utf8_lossy(&head[..sep]).to_ascii_lowercase();
            let status = String::from_utf8_lossy(&head[..sep]).lines().next().unwrap_or("").to_string();
            let chunked = h.lines().any(|l| l.starts_with("transfer-encoding:") && l.contains("chunked"));
            let is_sse = h.lines().any(|l| l.starts_with("content-type:") && l.contains("text/event-stream"));
            header = Some((status, chunked, is_sse));
            head.split_off(sep + 4)
        } else {
            buf[..n].to_vec()
        };
        let (status, chunked, is_sse) = header.clone().unwrap();
        let bytes = if chunked { dec.feed(&data)? } else { data };
        if status.split_whitespace().nth(1) != Some("200") || !is_sse {
            plain_body.extend_from_slice(&bytes);
        } else {
            for it in sse.feed(&bytes) {
                handle(it, &mut answer, &mut pt, &mut ct, &mut ended, on_event);
            }
        }
        if chunked && dec.done {
            break;
        }
    }
    let Some((status, _, is_sse)) = header else { return Err("malformed HTTP response".into()) };
    if status.split_whitespace().nth(1) != Some("200") {
        let snippet = String::from_utf8_lossy(&plain_body[..plain_body.len().min(200)]);
        return Err(format!("Qwen HTTP error: {} ({})", status, snippet));
    }
    if !is_sse {
        // server ignored "stream": parse one JSON reply
        let txt = String::from_utf8(plain_body).map_err(|e| format!("invalid UTF-8 from Qwen: {}", e))?;
        let v = json::parse(&txt).map_err(|e| format!("invalid JSON from Qwen: {}", e))?;
        let msg = v.get("choices").and_then(|c| c.as_arr()).and_then(|a| a.first()).and_then(|c| c.get("message"));
        if let Some(r) = msg.and_then(|m| m.get_str("reasoning_content")).filter(|s| !s.is_empty()) {
            on_event(StreamEvent::Thinking(r.to_string()));
        }
        let content = msg.and_then(|m| m.get_str("content")).unwrap_or("");
        for ev in think.push(content) {
            if let StreamEvent::Token(t) = &ev {
                answer.push_str(t);
            }
            on_event(ev);
        }
        if let Some(tcs) = msg.and_then(|m| m.get("tool_calls")).and_then(|t| t.as_arr()) {
            for (i, tc) in tcs.iter().enumerate() {
                let f = tc.get("function");
                tools.push(
                    i as u64,
                    tc.get_str("id").map(str::to_string),
                    f.and_then(|f| f.get_str("name")).map(str::to_string),
                    f.and_then(|f| f.get_str("arguments")).unwrap_or("").to_string(),
                );
            }
        }
        if let Some(u) = v.get("usage") {
            pt = u.get("prompt_tokens").and_then(|x| x.as_u64()).unwrap_or(0);
            ct = u.get("completion_tokens").and_then(|x| x.as_u64()).unwrap_or(0);
        }
        write_ms = decode_ms(&v);
    }
    let secs = write_ms.map_or_else(|| t0.elapsed().as_secs_f64(), |ms| ms / 1000.0);
    on_event(StreamEvent::Done { prompt_tokens: pt, completion_tokens: ct, secs });
    Ok((answer, tools.finish()))
}

#[cfg(test)]
pub(crate) mod testutil {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::Duration;

    /// One SSE `data:` line for a streamed chat delta.
    pub fn sse_delta(reasoning: Option<&str>, content: Option<&str>) -> String {
        let mut d = Vec::new();
        if let Some(r) = reasoning {
            d.push(format!("\"reasoning_content\":{}", crate::json::escape_str(r)));
        }
        if let Some(c) = content {
            d.push(format!("\"content\":{}", crate::json::escape_str(c)));
        }
        format!("data: {{\"choices\":[{{\"delta\":{{{}}}}}]}}\n\n", d.join(","))
    }

    /// Serve each scripted response (list of (body_part, pause_ms)) to one connection, in order.
    /// Responses are sent with chunked transfer encoding, one chunk per part.
    pub fn mock_server(responses: Vec<Vec<(String, u64)>>) -> u16 {
        mock_server_log(responses).0
    }

    /// The same; the list gets the body of each request.
    pub fn mock_server_log(responses: Vec<Vec<(String, u64)>>) -> (u16, Arc<Mutex<Vec<String>>>) {
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let log = bodies.clone();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        thread::spawn(move || {
            for parts in responses {
                let Ok((mut s, _)) = l.accept() else { return };
                let mut req = Vec::new();
                let mut b = [0u8; 4096];
                // read headers + body (Content-Length)
                loop {
                    let n = s.read(&mut b).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    req.extend_from_slice(&b[..n]);
                    if let Some(p) = req.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&req[..p]).to_ascii_lowercase();
                        let cl = head
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length:"))
                            .and_then(|v| v.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        if req.len() >= p + 4 + cl {
                            log.lock().unwrap().push(String::from_utf8_lossy(&req[p + 4..]).into_owned());
                            break;
                        }
                    }
                }
                let _ = s.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
                );
                for (part, pause) in parts {
                    let _ = s.write_all(format!("{:x}\r\n{}\r\n", part.len(), part).as_bytes());
                    let _ = s.flush();
                    if pause > 0 {
                        thread::sleep(Duration::from_millis(pause));
                    }
                }
                let _ = s.write_all(b"0\r\n\r\n");
            }
        });
        (port, bodies)
    }
}

#[cfg(test)]
mod start_tests {
    use super::*;

    fn launcher(script: &str) -> std::process::Child {
        Command::new("bash").args(["-c", script]).process_group(0).spawn().unwrap()
    }
    fn alive(pid: u32) -> bool {
        Path::new(&format!("/proc/{}", pid)).exists()
    }

    #[test]
    fn failed_start_stops_the_launcher() {
        let no = AtomicBool::new(false);
        let c = launcher("sleep 60 & trap 'kill $!; exit 0' TERM; wait");
        let pid = c.id();
        assert!(wait_started(c, 1, &no, &mut || false).unwrap_err().contains("timed out"));
        assert!(!alive(pid));
        let c = launcher("exec sleep 60");
        let pid = c.id();
        let t = Instant::now();
        assert!(wait_started(c, 60, &AtomicBool::new(true), &mut || false).unwrap_err().contains("stopped"));
        assert!(!alive(pid) && t.elapsed() < Duration::from_secs(5));
        let t = Instant::now();
        assert!(wait_started(launcher("exit 1"), 60, &no, &mut || false).unwrap_err().contains("ended early"));
        assert!(t.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn good_start_keeps_the_launcher() {
        let c = launcher("exec sleep 60");
        let pid = c.id();
        wait_started(c, 5, &AtomicBool::new(false), &mut || true).unwrap();
        assert!(alive(pid));
        let _ = Command::new("kill").arg(pid.to_string()).status();
    }

    #[test]
    fn wrong_model_is_refused() {
        let v = |s: &str| vec![s.split(' ').map(str::to_string).collect::<Vec<_>>()];
        assert!(mentions_abliterated(&v("strata --native /m/UD-IQ3_XXS-Abliterated/x.gguf")));
        assert!(!mentions_abliterated(&v("strata --native /m/UD-IQ3_XXS/x.gguf")));
        assert!(model_matches(true, false).unwrap_err().contains("abliterated model is running"));
        assert!(model_matches(false, true).unwrap_err().contains("normal Qwen is running"));
        assert!(model_matches(true, true).is_ok() && model_matches(false, false).is_ok());
    }

    #[test]
    fn launcher_folder_and_arguments() {
        for unset in [None, Some("".into())] {
            assert_eq!(qwen_dir_from(unset), Path::new("/mnt/shared/AI/qwen4"));
        }
        assert_eq!(qwen_dir_from(Some("/x/qwen".into())), Path::new("/x/qwen"));
        assert_eq!(launch_args(false, false), ["run-qwen4.sh", "--ctx", "131072"]);
        assert_eq!(launch_args(false, true)[3..], ["--lowram", "6"]);
        assert_eq!(launch_args(true, true)[3..], ["--runcfg", ABLITERATED_CFG, "--lowram", "6"]);
    }

    /// A stand-in for Strata's server, in a process tree of its own. Returns the launcher and the port.
    fn fake_engine(dir: &Path, more: &str) -> (std::process::Child, u16) {
        fs::create_dir_all(dir.join("serve")).unwrap();
        let py = "import socket, sys, time\ns = socket.socket()\ns.bind(('127.0.0.1', 0))\ns.listen()\nopen(sys.argv[1], 'w').write('%d\\n' % s.getsockname()[1])\ntime.sleep(60)\n";
        fs::write(dir.join("serve/server.py"), py).unwrap();
        let _ = fs::remove_file(dir.join("port"));
        let mut child = Command::new("bash")
            .args(["-c", &format!("trap 'kill $!; exit' TERM; python3 serve/server.py port --offline --host 127.0.0.1 {} & wait", more)])
            .env_clear()
            .env("PATH", env::var_os("PATH").unwrap_or_default())
            .current_dir(dir)
            .process_group(0)
            .spawn()
            .unwrap();
        for _ in 0..200 {
            if let Some(p) = fs::read_to_string(dir.join("port")).ok().filter(|t| t.ends_with('\n')) {
                return (child, p.trim().parse().unwrap());
            }
            thread::sleep(Duration::from_millis(50));
        }
        stop_child(&mut child);
        let _ = child.wait();
        panic!("the stand-in did not start");
    }

    #[test]
    fn low_ram_passes_the_gate_and_is_checked_on_a_running_server() {
        let dir = env::temp_dir().join(format!("kestrel-lowram-{}", std::process::id()));
        let never = AtomicBool::new(false);
        let ensure = |port, low_ram| EngineUse::new(port, dir.clone(), None).attach(false, low_ram, false, 1, &never, &mut |_| {});

        let (mut c, port) = fake_engine(&dir, "--resident-budget-gib 6");
        let got = (verify_port(port), ensure(port, true), ensure(port, false));
        stop_child(&mut c);
        assert_eq!(got, (Ok(()), Ok(false), Ok(false)));

        let (mut c, port) = fake_engine(&dir, "");
        let got = (ensure(port, false), ensure(port, true));
        stop_child(&mut c);
        assert_eq!(got.0, Ok(false));
        let e = got.1.unwrap_err();
        assert!(e.contains("low-RAM") && e.contains("--restart"), "{}", e);

        let (mut c, port) = fake_engine(&dir, "--resident-budget-gib 6 --mcp-config x");
        let got = ensure(port, true);
        stop_child(&mut c);
        assert!(got.unwrap_err().contains("forbidden args"), "the gate is as strict as before");
        let _ = fs::remove_dir_all(dir);
    }

    /// A folder with a stand-in for run-qwen4.sh, and a free port that its server uses.
    fn fake_qwen(name: &str) -> (PathBuf, u16) {
        let dir = env::temp_dir().join(format!("kestrel-{}-{}", name, std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("serve")).unwrap();
        let port = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port();
        let py = format!("import socket, time\ns = socket.socket()\ns.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)\ns.bind(('127.0.0.1', {}))\ns.listen()\ntime.sleep(120)\n", port);
        fs::write(dir.join("serve/server.py"), py).unwrap();
        let sh = "if [ \"$1\" = --stop ]; then p=$(cat pid) && kill $p; while kill -0 $p 2>/dev/null; do sleep 0.05; done; exit; fi\n\
                  echo $$ > pid; echo x >> starts\ntrap 'kill $!; wait; exit' TERM\npython3 serve/server.py --offline --host 127.0.0.1 \"$@\" & wait\n";
        fs::write(dir.join("run-qwen4.sh"), sh).unwrap();
        (dir, port)
    }
    fn attach(u: &mut EngineUse, abliterated: bool, restart: bool) -> Result<bool, String> {
        u.attach(abliterated, false, restart, 20, &AtomicBool::new(false), &mut |_| {})
    }
    fn up(port: u16) -> bool {
        find_listener_pid(port).is_some()
    }

    #[test]
    fn the_last_kestrel_stops_the_engine() {
        let (dir, port) = fake_qwen("last");
        let new = || EngineUse::new(port, dir.clone(), Some(dir.clone()));
        let quiet = &mut |_: &str| {};

        // Both start at once: one starts Qwen, the other waits and uses it.
        let (mut a, mut b) = (new(), new());
        let (ra, rb) = thread::scope(|s| {
            let t = s.spawn(|| attach(&mut a, false, false));
            (attach(&mut b, false, false), t.join().unwrap())
        });
        assert_eq!(ra.unwrap() as u8 + rb.unwrap() as u8, 1);
        assert_eq!(fs::read_to_string(dir.join("starts")).unwrap(), "x\n");
        let (starter, other) = if a.started.is_some() { (a, b) } else { (b, a) };
        // No other model under the feet of the second one, and a refused kestrel stops nothing.
        let mut c = new();
        let e = attach(&mut c, true, true).unwrap_err();
        assert!(e.contains("another kestrel is using it"), "{}", e);
        c.finish(quiet);
        starter.finish(quiet);
        assert!(up(port), "still used");
        other.finish(quiet);
        assert!(!up(port), "the last one stops it");

        // The starter is killed (its locks go, nothing is stopped): the next one stops Qwen.
        let mut a = new();
        assert_eq!(attach(&mut a, false, false), Ok(true));
        drop(a);
        let mut b = new();
        assert_eq!(attach(&mut b, false, false), Ok(false));
        // Alone it may switch models. Others can then use the new one.
        let mut b2 = new();
        b.finish(quiet);
        assert!(!up(port));
        assert_eq!(attach(&mut b2, false, false), Ok(true));
        assert!(attach(&mut b2, true, false).unwrap_err().contains("add --restart"));
        assert_eq!(attach(&mut b2, true, true), Ok(true));
        let mut c = new();
        assert_eq!(attach(&mut c, true, false), Ok(false));
        b2.finish(quiet);
        assert!(up(port));
        c.finish(quiet);
        assert!(!up(port));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn an_engine_started_by_hand_is_not_stopped() {
        let (dir, port) = fake_qwen("hand");
        let mut hand = Command::new("bash").arg("run-qwen4.sh").current_dir(&dir).process_group(0).spawn().unwrap();
        let end = Instant::now() + Duration::from_secs(10);
        while verify_port(port).is_err() && Instant::now() < end {
            thread::sleep(Duration::from_millis(50));
        }
        let pid = hand.id();
        let stale = format!("{} {}\n", pid, start_time(pid).unwrap() + 1); // the PID was reused
        let mut got = Vec::new();
        for marker in ["", "x", "1\n", &stale] {
            fs::write(dir.join(format!("kestrel-engine-{}.users", port)), marker).unwrap();
            let mut u = EngineUse::new(port, dir.clone(), Some(dir.clone()));
            got.push((attach(&mut u, false, false), u.must_stop()));
        }
        // No runtime folder: only the kestrel that started Qwen stops it.
        let mut u = EngineUse::new(port, dir.clone(), None);
        got.push((attach(&mut u, false, false), u.must_stop()));
        stop_child(&mut hand);
        assert_eq!(got, vec![(Ok(false), false); 5]);
        assert_eq!(attach(&mut u, false, false), Ok(true));
        assert!(u.must_stop());
        u.finish(&mut |_| {});
        assert!(!up(port));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_new_kestrel_waits_while_qwen_is_being_stopped() {
        let (dir, port) = fake_qwen("wait");
        let new = || EngineUse::new(port, dir.clone(), Some(dir.clone()));
        let leaving = new();
        assert!(leaving.only_user());
        let (stop, mut said) = (AtomicBool::new(false), Vec::new());
        let e = new().attach(false, false, false, 20, &stop, &mut |s| {
            said.push(s.to_string());
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        assert!(e.unwrap_err().contains("stopped while waiting"));
        assert!(said.len() == 1 && said[0].starts_with("Waiting"));
        assert!(!dir.join("starts").exists());
        drop(leaving);
        assert!(new().only_user());
        let _ = fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod stream_tests {
    use super::testutil::*;
    use super::*;

    fn merged(evs: Vec<StreamEvent>) -> Vec<StreamEvent> {
        let mut out: Vec<StreamEvent> = Vec::new();
        for e in evs {
            match (out.last_mut(), &e) {
                (Some(StreamEvent::Thinking(a)), StreamEvent::Thinking(b)) => a.push_str(b),
                (Some(StreamEvent::Token(a)), StreamEvent::Token(b)) => a.push_str(b),
                _ => out.push(e),
            }
        }
        out
    }

    fn tc_chunk(index: u64, id: Option<&str>, name: Option<&str>, args: &str) -> String {
        let mut f = Vec::new();
        if let Some(n) = name {
            f.push(format!("\"name\":{}", crate::json::escape_str(n)));
        }
        f.push(format!("\"arguments\":{}", crate::json::escape_str(args)));
        let idp = id.map(|i| format!("\"id\":{},\"type\":\"function\",", crate::json::escape_str(i))).unwrap_or_default();
        format!("data: {{\"choices\":[{{\"delta\":{{\"tool_calls\":[{{\"index\":{},{}\"function\":{{{}}}}}]}}}}]}}\n\n", index, idp, f.join(","))
    }

    #[test]
    fn sse_tool_call_fragments_join() {
        let mut p = SseParser::new();
        let mut items = p.feed(tc_chunk(0, Some("c1"), Some("search"), "{\"q\":").as_bytes());
        items.extend(p.feed(tc_chunk(0, None, None, "\"rbi rate\"}").as_bytes()));
        let mut acc = ToolAcc::default();
        for it in items {
            if let SseItem::ToolCall { index, id, name, args } = it {
                acc.push(index, id, name, args);
            }
        }
        let calls = acc.finish();
        assert_eq!(calls, vec![ToolCall { id: "c1".into(), name: "search".into(), arguments: "{\"q\":\"rbi rate\"}".into() }]);
    }

    #[test]
    fn stream_returns_tool_calls() {
        let port = mock_server(vec![vec![
            (sse_delta(Some("need web"), None), 0),
            (tc_chunk(0, Some("c9"), Some("open"), "{\"url\":\"https://a.org\"}"), 0),
            ("data: [DONE]\n\n".into(), 0),
        ]]);
        let body = chat_body_msgs("m", &[msg("user", "hi")], Some(&tool_defs_for_test()), 100, 0.3, "low", None);
        assert!(body.contains("\"tools\""), "{}", body);
        let cancel = AtomicBool::new(false);
        let mut evs = Vec::new();
        let (text, calls) = chat_stream_full(port, &body, &cancel, &mut |e| evs.push(e)).unwrap();
        assert_eq!(text, "");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "open");
        assert!(matches!(evs.first(), Some(StreamEvent::Thinking(_))));
    }

    fn tool_defs_for_test() -> Val {
        crate::json::parse(r#"[{"type":"function","function":{"name":"open","parameters":{"type":"object"}}}]"#).unwrap()
    }

    #[test]
    fn sse_split_across_reads() {
        let mut p = SseParser::new();
        let mut items = p.feed(b"data: {\"choices\":[{\"delta\":{\"content\":\"He");
        items.extend(p.feed(b"llo\"}}]}\n\ndata: [DONE]\n\n"));
        assert_eq!(
            items,
            vec![
                SseItem::Delta { reasoning: None, content: Some("Hello".into()) },
                SseItem::End
            ]
        );
    }

    #[test]
    fn sse_reasoning_field() {
        let mut p = SseParser::new();
        let items = p.feed(b"data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"plan\"}}]}\r\n\r\n");
        assert_eq!(items, vec![SseItem::Delta { reasoning: Some("plan".into()), content: None }]);
    }

    #[test]
    fn sse_usage_chunk() {
        let mut p = SseParser::new();
        let items = p.feed(b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":7}}\n\n");
        assert_eq!(items, vec![SseItem::Usage { prompt: 5, completion: 7 }]);
    }

    #[test]
    fn think_tags_split() {
        let mut t = ThinkSplitter::default();
        let mut evs = t.push("<thi");
        evs.extend(t.push("nk>idea</th"));
        evs.extend(t.push("ink>Answer"));
        assert_eq!(
            merged(evs),
            vec![StreamEvent::Thinking("idea".into()), StreamEvent::Token("Answer".into())]
        );
    }

    #[test]
    fn stray_close_think_is_not_shown() {
        let mut t = ThinkSplitter::default();
        let mut evs = t.push("plan it</th");
        evs.extend(t.push("ink>Answer"));
        let shown: String = evs.iter().filter_map(|e| if let StreamEvent::Token(x) = e { Some(x.as_str()) } else { None }).collect();
        assert!(!shown.contains("</think>") && shown.ends_with("Answer"), "{:?}", evs);
    }

    #[test]
    fn no_reasoning_plain_tokens() {
        let mut t = ThinkSplitter::default();
        let mut evs = t.push("Hi ");
        evs.extend(t.push("there"));
        assert_eq!(merged(evs), vec![StreamEvent::Token("Hi there".into())]);
    }

    /// By hand, with Qwen running: cargo test live_speed -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_speed() {
        let t0 = Instant::now();
        let mut done = None;
        let msgs = [("user".to_string(), "Count from 1 to 40.".to_string())];
        chat_stream(DEFAULT_PORT, DEFAULT_MODEL, &msgs, 120, 0.0, "off", &AtomicBool::new(false), &mut |e| done = Some(e)).unwrap();
        let Some(StreamEvent::Done { completion_tokens, secs, .. }) = done else { panic!("no usage") };
        println!("{:.0} tok/s writing, {:.0} tok/s over the whole wait", completion_tokens as f64 / secs, completion_tokens as f64 / t0.elapsed().as_secs_f64());
        assert!(secs < t0.elapsed().as_secs_f64() - 0.05);
    }

    #[test]
    fn stream_against_mock_collects_answer() {
        let port = mock_server(vec![vec![
            (sse_delta(Some("r"), None), 0),
            (sse_delta(None, Some("A")), 0),
            (sse_delta(None, Some("B")), 0),
            ("data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"timings\":{\"prompt_ms\":2125.0,\"predicted_ms\":3299.5}}\n\n".into(), 0),
            ("data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\n".into(), 0),
            ("data: [DONE]\n\n".into(), 0),
        ]]);
        let cancel = AtomicBool::new(false);
        let mut seen = Vec::new();
        let out = chat_stream(port, "m", &[("user".into(), "q".into())], 50, 0.0, "low", &cancel, &mut |e| seen.push(e));
        assert_eq!(out, Ok("AB".to_string()));
        assert_eq!(seen[0], StreamEvent::Thinking("r".into()));
        assert!(seen.contains(&StreamEvent::Token("A".into())));
        assert!(seen.contains(&StreamEvent::Token("B".into())));
        assert!(matches!(seen.last(), Some(StreamEvent::Done { prompt_tokens: 3, completion_tokens: 2, secs }) if *secs == 3.2995), "speed uses the engine's writing time");
    }

    #[test]
    fn stream_cancel_returns_stopped() {
        let port = mock_server(vec![vec![
            (sse_delta(None, Some("A")), 2000),
            (sse_delta(None, Some("B")), 0),
        ]]);
        let cancel = AtomicBool::new(false);
        let t0 = Instant::now();
        let out = chat_stream(port, "m", &[("user".into(), "q".into())], 50, 0.0, "off", &cancel, &mut |e| {
            if matches!(e, StreamEvent::Token(_)) {
                cancel.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        });
        assert_eq!(out, Err("stopped".to_string()));
        assert!(t0.elapsed() < Duration::from_secs(1));
    }
}
