//! Native Rust `/proc` engine gate (mirrors `m4/engine_gate.py`) + loopback HTTP/1.1 Qwen client.

use crate::json::{self, Val};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::env;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

pub const DEFAULT_PORT: u16 = 8095;
pub const DEFAULT_MODEL: &str = "qwen4-35b-a3b-ud-iq3_xxs";
pub const QWEN_DIR: &str = "/mnt/shared/AI/qwen4";
pub const ABLITERATED_CFG: &str = "strata-linux/install/strata-qwen4-35b-a3b-abliterated-huihui.json";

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

/// Fail-closed check matching `m4/engine_gate.py`. Returns `Ok(())` or `Err(reason)`.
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

pub fn ensure_qwen_offline(
    port: u16,
    abliterated: bool,
    restart: bool,
    wait_s: u64,
    status: &mut dyn FnMut(&str),
) -> Result<bool, String> {
    match verify_port(port) {
        Ok(()) => return Ok(false),
        Err(why) => {
            if !why.contains("nothing (owned by this user) listens") {
                if !restart {
                    return Err(format!(
                        "engine gate refused running server ({}); pass --restart to restart it offline",
                        why
                    ));
                }
                status("Stopping non-offline Qwen server to restart without --web MCP...");
                let _ = Command::new("bash")
                    .args(["run-qwen4.sh", "--stop"])
                    .current_dir(QWEN_DIR)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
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
    cmd.args(["run-qwen4.sh", "--ctx", "131072"])
        .current_dir(QWEN_DIR)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if abliterated {
        cmd.args(["--runcfg", ABLITERATED_CFG]);
    }
    status(if abliterated {
        "Starting abliterated Qwen offline..."
    } else {
        "Starting Qwen offline..."
    });
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to launch run-qwen4.sh: {}", e))?;
    // Reap child in background thread to prevent zombies while leaving server alive.
    thread::spawn(move || {
        let _ = child.wait();
    });
    let deadline = Instant::now() + Duration::from_secs(wait_s);
    while Instant::now() < deadline {
        if verify_port(port).is_ok() {
            status("Qwen ready (offline, verified by engine gate).");
            return Ok(true);
        }
        thread::sleep(Duration::from_millis(1500));
    }
    Err(format!(
        "timed out waiting {}s for offline Qwen on 127.0.0.1:{}",
        wait_s, port
    ))
}

pub fn stop_qwen() {
    let _ = Command::new("bash")
        .args(["run-qwen4.sh", "--stop"])
        .current_dir(QWEN_DIR)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Minimal loopback-only HTTP/1.1 POST client for OpenAI-compatible `/v1/chat/completions`.
pub fn chat_completions(
    port: u16,
    model: &str,
    messages: &[(String, String)],
    max_tokens: u64,
    temperature: f64,
    reasoning_effort: &str,
) -> Result<String, String> {
    let mut msg_vals = Vec::with_capacity(messages.len());
    for (role, content) in messages {
        let mut m = BTreeMap::new();
        m.insert("role".to_string(), Val::Str(role.clone()));
        m.insert("content".to_string(), Val::Str(content.clone()));
        msg_vals.push(Val::Obj(m));
    }
    let mut ctk = BTreeMap::new();
    ctk.insert(
        "enable_thinking".to_string(),
        Val::Bool(reasoning_effort != "off"),
    );
    let mut body_map = BTreeMap::new();
    body_map.insert("model".to_string(), Val::Str(model.to_string()));
    body_map.insert("messages".to_string(), Val::Arr(msg_vals));
    body_map.insert("max_tokens".to_string(), Val::Num(max_tokens as f64));
    body_map.insert("temperature".to_string(), Val::Num(temperature));
    body_map.insert(
        "reasoning_effort".to_string(),
        Val::Str(reasoning_effort.to_string()),
    );
    body_map.insert("chat_template_kwargs".to_string(), Val::Obj(ctk));
    let body = Val::Obj(body_map).to_json();

    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .map_err(|e| format!("connect 127.0.0.1:{} failed: {}", port, e))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(300)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    let req = format!(
        "POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        port,
        body.len(),
        body
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("write failed: {}", e))?;
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|e| format!("read failed: {}", e))?;
    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| "malformed HTTP response".to_string())?;
    let head = String::from_utf8_lossy(&raw[..sep]);
    let rest_bytes = &raw[sep + 4..];
    let status_line = head.lines().next().unwrap_or("");
    if status_line.split_whitespace().nth(1) != Some("200") {
        let snippet = String::from_utf8_lossy(&rest_bytes[..rest_bytes.len().min(200)]);
        return Err(format!("Qwen HTTP error: {} ({})", status_line, snippet));
    }
    let is_chunked = head.lines().any(|ln| {
        if let Some((k, v)) = ln.split_once(':') {
            k.trim().eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase()
                    .split(',')
                    .any(|tok| tok.trim() == "chunked")
        } else {
            false
        }
    });
    let body_bytes = if is_chunked {
        decode_chunked_bytes(rest_bytes)?
    } else {
        rest_bytes.to_vec()
    };
    let body_str =
        String::from_utf8(body_bytes).map_err(|e| format!("invalid UTF-8 from Qwen: {}", e))?;
    let parsed = json::parse(&body_str).map_err(|e| format!("invalid JSON from Qwen: {}", e))?;
    let content = parsed
        .get("choices")
        .and_then(|c| c.as_arr())
        .and_then(|a| a.first())
        .and_then(|c0| c0.get("message"))
        .and_then(|m| m.get_str("content"))
        .unwrap_or("");
    Ok(content.trim().to_string())
}

pub fn decode_chunked_bytes(input: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut rest = input;
    while let Some(pos) = rest.windows(2).position(|w| w == b"\r\n") {
        let sz_line = std::str::from_utf8(&rest[..pos])
            .map_err(|_| "invalid chunk size header".to_string())?;
        let hex = sz_line.split(';').next().unwrap_or("").trim();
        let sz = usize::from_str_radix(hex, 16)
            .map_err(|_| format!("bad chunk size '{}'", hex))?;
        rest = &rest[pos + 2..];
        if sz == 0 {
            return Ok(out);
        }
        if rest.len() < sz {
            return Err("truncated chunk body".to_string());
        }
        out.extend_from_slice(&rest[..sz]);
        rest = &rest[sz..];
        if rest.starts_with(b"\r\n") {
            rest = &rest[2..];
        } else if !rest.is_empty() {
            return Err("missing chunk CRLF trailer".to_string());
        }
    }
    Ok(out)
}

#[cfg(test)]
pub fn decode_chunked(input: &str) -> String {
    let b = decode_chunked_bytes(input.as_bytes()).unwrap_or_default();
    String::from_utf8_lossy(&b).into_owned()
}
