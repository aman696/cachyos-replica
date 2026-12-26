//! The memory fuse of `bash`: a systemd scope with a memory limit, so that a runaway build cannot take down the model
//! engine or the browser. It is NOT a sandbox: files, network, credentials and environment are those of kestrel.

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const MEM_DEFAULT: &str = "4G";
/// How long systemd may take to answer.
const ASK_TIMEOUT: Duration = Duration::from_secs(2);
/// Result of the probe; None = not probed, or systemd stopped answering since.
pub(super) static FUSE: Mutex<Option<bool>> = Mutex::new(None);

/// KESTREL_BASH_MEM: a whole number with K, M, G or T, or a percentage of the RAM; "off" = None.
/// Anything else, and limits in which not even a shell can work (under 16M), give the default.
pub(super) fn mem_limit(var: Option<&str>) -> Option<String> {
    let v = var.unwrap_or("").trim().to_ascii_uppercase();
    if v == "OFF" {
        return None;
    }
    let ok = v.char_indices().last().is_some_and(|(i, unit)| {
        let (num, digits) = (v[..i].parse::<u64>().unwrap_or(0), v[..i].bytes().all(|b| b.is_ascii_digit()));
        let kib = match unit {
            '%' => return digits && (1..=100).contains(&num),
            'K' => 1,
            'M' => 1 << 10,
            'G' => 1 << 20,
            'T' => 1 << 30,
            _ => return false,
        };
        // at most 1024T: far from an overflow in systemd
        digits && num.checked_mul(kib).is_some_and(|k| (16 << 10..=1 << 40).contains(&k))
    });
    Some(if ok { v } else { MEM_DEFAULT.into() })
}

/// Run a short helper; its output if it ended well within ASK_TIMEOUT. Only for small outputs (they stay in the pipe).
pub(super) fn ask(cmd: &mut Command) -> Option<String> {
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                let mut out = String::new();
                child.stdout.take()?.read_to_string(&mut out).ok()?;
                return st.success().then_some(out);
            }
            Ok(None) if start.elapsed() < ASK_TIMEOUT => std::thread::sleep(Duration::from_millis(1)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// `systemd-run` up to "--". It execs the command, so pid, process group, stdin and stdout stay the same.
fn scope_command(systemd_run: &str, mem: &str) -> Command {
    let mut c = Command::new(systemd_run);
    // without expand-environment=no systemd-run itself would replace ${X} in the user's command
    c.args(["--user", "--scope", "--quiet", "--expand-environment=no", "-p"]).arg(format!("MemoryMax={}", mem)).args(["-p", "MemorySwapMax=0"]);
    c
}

/// Does a scope start here, and does its limit reach the kernel?
fn probe(systemd_run: &str) -> bool {
    let show = "cat \"/sys/fs/cgroup$(sed -n 's/^0:://p' /proc/self/cgroup)/memory.max\"";
    ask(scope_command(systemd_run, "64M").args(["--", "bash", "-c", show])).is_some_and(|o| o.trim() == "67108864")
}

/// Probed once per process: no systemd, no user manager (CI, containers, some ssh logins) or a systemd before 254 = no fuse.
pub(super) fn fuse_works() -> bool {
    *FUSE.lock().unwrap().get_or_insert_with(|| probe("systemd-run"))
}

/// A scope name that was never used: background jobs can keep an old scope alive.
pub(super) fn new_unit() -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    format!("kestrel-bash-{}-{}-{}.scope", std::process::id(), t, N.fetch_add(1, Ordering::SeqCst))
}

