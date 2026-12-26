//! A kestrel that Qwen starts itself, in `bash` or a terminal. Qwen could answer every question of it, so nobody would have
//! been asked: its screen and its page do not start, and in plain mode each question counts as answered with no.

use std::path::Path;

/// Set for all commands of Qwen.
pub(super) const MARK: &str = "KESTREL_INSIDE";

pub const WHY: &str = "This kestrel was started by a command of another kestrel, where nobody could answer its questions but Qwen. Start it in a terminal of your own.";

pub fn is_inside() -> bool {
    std::env::var_os(MARK).is_some() || below_kestrel(Path::new("/proc"), std::process::id())
}

/// Is one of the programs that started this one a kestrel? The mark alone could be taken off (`env -u`).
fn below_kestrel(proc: &Path, me: u32) -> bool {
    let parent = |pid: u32| -> Option<u32> {
        let status = std::fs::read_to_string(proc.join(pid.to_string()).join("status")).ok()?;
        status.lines().find_map(|l| l.strip_prefix("PPid:"))?.trim().parse().ok()
    };
    // a replaced binary is called "kestrel (deleted)"
    let kestrel = |pid: u32| std::fs::read_link(proc.join(pid.to_string()).join("exe")).is_ok_and(|p| p.file_name().is_some_and(|n| n == "kestrel" || n == "kestrel (deleted)"));
    std::iter::successors(parent(me), |p| parent(*p)).take_while(|p| *p > 1).take(100).any(kestrel)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_kestrel_above_is_found() {
        let d = std::env::temp_dir().join(format!("kestrel-inside-{}", std::process::id()));
        for (pid, parent, exe) in [(50, 40, "/x/kestrel"), (40, 30, "/usr/bin/env"), (30, 20, "/x/kestrel (deleted)"), (20, 1, "/usr/bin/fish"), (60, 20, "/x/kestrel"), (70, 71, "/a"), (71, 70, "/b"), (80, 81, "/x/kestrel-watch"), (81, 20, "/x/kestrel-watch")] {
            let p = d.join(pid.to_string());
            std::fs::create_dir_all(&p).unwrap();
            std::fs::write(p.join("status"), format!("Name:\tx\nPPid:\t{}\n", parent)).unwrap();
            std::os::unix::fs::symlink(exe, p.join("exe")).unwrap();
        }
        // started by the user in a shell; a loop, which /proc never has, ends as well
        for (pid, inside) in [(50, true), (40, true), (60, false), (70, false), (80, false), (99, false)] {
            assert_eq!(below_kestrel(&d, pid), inside, "{}", pid);
        }
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn commands_of_qwen_have_the_mark() {
        let a = crate::agent::Agent::new(std::env::temp_dir());
        assert_eq!(a.bash("echo \"[$KESTREL_INSIDE]\"", &false.into()).unwrap().trim(), "[1]");
    }
}
