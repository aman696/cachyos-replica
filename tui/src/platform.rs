//! Cross-platform helpers for Unix and Windows builds of kestrel.
//!
//! Used incrementally while porting `std::os::unix` and POSIX `extern "C"` call sites so both platforms share one code
//! path with zero extra crates. On Windows, Linux-only features (KVM/Tor VMs, Hyprland computer use, ALSA mic, systemd
//! memory scopes) remain disabled while chat, `kestrel gui`, memory, dossiers, skills, packs, web search and local
//! HTTP model engines (`--port 8095`) work directly.

#![allow(dead_code)]

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

/// Open/create a file restricted to the current user (`0600` on Unix; inherited user-profile ACLs on Windows).
pub fn open_private(path: &Path, append: bool) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.write(true).create(true);
    if append {
        opts.append(true);
    } else {
        opts.truncate(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

/// Create a new private file, failing if it already exists (`0600` on Unix).
pub fn create_private_new(path: &Path) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

/// Create a directory tree restricted to the current user (`0700` on Unix).
pub fn create_private_dir(path: &Path) -> io::Result<()> {
    let mut b = DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(path)
}

/// Apply POSIX permission bits on Unix; no-op on Windows.
pub fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
    }
    #[cfg(windows)]
    {
        let _ = (path, mode);
        Ok(())
    }
}

/// Strip executable bits on Unix; no-op on Windows.
pub fn clear_exec(path: &Path) -> io::Result<()> {
    set_mode(path, 0o644)
}

/// Put a spawned child in its own process group so it can be terminated cleanly with its descendants.
pub fn own_process_group(cmd: &mut Command) -> &mut Command {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0)
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP)
    }
}

/// Terminate a process (and on Windows, its process tree).
pub fn kill_tree(child: &mut Child, force: bool) {
    #[cfg(unix)]
    {
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        let sig = if force { 9 } else { 15 };
        unsafe {
            kill(-(child.id() as i32), sig);
        }
    }
    #[cfg(windows)]
    {
        let pid = child.id().to_string();
        let mut args = vec!["/T", "/PID", &pid];
        if force {
            args.insert(0, "/F");
        }
        let _ = Command::new("taskkill").args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
}

/// User data root for kestrel (`~/.local/share/kestrel` on Unix; `%LOCALAPPDATA%\kestrel` on Windows).
pub fn data_dir() -> Option<PathBuf> {
    #[cfg(unix)]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(xdg).join("kestrel"));
        }
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share/kestrel"))
    }
    #[cfg(windows)]
    {
        std::env::var_os("LOCALAPPDATA")
            .or_else(|| std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join("AppData/Local").into_os_string()))
            .map(|p| PathBuf::from(p).join("kestrel"))
    }
}

/// Shell command runner (`bash -lc` on Unix; `cmd /C` on Windows).
pub fn shell_command(script: &str) -> Command {
    #[cfg(unix)]
    {
        let mut c = Command::new("bash");
        c.args(["-c", script]);
        c
    }
    #[cfg(windows)]
    {
        let mut c = Command::new("cmd");
        c.args(["/C", script]);
        c
    }
}

/// Default URL/file opener when no direct browser binary is found.
pub fn open_external(target: &Path) -> io::Result<Child> {
    #[cfg(unix)]
    {
        let mut c = Command::new("xdg-open");
        c.arg(target).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        own_process_group(&mut c).spawn()
    }
    #[cfg(windows)]
    {
        let mut c = Command::new("cmd");
        c.args(["/C", "start", ""]).arg(target).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        c.spawn()
    }
}

/// Whether `name` looks like a runnable script/program on the current platform.
pub fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else { return false };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(windows)]
    {
        path.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "exe" | "cmd" | "bat" | "ps1" | "com"))
    }
}

/// Read exact file slice at offset without advancing the file cursor.
pub fn read_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        file.read_at(buf, offset)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        file.seek_read(buf, offset)
    }
}

/// True on Windows (used to show clear messages for Linux-only features).
pub const IS_WINDOWS: bool = cfg!(windows);

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn private_file_and_dir_roundtrip() {
        let dir = std::env::temp_dir().join(format!("kestrel-platform-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        create_private_dir(&dir).unwrap();
        let file = dir.join("secret.txt");
        {
            use std::io::Write;
            let mut f = create_private_new(&file).unwrap();
            f.write_all(b"hello world").unwrap();
        }
        assert!(create_private_new(&file).is_err());
        let mut buf = [0u8; 5];
        let n = read_at(&File::open(&file).unwrap(), &mut buf, 6).unwrap();
        assert_eq!(&buf[..n], b"world");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
        }
        let mut all = String::new();
        File::open(&file).unwrap().read_to_string(&mut all).unwrap();
        assert_eq!(all, "hello world");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn data_dir_and_shell_work() {
        assert!(data_dir().is_some_and(|p| p.ends_with("kestrel")));
        let out = shell_command("echo kestrel-ok").output().unwrap();
        assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("kestrel-ok"));
    }
}