/// `bash` in a scope of its own; the caller adds the arguments of bash. `start`: what starts bash, see `root::bash`.
pub(super) fn fused_bash(mem: &str, unit: &str, start: &[&str]) -> Command {
    let mut c = scope_command("systemd-run", mem);
    c.arg(format!("--unit={}", unit)).args(["--", "env"]);
    // systemd-run sets this one variable: put it back
    match std::env::var_os("INVOCATION_ID") {
        Some(id) => {
            let mut v = std::ffi::OsString::from("INVOCATION_ID=");
            v.push(id);
            c.arg(v)
        }
        None => c.args(["-u", "INVOCATION_ID"]),
    };
    c.args(start);
    c
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum ScopeEnd {
    Normal,
    /// Killed at the memory limit of the scope.
    OverLimit,
    /// Killed for memory, but the scope never came near its limit: the whole computer was short of memory.
    SystemOom,
    /// systemd does not answer.
    Unknown,
}

/// How the scope ended. systemd keeps a scope that ran out of memory as "failed" until it is reset; others vanish.
pub(super) fn scope_end(unit: &str) -> ScopeEnd {
    let start = Instant::now();
    loop {
        let mut show = Command::new("systemctl");
        show.args(["--user", "show", "-p", "Result,ActiveState,ControlGroup,MemoryPeak,MemoryMax", unit]);
        let Some(out) = ask(&mut show) else { return ScopeEnd::Unknown };
        let get = |k: &str| out.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).unwrap_or("");
        match get("ActiveState") {
            "inactive" => return ScopeEnd::Normal,
            "failed" => {
                let _ = ask(Command::new("systemctl").args(["--user", "reset-failed", unit]));
                return match (get("Result"), get("MemoryPeak").parse::<u64>(), get("MemoryMax").parse::<u64>()) {
                    ("oom-kill", Ok(peak), Ok(max)) if peak < max / 10 * 9 => ScopeEnd::SystemOom,
                    ("oom-kill", ..) => ScopeEnd::OverLimit,
                    _ => ScopeEnd::Normal,
                };
            }
            // still there: background jobs, or systemd has not noticed the end yet
            _ => {
                let events = std::fs::read_to_string(format!("/sys/fs/cgroup{}/memory.events", get("ControlGroup")));
                let killed = events.as_ref().map(|e| e.lines().any(|l| l.strip_prefix("oom_kill ").is_some_and(|n| n != "0")));
                match killed {
                    Ok(false) => return ScopeEnd::Normal,
                    Ok(true) if start.elapsed() > ASK_TIMEOUT => return ScopeEnd::OverLimit,
                    Err(_) if start.elapsed() > ASK_TIMEOUT => return ScopeEnd::Normal,
                    _ => std::thread::sleep(Duration::from_millis(10)),
                }
            }
        }
    }
}

/// What to tell the model when memory (or a lost systemd) explains the end of the command.
pub(super) fn memory_note(end: ScopeEnd, mem: &str, code: &Result<i32, String>, silent: bool) -> Option<String> {
    let advice = "use fewer parallel jobs, keep big files out of /tmp (files there count as memory), or ask the user to raise KESTREL_BASH_MEM";
    match (end, code) {
        (_, Err(_)) => None, // stopped by the user or by the time limit
        (ScopeEnd::OverLimit, _) => Some(format!("the whole command was killed: over the {} memory limit of kestrel; {}", mem, advice)),
        (ScopeEnd::SystemOom, _) => Some("killed: the computer ran out of memory; use fewer parallel jobs".into()),
        (ScopeEnd::Unknown, Ok(-1 | 137 | 143)) => Some(format!("killed by a signal, possibly over the {} memory limit of kestrel; if so, {}", mem, advice)),
        (ScopeEnd::Unknown, Ok(1)) if silent => {
            Some("exit code 1; the systemd user manager does not answer, so the command may not have started. Check before you run it again".into())
        }
        _ => None,
    }
}

#[cfg(all(test, unix))]
mod tests {
    use crate::agent::tests::tmpdir;
    use super::super::Agent;
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn memory_limit_is_checked() {
        let m = |v: &str| mem_limit(Some(v));
        assert_eq!(mem_limit(None).as_deref(), Some("4G"));
        assert_eq!(m("off"), None);
        assert_eq!(m(" OFF "), None);
        for (v, want) in [("8G", "8G"), ("512m", "512M"), ("16384K", "16384K"), ("1T", "1T"), ("50%", "50%"), ("100%", "100%")] {
            assert_eq!(m(v).as_deref(), Some(want));
        }
        for v in ["", "4", "G", "%", "0G", "0%", "101%", "1K", "15M", "-1G", "+8G", "1.5G", "8GB", "8 G", "infinity", "8G -p PrivateNetwork=1", "8G\n", "99999999999999999999G", "18446744073709551615T", "2000T", "8é"] {
            assert_eq!(m(v).as_deref(), Some(if v == "8G\n" { "8G" } else { "4G" }), "{:?}", v);
        }
    }

