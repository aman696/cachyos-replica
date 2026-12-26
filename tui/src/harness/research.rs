//! Runs `bin/cachy-research` (the quarantined search VM) and stops the search engine VM that a run started.

use crate::json::{self, Val};
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(not(windows))]
const DEFAULT_JOBS_ROOT: &str = "/mnt/shared/AI/vm/cachy-research-jobs";
#[cfg(windows)]
const DEFAULT_JOBS_ROOT: &str = r"F:\AI\vm\cachy-research-jobs";

pub fn slug(prefix: &str) -> String {
    let ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    // Short deterministic base-16 mix for unique job names matching [a-z0-9][a-z0-9-]{0,15}.
    let mixed = ns.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (ns >> 17);
    let s = format!("{}-{:06x}", prefix, (mixed & 0xFF_FFFF) as u32);
    s.chars().take(16).collect()
}

fn jobs_root() -> PathBuf {
    std::env::var("CACHY_RESEARCH_JOBS")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_JOBS_ROOT))
}

/// Remove what a run of a VM mode left: notes, page texts and logs. What the user wants to keep is saved from the chat.
/// Also takes dark web runs of a day ago or more: a kestrel that was killed could not remove them.
pub fn delete_job(name: &str) -> std::io::Result<()> {
    let root = jobs_root();
    let old = |p: &Path| p.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e.as_secs() > 86_400));
    for e in fs::read_dir(&root).into_iter().flatten().flatten() {
        let ours = e.file_name().to_str().and_then(|n| n.strip_prefix("dark-")).is_some_and(|h| h.len() == 6 && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        if ours && old(&e.path()) {
            let _ = fs::remove_dir_all(e.path());
        }
    }
    match fs::remove_dir_all(root.join(name)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        r => r,
    }
}

/// Folders whose search VM was started by a run of this kestrel.
static SEARCH_VM: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

fn search_vm(repo_root: &Path, action: &str) -> String {
    let out = Command::new(repo_root.join("bin/cachy-research")).args(["searxng", action]).stdin(Stdio::null()).output();
    out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
}

/// At exit: the VM would keep about 500 MB of memory.
pub fn stop_search_vm(repo_root: &Path) {
    let mut started = SEARCH_VM.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(i) = started.iter().position(|r| r == repo_root) {
        started.remove(i);
        search_vm(repo_root, "stop");
    }
}

/// Waits for a run and passes its stderr lines to `status`; `cancel` stops it. Returns the last error line.
fn follow_run(mut child: Child, cancel: &AtomicBool, status: &mut dyn FnMut(&str)) -> Option<String> {
    let mut last_err: Option<String> = None;
    let pid = child.id();
    let finished = AtomicBool::new(false);
    std::thread::scope(|sc| {
        // Esc/cancel: SIGTERM the research process; its own handler stops and removes the scout VM.
        sc.spawn(|| {
            while !finished.load(Ordering::SeqCst) {
                if cancel.load(Ordering::SeqCst) {
                    crate::sys::kill_group_term(pid);
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        });
        if let Some(err) = child.stderr.take() {
            for ln in BufReader::new(err).lines().map_while(Result::ok) {
                let t = ln.trim();
                if !t.is_empty() {
                    last_err = Some(t.chars().take(240).collect());
                    status(t);
                }
            }
        }
        match child.wait() {
            Ok(st) if !st.success() => {
                let msg = format!("cachy-research exited with {}", st);
                if last_err.is_none() {
                    last_err = Some(msg.clone());
                }
                status(&msg);
            }
            Err(e) => {
                let msg = format!("cachy-research wait error: {}", e);
                last_err = Some(msg.clone());
                status(&msg);
            }
            _ => {}
        }
        finished.store(true, Ordering::SeqCst);
    });
    last_err
}

/// The verdict of the gate; "not ok, no notes" when the run left none.
fn read_gate(job_dir: &Path) -> Val {
    let gp = job_dir.join("gate.json");
    fs::read_to_string(&gp)
        .ok()
        .and_then(|s| json::parse(&s).ok())
        .unwrap_or_else(|| {
            let mut m = BTreeMap::new();
            m.insert("ok".into(), Val::Bool(false));
            m.insert("notes".into(), Val::Num(0.0));
            m.insert("refused_notes".into(), Val::Num(0.0));
            Val::Obj(m)
        })
}

#[allow(clippy::too_many_arguments)]
pub fn run_cachy_research(
    repo_root: &Path,
    name: &str,
    query: &str,
    net: &str,
    profile: &str,
    use_minicheck: bool,
    cancel: &AtomicBool,
    status: &mut dyn FnMut(&str),
) -> (PathBuf, Val, Option<String>) {
    // not known counts as up: only a VM that surely was down before is stopped later
    let was_up = !["searxng:", "searxng: stopped"].contains(&search_vm(repo_root, "status").as_str());
    let bin = repo_root.join("bin").join("cachy-research");
    let mut cmd = Command::new(bin);
    cmd.args(["run", name, query, "--net", net, "--profile", profile, "--driver", "hybrid"]);
    if use_minicheck {
        cmd.arg("--minicheck");
    }
    // Never pipe unread stdout (prevents >64 KiB pipe deadlock).
    cmd.stdout(Stdio::null()).stderr(Stdio::piped());
    let last_err = match cmd.spawn() {
        Ok(child) => follow_run(child, cancel, status),
        Err(e) => {
            let msg = format!("failed to start cachy-research: {}", e);
            status(&msg);
            Some(msg)
        }
    };
    // a run that failed early did not start it
    if !was_up && !["", "searxng:", "searxng: stopped"].contains(&search_vm(repo_root, "status").as_str()) {
        SEARCH_VM.lock().unwrap_or_else(|e| e.into_inner()).push(repo_root.to_path_buf());
    }
    let job_dir = jobs_root().join(name);
    let gate = read_gate(&job_dir);
    (job_dir, gate, last_err)
}

/// `/footprint --dark`: is this one word mentioned on onion pages? A run needs neither Qwen nor the search engine VM.
/// The word is checked here once more, right before it leaves. Err: nothing was started.
pub fn run_footprint(repo_root: &Path, name: &str, token: &str, cancel: &AtomicBool, status: &mut dyn FnMut(&str)) -> Result<(PathBuf, Val, Option<String>), String> {
    let token = crate::footprint::single(token)?;
    let mut cmd = Command::new(repo_root.join("bin/cachy-research"));
    cmd.args(["run", name, "--footprint", token, "--net", "tor"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    let last_err = follow_run(cmd.spawn().map_err(|e| format!("failed to start cachy-research: {}", e))?, cancel, status);
    let job_dir = jobs_root().join(name);
    let gate = read_gate(&job_dir);
    Ok((job_dir, gate, last_err))
}

pub fn run_research_subcmd(repo_root: &Path, sub: &str, name: &str) -> bool {
    Command::new(repo_root.join("bin").join("cachy-research"))
        .args([sub, name])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}
