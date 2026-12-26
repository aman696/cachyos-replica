//! Stopping model servers: nothing of them may be left behind, or the next model finds no memory.

use super::gate::{descendants, find_listener_pid, is_llama_server, read_cmdline};
use super::running::{Kind, Running};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// The launcher ends its server and engine itself, in up to ~15 s.
pub(super) const LAUNCHER_GRACE: Duration = Duration::from_secs(20);
const LLAMA_GRACE: Duration = Duration::from_secs(10);

/// PID and start time: together they name one process, also after the PID is reused.
pub(super) type Proc = (u32, u64);

pub(super) fn start_time(pid: u32) -> Option<u64> {
    crate::sys::process_start_time(pid)
}

/// A zombie (Z) has ended: it only waits for its parent. X is the moment in which the kernel clears it away.
pub(super) fn alive((pid, start): Proc) -> bool {
    start_time(pid) == Some(start) && crate::sys::pid_alive(pid)
}

/// A process and all below it.
fn family(pid: u32) -> Vec<Proc> {
    descendants(pid).into_iter().filter_map(|p| Some((p, start_time(p)?))).collect()
}

fn signal(p: Proc, hard: bool) {
    if p.0 > 1 && alive(p) {
        if hard {
            crate::sys::kill_group_hard(p.0);
        } else {
            crate::sys::kill_group_term(p.0);
        }
    }
}

fn wait_gone(procs: &[Proc], grace: Duration) -> bool {
    let end = Instant::now() + grace;
    while procs.iter().any(|&p| alive(p)) {
        if Instant::now() >= end {
            return false;
        }
        thread::sleep(Duration::from_millis(50));
    }
    true
}

/// SIGKILL to what is left of `procs`, and to what they started meanwhile.
fn kill_all(procs: &[Proc]) {
    let mut all: Vec<Proc> = procs.iter().filter(|&&p| alive(p)).flat_map(|p| family(p.0)).collect();
    all.extend(procs);
    all.iter().for_each(|&p| signal(p, true));
    wait_gone(&all, Duration::from_secs(5));
}

fn end_all(procs: &[Proc], grace: Duration) {
    procs.iter().for_each(|&p| signal(p, false));
    if !wait_gone(procs, grace) {
        kill_all(procs);
    }
}

/// SIGKILL to what is left of the process group of a launcher that has ended. While the group has members, no other
/// process can get its number.
pub(super) fn kill_group(launcher: u32) {
    crate::sys::kill_group_hard(launcher);
}

/// Stop a launcher that this kestrel started, with all it started. `tell_all`: SIGTERM goes to every process, not only
/// to the launcher (Strata's cleans up itself).
pub(super) fn stop_child(child: &mut Child, tell_all: bool, grace: Duration) {
    let procs = family(child.id());
    let told = if tell_all { &procs[..] } else { &procs[..procs.len().min(1)] };
    told.iter().for_each(|&p| signal(p, false));
    let end = Instant::now() + grace;
    while matches!(child.try_wait(), Ok(None)) && Instant::now() < end {
        thread::sleep(Duration::from_millis(50));
    }
    kill_all(&procs);
    let _ = child.wait();
    kill_group(child.id());
}

fn stop_strata(dir: &Path) {
    #[cfg(not(windows))]
    let _ = Command::new("bash").args(["run-qwen4.sh", "--stop"]).current_dir(dir).stdout(Stdio::null()).stderr(Stdio::null()).status();
    #[cfg(windows)]
    let _ = Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "run-qwen4.ps1", "-Stop"])
        .current_dir(dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Stop the server that a kestrel started: `launcher` is its first process.
pub(super) fn stop_own(dir: &Path, launcher: Proc) {
    let procs = family(launcher.0);
    if procs.iter().any(|p| read_cmdline(p.0).is_ok_and(|c| is_llama_server(&c))) {
        end_all(&procs, LLAMA_GRACE);
        return;
    }
    stop_strata(dir);
    if !wait_gone(&[launcher], Duration::from_secs(5)) {
        kill_all(&procs);
    }
}

/// Stop the server on `port`, whoever started it, and wait until the port is free. `own`: the launchers of kestrels.
pub(super) fn stop_running(dir: &Path, port: u16, own: &[Proc]) -> Result<(), String> {
    let Some(running) = Running::on(port) else { return Ok(()) };
    let own = own.iter().copied().find(|&p| alive(p) && descendants(p.0).contains(&running.listener));
    match (own, running.kind) {
        (Some(p), _) => stop_own(dir, p),
        (None, Kind::Strata) => stop_strata(dir),
        (None, Kind::LlamaServer) if mine(running.listener) => end_all(&family(running.listener), LLAMA_GRACE),
        _ => return Err(format!("another program uses port {}; kestrel does not stop it", port)),
    }
    let end = Instant::now() + Duration::from_secs(10);
    while find_listener_pid(port).is_some() {
        if Instant::now() >= end {
            return Err(format!("existing server on port {} did not stop cleanly", port));
        }
        thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// Does the process belong to this user?
fn mine(pid: u32) -> bool {
    crate::sys::is_same_user(pid)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_launcher_that_ignores_sigterm_is_killed_with_all_it_started() {
        // As with Strata, one of the processes has a session of its own. The last case leaves its processes behind.
        for script in ["trap '' TERM; sleep 60 & setsid sleep 60 & while :; do sleep 0.1; done", "sleep 60 & setsid sleep 60 & wait"] {
            let mut c = Command::new("bash").args(["-c", script]).spawn().unwrap();
            let end = Instant::now() + Duration::from_secs(10);
            while family(c.id()).len() < 3 && Instant::now() < end {
                thread::sleep(Duration::from_millis(20));
            }
            thread::sleep(Duration::from_millis(100)); // setsid and the trap
            let procs = family(c.id());
            assert!(procs.len() >= 3);
            let t = Instant::now();
            stop_child(&mut c, false, Duration::from_millis(300));
            assert!(procs.iter().all(|&p| !alive(p)), "{}", script);
            assert!(t.elapsed() < Duration::from_secs(4));
        }
    }
}
