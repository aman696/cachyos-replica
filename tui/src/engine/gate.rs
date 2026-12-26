//! The engine gate: checks through `/proc` that exactly one offline Qwen server, without tools or MCP and on loopback
//! only, listens on a port (mirrors `vm/relay/engine_gate.py`).

use super::models::Model;
use std::collections::{HashMap, HashSet};
use std::env;
#[cfg(not(windows))]
use std::fs;
use std::path::Path;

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
/// Beginnings of names.
const FORBIDDEN_LLAMA_ENV: &[&str] = &[
    "LLAMA_ARG_TOOLS",
    "LLAMA_ARG_AGENT",
    "LLAMA_ARG_UI_MCP_PROXY",
    "LLAMA_ARG_UI_AGENT",
    "LLAMA_ARG_ALLOW_UNAUTHENTICATED_TOOLS",
    "LLAMA_ARG_MEDIA_PATH",
    "LLAMA_ARG_STATIC_PATH",
];
const NO_MCP_PROXY: &[&str] = &["--no-webui-mcp-proxy", "--no-ui-mcp-proxy"];
#[cfg(not(windows))]
const LOOPBACK_HEX: &[&str] = &["0100007F", "00000000000000000000000001000000"];

pub(super) fn find_listener_pid(port: u16) -> Option<u32> {
    #[cfg(windows)]
    {
        return crate::sys::windows_tcp_listeners(port).0;
    }
    #[cfg(not(windows))]
    {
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
}

pub(super) fn read_cmdline(pid: u32) -> Result<Vec<String>, ()> {
    #[cfg(windows)]
    {
        let script = format!("(Get-CimInstance Win32_Process -Filter 'ProcessId={pid}').CommandLine");
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .output()
            .map_err(|_| ())?;
        if !out.status.success() {
            return Err(());
        }
        let line = String::from_utf8_lossy(&out.stdout);
        let line = line.trim();
        if line.is_empty() {
            return Err(());
        }
        return Ok(split_windows_cmdline(line));
    }
    #[cfg(not(windows))]
    {
    let raw = fs::read(format!("/proc/{}/cmdline", pid)).map_err(|_| ())?;
    Ok(raw
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect())
    }
}

#[cfg(windows)]
fn split_windows_cmdline(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => in_quotes = !in_quotes,
            ' ' | '\t' if !in_quotes => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

pub(super) fn is_strata_server(cmd: &[String]) -> bool {
    cmd.iter().any(|a| a.replace('\\', "/").ends_with("serve/server.py"))
}

pub(super) fn is_llama_server(cmd: &[String]) -> bool {
    cmd.first().is_some_and(|s| {
        matches!(
            Path::new(s).file_name().and_then(|n| n.to_str()).map(|n| n.to_ascii_lowercase()).as_deref(),
            Some("llama-server" | "llama-server.exe")
        )
    })
}

/// Children by parent, and the parent of each process.
fn relations() -> (HashMap<u32, Vec<u32>>, HashMap<u32, u32>) {
    #[cfg(windows)]
    {
        return crate::sys::process_relations();
    }
    #[cfg(not(windows))]
    {
    let mut kids: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut parents: HashMap<u32, u32> = HashMap::new();
    if let Ok(rd) = fs::read_dir("/proc") {
        for ent in rd.flatten() {
            let Some(pid) = ent.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
            let Ok(st) = fs::read_to_string(ent.path().join("stat")) else { continue };
            let ppid = st.rsplit_once(')').and_then(|(_, rest)| rest.split_whitespace().nth(1)?.parse::<u32>().ok());
            if let Some(ppid) = ppid {
                kids.entry(ppid).or_default().push(pid);
                parents.insert(pid, ppid);
            }
        }
    }
    (kids, parents)
    }
}

fn below(top: u32, kids: &HashMap<u32, Vec<u32>>) -> Vec<u32> {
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

/// A process (first) and all below it.
pub(super) fn descendants(pid: u32) -> Vec<u32> {
    below(pid, &relations().0)
}

/// The processes of the server that `root` belongs to.
pub(super) fn process_tree(root: u32) -> Vec<u32> {
    let (kids, parents) = relations();
    // Walk up to 4 levels looking for serve/server.py, then verify its parent's descendant tree (mirrors engine_gate.py).
    let mut top = root;
    let mut cur = root;
    for _ in 0..4 {
        if read_cmdline(cur).is_ok_and(|c| is_strata_server(&c)) {
            #[cfg(not(windows))]
            if let Some(&pp) = parents.get(&cur) {
                if pp > 1 {
                    top = pp;
                }
            }
            // On Windows, run-qwen4.ps1 spawns server.py detached and exits; Windows keeps the
            // dead (or later reused) parent PID, so climbing up breaks read_cmdline.
            #[cfg(windows)]
            {
                top = cur;
            }
            break;
        }
        let Some(&pp) = parents.get(&cur) else { break };
        if pp <= 1 {
            break;
        }
        cur = pp;
    }
    below(top, &kids)
}

fn check_listen_loopback(pids: &[u32], port: u16) -> (bool, Vec<String>) {
    #[cfg(windows)]
    {
        let (owner, wide) = crate::sys::windows_tcp_listeners(port);
        return (owner.is_some_and(|o| pids.contains(&o)), wide);
    }
    #[cfg(not(windows))]
    {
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
}

/// Which servers are accepted.
#[derive(Clone, Copy, PartialEq)]
enum Accept {
    Strata,
    /// With CACHY_ALLOW_LLAMA_SERVER=1 and no model chosen.
    Either,
    LlamaServer,
}

/// Fail-closed check matching `vm/relay/engine_gate.py`. Returns `Ok(())` or `Err(reason)`.
pub fn verify_port(port: u16) -> Result<(), String> {
    let either = env::var("CACHY_ALLOW_LLAMA_SERVER").ok().as_deref() == Some("1");
    verify(port, if either { Accept::Either } else { Accept::Strata })
}

/// The same for a chosen model: only its kind of server is accepted, whatever the environment says.
pub fn verify_port_for(port: u16, model: &Model) -> Result<(), String> {
    verify(port, if model.is_llama_server() { Accept::LlamaServer } else { Accept::Strata })
}

fn verify(port: u16, accept: Accept) -> Result<(), String> {
    let Some(listener) = find_listener_pid(port) else {
        return Err(format!("nothing (owned by this user) listens on port {}", port));
    };
    let pids = process_tree(listener);
    let mut problems = Vec::new();
    let mut cmds: Vec<(u32, Vec<String>)> = Vec::new();
    for &pid in &pids {
        match read_cmdline(pid) {
            Ok(c) => cmds.push((pid, c)),
            Err(_) => problems.push(format!("cannot read cmdline of {}", pid)),
        }
    }
    let servers: Vec<_> = cmds.iter().filter(|(_, c)| is_strata_server(c)).collect();
    let llama_servers: Vec<_> = cmds.iter().filter(|(_, c)| accept != Accept::Strata && is_llama_server(c)).collect();
    match (&servers[..], &llama_servers[..]) {
        ([(pid, c)], _) if accept != Accept::LlamaServer => check_strata(*pid, c, &mut problems),
        ([], [(pid, c)]) => check_llama(*pid, c, &mut problems),
        (s, l) => problems.push(match accept {
            Accept::Strata => format!("expected exactly 1 Strata server process, found {}", s.len()),
            Accept::Either => format!("expected exactly 1 Strata or llama-server process, found Strata={} llama={}", s.len(), l.len()),
            Accept::LlamaServer => format!("expected exactly 1 llama-server process and no Strata, found Strata={} llama={}", s.len(), l.len()),
        }),
    }
    // The two flags that switch llama-server's MCP proxy off are demanded above; they are no sign of MCP.
    let no_mcp = |c: &[String], a: &str| is_llama_server(c) && NO_MCP_PROXY.contains(&a);
    let mcp_pids: Vec<u32> =
        cmds.iter().filter(|(_, c)| c.iter().any(|a| a.to_ascii_lowercase().contains("mcp") && !no_mcp(c, a))).map(|(p, _)| *p).collect();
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

/// The part of an argument before `=`.
fn flag(arg: &str) -> &str {
    arg.split('=').next().unwrap_or(arg)
}

/// Names of a process's environment variables that `bad` picks (it gets them in capitals).
fn env_names(pid: u32, bad: impl Fn(&str) -> bool) -> Option<Vec<String>> {
    #[cfg(windows)]
    {
        let _ = (pid, bad);
        // Windows does not expose another process's environment block without PEB reading.
        return Some(Vec::new());
    }
    #[cfg(not(windows))]
    {
    let raw = fs::read(format!("/proc/{}/environ", pid)).ok()?;
    let names = raw.split(|&b| b == 0).filter_map(|e| Some(String::from_utf8_lossy(e.split(|&b| b == b'=').next()?).into_owned()));
    Some(names.filter(|n| bad(&n.to_ascii_uppercase())).collect())
    }
}

fn check_strata(pid: u32, c: &[String], problems: &mut Vec<String>) {
    #[cfg(not(windows))]
    if !c.iter().any(|a| a == "--offline") {
        problems.push("server lacks --offline".to_string());
    }
    let bad: Vec<&str> = c.iter().map(|a| flag(a)).filter(|f| FORBIDDEN_ARGS.contains(f)).collect();
    if !bad.is_empty() {
        problems.push(format!("server has forbidden args {:?}", bad));
    }
    #[cfg(not(windows))]
    {
        let host = c.iter().position(|a| a == "--host").and_then(|i| c.get(i + 1));
        if host.is_none_or(|h| h != "127.0.0.1") {
            problems.push("server not bound to --host 127.0.0.1".to_string());
        }
    }
    #[cfg(windows)]
    {
        let host = c.iter().position(|a| a == "--host").and_then(|i| c.get(i + 1));
        if host.is_some_and(|h| h != "127.0.0.1") {
            problems.push("server not bound to --host 127.0.0.1".to_string());
        }
    }
    match env_names(pid, |n| n.contains("MCP")) {
        Some(v) if v.is_empty() => {}
        Some(v) => problems.push(format!("server environment has MCP variables {:?}", v)),
        None => problems.push("cannot read server environment".to_string()),
    }
}

fn check_llama(pid: u32, c: &[String], problems: &mut Vec<String>) {
    if !c.iter().any(|a| a == "--no-webui" || a == "--no-ui") {
        problems.push("llama-server lacks --no-webui".to_string());
    }
    if !c.iter().any(|a| NO_MCP_PROXY.contains(&a.as_str())) {
        problems.push("llama-server lacks --no-webui-mcp-proxy".to_string());
    }
    let mut hosts = c.iter().enumerate().filter(|(_, a)| *a == "--host").map(|(i, _)| c.get(i + 1)).peekable();
    if hosts.peek().is_none() || !hosts.all(|h| h.is_some_and(|h| h == "127.0.0.1")) {
        problems.push("llama-server not bound strictly to --host 127.0.0.1".to_string());
    }
    let bad: Vec<&str> = c.iter().map(|a| flag(a)).filter(|f| f.starts_with("--mcp") || FORBIDDEN_LLAMA_ARGS.contains(f)).collect();
    if !bad.is_empty() {
        problems.push(format!("llama-server has forbidden args {:?}", bad));
    }
    match env_names(pid, |n| n.contains("MCP") || FORBIDDEN_LLAMA_ENV.iter().any(|p| n.starts_with(p))) {
        Some(v) if v.is_empty() => {}
        Some(v) => problems.push(format!("llama-server environment has forbidden vars {:?}", v)),
        None => problems.push("cannot read llama-server environment".to_string()),
    }
}
