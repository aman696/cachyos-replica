//! `bash` starts without the way to become root (setuid programs give no rights) unless the command names a program that
//! needs it. So a script cannot use sudo without anyone seeing the word. It is NOT a sandbox: files, network and
//! everything else are those of the user, and any command can still ask for root by naming sudo.

use std::sync::OnceLock;

/// Programs that are setuid, or that call sudo or a setuid program themselves.
const ROOT: &[&str] = &[
    "sudo", "sudoedit", "doas", "pkexec", "run0", "su", "sg", "newgrp", "runuser", // become somebody else
    "paru", "yay", "pikaur", "trizen", "aura", "pamac", "makepkg", "topgrade", "octopi", // packages
    "podman", "buildah", "distrobox", "toolbox", "newuidmap", "newgidmap", // user namespaces
    "mount", "umount", "fusermount", "fusermount3", "sshfs", "rclone", "gocryptfs", "encfs", "ntfs-3g", "mount.nfs", "mount.cifs",
    "passwd", "chsh", "chfn", "chage", "gpasswd", "expiry", "crontab", "ksu",
    "ping", "mtr", "traceroute", "dumpcap", "tshark", "wireshark", "nethogs", "gamescope", // rights in the file itself
];

pub(super) const NOTE: &str = "\n[kestrel: this command could not become root, because it does not name sudo itself (a script or program it started \
needs it). If root is really needed for what the user asked, run it again with `: sudo;` in front; everything else in the command stays the same]";

/// Does the command name one of them, also with a path, in quotes or inside other shell syntax?
pub(crate) fn names_root(cmd: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || "_-.+".contains(c);
    cmd.split(|c| !word(c)).any(|w| ROOT.contains(&w) || w.to_ascii_lowercase().ends_with(".appimage"))
}

/// What starts bash for this command. The program stays the same process: pid, group and stdin do not change.
#[cfg(any(not(windows), test))]
pub(super) fn bash(cmd: &str) -> &'static [&'static str] {
    static SETPRIV: OnceLock<bool> = OnceLock::new();
    let works = || *SETPRIV.get_or_init(|| super::memory_limit::ask(std::process::Command::new("setpriv").args(["--no-new-privs", "true"])).is_some());
    if names_root(cmd) || !works() { &["bash"] } else { &["setpriv", "--no-new-privs", "bash"] }
}

/// Does the output say that a program could not become root because of this?
pub(super) fn needed(out: &str, ok: bool) -> bool {
    // the first is what sudo says; the others mean it only if the command failed
    out.contains("\"no new privileges\" flag is set")
        || !ok && ["must be setuid root", "effective uid is not 0", "newuidmap: ", "newgidmap: ", "fusermount: ", "fusermount3: ", "must be superuser"].iter().any(|s| out.contains(s))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::agent::tests::tmpdir;
    use crate::agent::Agent;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn commands_that_need_root_keep_the_way_to_it() {
        for c in ["sudo pacman -Syu", "cd x && sudo -n true", "/usr/bin/sudo id", "sh -c 'sudo id'", "echo $(doas id)", "paru -S x", "yay", "makepkg -si", "run0 id", "su -c id", "pkexec id", "./Tool-x86_64.AppImage", "podman run x", ": sudo; ./install.sh"] {
            assert!(names_root(c) && bash(c) == ["bash"], "{}", c);
        }
        for c in ["ls", "cat sudoers.md", "make -j4", "./su.sh", "grep -r pseudo .", "echo sum", "cat a@b"] {
            assert!(!names_root(c), "{}", c);
        }
    }

    #[test]
    fn root_only_with_the_word_and_told_why() {
        if bash("ls").len() == 1 {
            return eprintln!("skipped: no setpriv");
        }
        let d = tmpdir("root");
        // sudo of the test: says what the real one says
        std::fs::write(d.join("install.sh"), "if grep -q 'NoNewPrivs:.1' /proc/self/status; then echo 'sudo: The \"no new privileges\" flag is set, which prevents sudo from running as root.'; exit 1; fi; echo is root\n").unwrap();
        let mut a = Agent::new(d);
        for mem in [None, Some("256M".to_string())] {
            a.mem = mem;
            let sh = |c: &str| a.bash(c, &AtomicBool::new(false));
            let out = sh("bash install.sh").unwrap_err();
            assert!(out.contains(NOTE) && out.ends_with("[exit code 1]"), "{}", out);
            assert_eq!(sh(": sudo; bash install.sh").unwrap(), "is root\n");
            assert_eq!(sh("echo 'fusermount3: x'").unwrap(), "fusermount3: x\n");
            assert_eq!(sh("echo ${HOME}; [ $$ = $(cut -d' ' -f5 /proc/$$/stat) ] && echo leader").unwrap(), format!("{}\nleader\n", std::env::var("HOME").unwrap()));
        }
    }
}
