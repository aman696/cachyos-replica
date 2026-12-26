//! The processes of a terminal, from /proc: who reads what is typed, and all that has to end with it.

use std::collections::BTreeSet;

#[cfg(unix)]
extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}
pub(super) const HUP: i32 = 1;
pub(super) const INT: i32 = 2;
pub(super) const KILL: i32 = 9;
pub(super) const CONT: i32 = 18;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Proc {
    pub(super) pid: i32,
    parent: i32,
    pub(super) group: i32,
    session: i32,
    /// With the pid: which process it is, also after the number was used again.
    start: u64,
    name: String,
}

const SHELLS: [&str; 16] = ["sh", "bash", "rbash", "dash", "ash", "busybox", "zsh", "fish", "ksh", "mksh", "csh", "tcsh", "nu", "xonsh", "elvish", "pwsh"];
/// They can have a shell behind them that is not in this list of processes, or that belongs to somebody else.
const DOORS: [&str; 17] = ["sudo", "su", "doas", "run0", "pkexec", "login", "ssh", "mosh-client", "tmux: client", "screen", "script", "docker", "podman", "distrobox", "toolbox", "machinectl", "nsenter"];

impl Proc {
    fn read(pid: i32) -> Option<Proc> {
        let stat = std::fs::read_to_string(format!("/proc/{}/stat", pid)).ok()?;
        // "PID (NAME) STATE ...": the name may have brackets too
        let (head, rest) = stat.rsplit_once(") ")?;
        let f: Vec<&str> = rest.split(' ').collect();
        let n = |i: usize| f.get(i).and_then(|v| v.parse::<i32>().ok());
        if matches!(f[0], "Z" | "X") {
            return None; // it only waits to be collected
        }
        Some(Proc { pid, parent: n(1)?, group: n(2)?, session: n(3)?, start: f.get(19)?.parse().ok()?, name: head.split_once('(')?.1.to_string() })
    }

    /// Does it take commands from the keyboard? `bash -c X` and `bash FILE` do not.
    fn is_open_shell(&self) -> bool {
        if !SHELLS.contains(&self.name.as_str()) {
            return false;
        }
        let args = std::fs::read(format!("/proc/{}/cmdline", self.pid)).unwrap_or_default();
        let args: Vec<String> = args.split(|b| *b == 0).skip(1).map(|a| String::from_utf8_lossy(a).into_owned()).filter(|a| !a.is_empty()).collect();
        let runs_text = args.iter().any(|a| a.starts_with('-') && !a.starts_with("--") && a.contains('c'));
        !runs_text && args.first().is_none_or(|a| a.starts_with(['-', '+']))
    }

    /// False if it has ended or belongs to somebody else.
    pub(super) fn signal(&self, sig: i32) -> bool {
        #[cfg(unix)]
        {
            // SAFETY: plain numbers.
            Proc::read(self.pid).is_some_and(|now| now.start == self.start) && unsafe { kill(self.pid, sig) } == 0
        }
        #[cfg(not(unix))]
        {
            let _ = sig;
            if self.pid > 1 {
                crate::sys::kill_group_hard(self.pid as u32);
                true
            } else {
                false
            }
        }
    }
}

/// A signal for a whole process group.
pub(super) fn signal_group(group: i32, sig: i32) {
    #[cfg(unix)]
    if group > 1 {
        // SAFETY: plain numbers.
        unsafe { kill(-group, sig) };
    }
    #[cfg(not(unix))]
    {
        let _ = sig;
        if group > 1 {
            crate::sys::kill_group_hard(group as u32);
        }
    }
}

/// Everything in this session, and what its processes have started outside of it.
pub(super) fn members(session: i32) -> Vec<Proc> {
    let numbers = std::fs::read_dir("/proc").into_iter().flatten().flatten().filter_map(|e| e.file_name().to_str()?.parse().ok());
    let mut rest: Vec<Proc> = numbers.filter_map(Proc::read).collect();
    let (mut found, mut pids): (Vec<Proc>, BTreeSet<i32>) = (Vec::new(), BTreeSet::from([session]));
    loop {
        let (new, others): (Vec<Proc>, Vec<Proc>) = rest.into_iter().partition(|p| p.session == session || pids.contains(&p.parent));
        if new.is_empty() {
            return found;
        }
        pids.extend(new.iter().map(|p| p.pid));
        found.extend(new);
        rest = others;
    }
}

/// Can a shell get what is typed now? Also if nobody knows. `group`: the one in the foreground.
pub(super) fn shell_reads(all: &[Proc], group: Option<i32>) -> bool {
    let mut front = all.iter().filter(|p| Some(p.group) == group).peekable();
    front.peek().is_none() || front.any(|p| p.is_open_shell() || DOORS.contains(&p.name.as_str()))
}

/// Is there a shell at all that takes commands?
pub(super) fn has_shell(all: &[Proc]) -> bool {
    all.iter().any(Proc::is_open_shell)
}