    #[test]
    fn probe_fails_quickly_without_systemd() {
        assert!(!probe("/nonexistent/systemd-run"));
        assert!(!probe("false") && !probe("true")); // starts, but shows no limit
        let hang = tmpdir("probe").join("hang");
        std::fs::write(&hang, "#!/bin/sh\nexec sleep 30\n").unwrap();
        std::fs::set_permissions(&hang, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let t = Instant::now();
        assert!(!probe(hang.to_str().unwrap()));
        assert!(t.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn memory_notes_claim_only_what_is_known() {
        let note = |end, code| memory_note(end, "4G", &code, true).unwrap_or_default();
        assert!(note(ScopeEnd::OverLimit, Ok(137)).starts_with("the whole command was killed: over the 4G memory limit of kestrel; use fewer"));
        assert!(note(ScopeEnd::OverLimit, Ok(0)).starts_with("the whole command was killed: over"));
        assert!(note(ScopeEnd::SystemOom, Ok(-1)).contains("computer ran out"));
        assert!(note(ScopeEnd::Unknown, Ok(-1)).contains("possibly"));
        assert!(note(ScopeEnd::Unknown, Ok(1)).contains("may not have started"));
        assert_eq!(note(ScopeEnd::Unknown, Ok(2)), "");
        assert_eq!(note(ScopeEnd::Normal, Ok(-1)), "");
        assert_eq!(note(ScopeEnd::OverLimit, Err("timed out".into())), "");
    }

    /// An agent with the fuse, or None (test skipped) where there is no systemd user manager.
    fn fused(tag: &str, mem: &str) -> Option<Agent> {
        if !fuse_works() {
            eprintln!("skipped: no systemd user manager");
            return None;
        }
        let mut a = Agent::new(tmpdir(tag));
        a.mem = Some(mem.into());
        Some(a)
    }

    fn sh(a: &Agent, cmd: &str) -> Result<String, String> {
        a.bash(cmd, &AtomicBool::new(false))
    }

    #[test]
    fn fuse_kills_a_command_over_the_limit() {
        let Some(a) = fused("oom", "64M") else { return };
        let hog = "head -c 300000000 /dev/zero | tail -c 299999999 >/dev/null";
        for cmd in [format!("echo begin; {}; sleep 5", hog), format!("echo begin; ({}) || true", hog)] {
            let out = sh(&a, &cmd).unwrap_err();
            assert!(out.starts_with("begin") && out.contains("[the whole command was killed: over the 64M memory limit of kestrel;"), "{}", out);
        }
        // other ends are not blamed on memory
        assert_eq!(sh(&a, "kill -9 $$").unwrap_err(), "(no output)\n[exit code signal]");
        assert_eq!(sh(&a, "exit 137").unwrap_err(), "(no output)\n[exit code 137]");
        assert_eq!(sh(&a, "sleep 1 >/dev/null & exit 3").unwrap_err(), "(no output)\n[exit code 3]");
    }

    #[test]
    fn fuse_changes_nothing_else() {
        let Some(a) = fused("same", "256M") else { return };
        let mut plain = Agent::new(a.cwd.clone());
        plain.mem = None;
        // $$, ${HOME} and % must reach bash as written
        let state = "env | grep -v '^_=' | sort; pwd; umask; nice; ulimit -a; ulimit -Ha; grep -E '^(Uid|Gid|Groups|Cap|NoNew|Seccomp:|SigIgn|SigBlk)' /proc/self/status; readlink /proc/self/ns/*; echo \"${HOME} $HOME 50%\"; [ $$ = $(cut -d' ' -f5 /proc/$$/stat) ] && echo leader; echo err >&2; readlink /proc/$$/fd/0";
        // a service of the system (ananicy) can change the priority of one of them in between: then once more
        let mut both = (sh(&a, state).unwrap(), sh(&plain, state).unwrap());
        for _ in 0..3 {
            if both.0 != both.1 {
                both = (sh(&a, state).unwrap(), sh(&plain, state).unwrap());
            }
        }
        assert_eq!(both.0, both.1);
        let out = both.0;
        assert!(out.contains("leader\nerr\n/dev/null"), "{}", out);
        assert!(sh(&a, "cat /proc/self/cgroup").unwrap().contains("/kestrel-bash-"));
        assert!(!sh(&plain, "cat /proc/self/cgroup").unwrap().contains("/kestrel-bash-"));
    }

    #[test]
    fn stopping_kills_everything_in_the_scope() {
        let Some(mut a) = fused("stop", "256M") else { return };
        a.timeout = Duration::from_millis(700);
        let t = Instant::now();
        let out = sh(&a, "sleep 61 & echo $!; setsid sleep 62 & echo $!; sleep 63").unwrap_err();
        assert!(t.elapsed() < Duration::from_secs(5) && out.contains("timed out"), "{}", out);
        let pids: Vec<&str> = out.lines().filter(|l| l.parse::<u32>().is_ok()).collect();
        assert_eq!(pids.len(), 2, "{}", out);
        std::thread::sleep(Duration::from_millis(200));
        for p in pids {
            let cmdline = std::fs::read_to_string(format!("/proc/{}/cmdline", p)).unwrap_or_default();
            assert!(!cmdline.contains("sleep"), "{} still runs", p);
        }
    }

    /// cargo test fuse_overhead -- --ignored --nocapture
    #[test]
    #[ignore]
    fn fuse_overhead() {
        let Some(mut a) = fused("time", "4G") else { return };
        for _ in 0..2 {
            let t = Instant::now();
            for _ in 0..50 {
                sh(&a, "true").unwrap();
            }
            println!("mem {:?}: {:?} per command", a.mem, t.elapsed() / 50);
            a.mem = None;
        }
        let t = Instant::now();
        assert!(probe("systemd-run"));
        println!("probe: {:?}", t.elapsed());
    }
}
