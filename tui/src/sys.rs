//! Small cross-platform OS layer so kestrel builds and runs on both Linux and Windows
//! without adding external crates or changing Linux behavior.

use std::borrow::Cow;
use std::ffi::OsStr;
use std::fs::{self, DirBuilder, File, Metadata, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;

// ---------- Directory / file creation & permissions ----------

pub fn create_private_dir(path: &Path) -> io::Result<()> {
    let b = DirBuilder::new();
    #[cfg(unix)]
    let b = {
        use std::os::unix::fs::DirBuilderExt;
        let mut b = b;
        b.mode(0o700);
        b
    };
    b.create(path)
}

pub fn create_private_dir_all(path: &Path) -> io::Result<()> {
    let mut b = DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(path)
}

pub fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    match create_private_dir(dir) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    let m = fs::symlink_metadata(dir)?;
    if !m.is_dir() {
        return Err(io::Error::other("is not a folder (links are not followed)"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if m.permissions().mode() & 0o077 != 0 {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

pub fn set_mode(opts: &mut OpenOptions, mode: u32) -> &mut OpenOptions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(mode);
    }
    #[cfg(not(unix))]
    let _ = mode;
    opts
}

pub fn set_path_mode(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
    }
    #[cfg(not(unix))]
    {
        if mode & 0o200 != 0 {
            if let Ok(m) = fs::metadata(path) {
                let mut perms = m.permissions();
                if perms.readonly() {
                    perms.set_readonly(false);
                    return fs::set_permissions(path, perms);
                }
            }
        }
        Ok(())
    }
}

pub fn set_file_mode(f: &File, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        f.set_permissions(fs::Permissions::from_mode(mode))
    }
    #[cfg(not(unix))]
    {
        let _ = (f, mode);
        Ok(())
    }
}

pub fn is_executable(m: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        m.is_file() && m.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        m.is_file()
    }
}

/// On Unix, check exact mode bits; on Windows always returns true.
pub fn owner_only_exec(m: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        m.permissions().mode() & 0o100 != 0
    }
    #[cfg(not(unix))]
    {
        m.is_file()
    }
}

/// Whether `p` is owned by us (or root) and not world-writable.
pub fn is_safe_program(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let me = fs::metadata("/proc/self").map(|m| m.uid()).unwrap_or(0);
        let safe = |q: &Path| fs::metadata(q).is_ok_and(|m| (m.uid() == me || m.uid() == 0) && m.permissions().mode() & 0o002 == 0);
        safe(p) && p.parent().is_none_or(safe)
    }
    #[cfg(not(unix))]
    {
        p.is_file()
    }
}

pub fn file_stamp(m: &Metadata) -> (i64, i64, u64, u64) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (m.mtime(), m.mtime_nsec(), m.len(), m.ino())
    }
    #[cfg(not(unix))]
    {
        let d = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).unwrap_or_default();
        (d.as_secs() as i64, d.subsec_nanos() as i64, m.len(), 0)
    }
}

/// Approximate ctime in seconds since Unix epoch (on Windows: max of created and modified).
pub fn ctime_secs(m: &Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        m.ctime().max(0) as u64
    }
    #[cfg(not(unix))]
    {
        let secs = |t: io::Result<std::time::SystemTime>| t.ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
        secs(m.created()).max(secs(m.modified()))
    }
}

/// Open a regular file without following symlinks (best-effort on Windows) and without blocking on FIFOs.
pub fn open_nofollow_read(path: &Path) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(0o400_000 | 0o4000); // O_NOFOLLOW | O_NONBLOCK
    }
    #[cfg(windows)]
    {
        if fs::symlink_metadata(path)?.file_type().is_symlink() {
            return Err(io::Error::other("symlinks are not followed"));
        }
    }
    opts.open(path)
}

/// Open or create a lock file safely without following symlinks.
pub fn open_lock_file(path: &Path) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(0o400_000 | 0o4000 | 0o2_000_000); // O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC
    }
    #[cfg(windows)]
    {
        if let Ok(m) = fs::symlink_metadata(path) {
            if m.file_type().is_symlink() {
                return Err(io::Error::other("symlinks are not followed"));
            }
        }
    }
    opts.open(path)
}

/// Open a regular file and verify it still resolves to `real`.
pub fn open_regular_exact(real: &Path) -> Option<(File, Metadata)> {
    if !fs::symlink_metadata(real).ok()?.is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let f = File::options().read(true).custom_flags(0o4000).open(real).ok()?; // O_NONBLOCK
        let m = f.metadata().ok().filter(Metadata::is_file)?;
        let opened = fs::read_link(format!("/proc/self/fd/{}", std::os::fd::AsRawFd::as_raw_fd(&f))).ok()?;
        (opened == real).then_some((f, m))
    }
    #[cfg(not(unix))]
    {
        let f = File::options().read(true).open(real).ok()?;
        let m = f.metadata().ok().filter(Metadata::is_file)?;
        let canon = real.canonicalize().ok()?;
        let target = canon.to_string_lossy();
        let real_s = real.to_string_lossy();
        (canon == real || target.strip_prefix(r"\\?\") == Some(real_s.as_ref())).then_some((f, m))
    }
}

pub fn read_at(f: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        f.read_at(buf, offset)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        f.seek_read(buf, offset)
    }
}

pub fn write_all_at(f: &File, mut buf: &[u8], mut offset: u64) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        f.write_all_at(buf, offset)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        while !buf.is_empty() {
            let n = f.seek_write(buf, offset)?;
            if n == 0 {
                return Err(io::Error::new(io::ErrorKind::WriteZero, "failed to write whole buffer"));
            }
            buf = &buf[n..];
            offset += n as u64;
        }
        Ok(())
    }
}

pub fn os_str_bytes(s: &OsStr) -> Cow<'_, [u8]> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Cow::Borrowed(s.as_bytes())
    }
    #[cfg(not(unix))]
    {
        Cow::Borrowed(s.as_encoded_bytes())
    }
}

pub fn path_from_bytes(b: &[u8]) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        PathBuf::from(OsStr::from_bytes(b))
    }
    #[cfg(not(unix))]
    {
        PathBuf::from(String::from_utf8_lossy(b).into_owned())
    }
}

pub fn symlink_same(target: &Path, to: &Path, _is_dir: bool) -> io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, to)
    }
    #[cfg(windows)]
    {
        if _is_dir {
            std::os::windows::fs::symlink_dir(target, to)
        } else {
            std::os::windows::fs::symlink_file(target, to)
        }
    }
}

// ---------- File locking ----------

#[cfg(unix)]
pub fn try_lock(f: &File, exclusive: bool) -> bool {
    use std::os::fd::AsRawFd;
    extern "C" {
        fn flock(fd: i32, op: i32) -> i32;
    }
    const LOCK_SH: i32 = 1;
    const LOCK_EX: i32 = 2;
    const LOCK_NB: i32 = 4;
    let kind = if exclusive { LOCK_EX } else { LOCK_SH };
    unsafe { flock(f.as_raw_fd(), kind | LOCK_NB) == 0 }
}

#[cfg(unix)]
pub fn lock_blocking(f: &File, exclusive: bool) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    extern "C" {
        fn flock(fd: i32, op: i32) -> i32;
    }
    const LOCK_SH: i32 = 1;
    const LOCK_EX: i32 = 2;
    let kind = if exclusive { LOCK_EX } else { LOCK_SH };
    if unsafe { flock(f.as_raw_fd(), kind) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(unix)]
pub fn unlock(f: &File) {
    use std::os::fd::AsRawFd;
    extern "C" {
        fn flock(fd: i32, op: i32) -> i32;
    }
    const LOCK_UN: i32 = 8;
    unsafe { flock(f.as_raw_fd(), LOCK_UN) };
}

#[cfg(windows)]
mod win_lock {
    use std::ffi::c_void;
    use std::fs::File;
    use std::io;
    use std::os::windows::io::AsRawHandle;

    #[repr(C)]
    #[derive(Default)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        h_event: *mut c_void,
    }

    const LOCKFILE_FAIL_IMMEDIATELY: u32 = 0x0000_0001;
    const LOCKFILE_EXCLUSIVE_LOCK: u32 = 0x0000_0002;
    const ERROR_LOCK_VIOLATION: i32 = 33;

    #[link(name = "kernel32")]
    extern "system" {
        fn LockFileEx(
            h_file: *mut c_void,
            dw_flags: u32,
            dw_reserved: u32,
            n_bytes_low: u32,
            n_bytes_high: u32,
            lp_overlapped: *mut Overlapped,
        ) -> i32;
        fn UnlockFileEx(
            h_file: *mut c_void,
            dw_reserved: u32,
            n_bytes_low: u32,
            n_bytes_high: u32,
            lp_overlapped: *mut Overlapped,
        ) -> i32;
    }

    pub fn try_lock(f: &File, exclusive: bool) -> bool {
        let flags = LOCKFILE_FAIL_IMMEDIATELY | if exclusive { LOCKFILE_EXCLUSIVE_LOCK } else { 0 };
        let mut ov = Overlapped::default();
        unsafe { LockFileEx(f.as_raw_handle(), flags, 0, 1, 0, &mut ov) != 0 }
    }

    pub fn lock_blocking(f: &File, exclusive: bool) -> io::Result<()> {
        let flags = if exclusive { LOCKFILE_EXCLUSIVE_LOCK } else { 0 };
        let mut ov = Overlapped::default();
        if unsafe { LockFileEx(f.as_raw_handle(), flags, 0, 1, 0, &mut ov) } != 0 {
            Ok(())
        } else {
            let e = io::Error::last_os_error();
            if e.raw_os_error() == Some(ERROR_LOCK_VIOLATION) {
                Err(io::Error::new(io::ErrorKind::WouldBlock, e))
            } else {
                Err(e)
            }
        }
    }

    pub fn unlock(f: &File) {
        let mut ov = Overlapped::default();
        unsafe {
            UnlockFileEx(f.as_raw_handle(), 0, 1, 0, &mut ov);
        }
    }
}

#[cfg(windows)]
pub use win_lock::{lock_blocking, try_lock, unlock};

// ---------- Process lifecycle & signals ----------

pub fn own_group(cmd: &mut Command) -> &mut Command {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0)
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW)
    }
}

pub fn detach_session(cmd: &mut Command) -> &mut Command {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        extern "C" {
            fn setsid() -> i32;
        }
        unsafe {
            cmd.pre_exec(|| {
                setsid();
                Ok(())
            })
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS)
    }
}

/// On Unix, replaces this process. On Windows, runs `cmd` and exits with its status code.
pub fn exec_replace(cmd: &mut Command) -> io::Error {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.exec()
    }
    #[cfg(not(unix))]
    {
        match cmd.status() {
            Ok(s) => std::process::exit(s.code().unwrap_or(1)),
            Err(e) => e,
        }
    }
}

pub fn kill_group_hard(pid: u32) {
    if pid <= 1 {
        return;
    }
    #[cfg(unix)]
    {
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        unsafe { kill(-(pid as i32), 9) };
    }
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

pub fn kill_group_term(pid: u32) {
    if pid <= 1 {
        return;
    }
    #[cfg(unix)]
    {
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        unsafe { kill(-(pid as i32), 15) };
    }
    #[cfg(windows)]
    {
        // Graceful stop without /F first.
        let _ = Command::new("taskkill")
            .args(["/T", "/PID", &pid.to_string()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

pub fn pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(unix)]
    {
        let stat = fs::read_to_string(format!("/proc/{}/stat", pid)).unwrap_or_default();
        stat.rsplit_once(") ").is_some_and(|(_, r)| !r.starts_with(['Z', 'X']))
    }
    #[cfg(windows)]
    {
        win_proc::pid_alive(pid)
    }
}

pub fn process_start_time(pid: u32) -> Option<u64> {
    #[cfg(unix)]
    {
        let stat = fs::read_to_string(format!("/proc/{}/stat", pid)).ok()?;
        let rest = stat.rsplit_once(')')?.1;
        rest.split_whitespace().nth(19)?.parse().ok()
    }
    #[cfg(windows)]
    {
        win_proc::start_time(pid)
    }
}

pub fn is_same_user(pid: u32) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let uid = |p: &str| fs::metadata(format!("/proc/{}", p)).map(|m| m.uid());
        matches!((uid(&pid.to_string()), uid("self")), (Ok(a), Ok(b)) if a == b)
    }
    #[cfg(windows)]
    {
        win_proc::can_query_process(pid)
    }
}

#[cfg(unix)]
pub fn install_stop_handler(flag: &'static AtomicBool) {
    static mut TARGET: Option<&'static AtomicBool> = None;
    extern "C" fn on_sig(_sig: i32) {
        if let Some(f) = unsafe { TARGET } {
            f.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }
    extern "C" {
        fn signal(signum: i32, handler: extern "C" fn(i32)) -> usize;
    }
    unsafe {
        TARGET = Some(flag);
        signal(15, on_sig); // SIGTERM
        signal(1, on_sig);  // SIGHUP
        signal(2, on_sig);  // SIGINT
    }
}

#[cfg(windows)]
pub fn install_stop_handler(flag: &'static AtomicBool) {
    use std::sync::OnceLock;
    static TARGET: OnceLock<&'static AtomicBool> = OnceLock::new();
    let _ = TARGET.set(flag);

    #[link(name = "kernel32")]
    extern "system" {
        fn SetConsoleCtrlHandler(handler: extern "system" fn(u32) -> i32, add: i32) -> i32;
    }

    extern "system" fn on_ctrl(_ctrl_type: u32) -> i32 {
        if let Some(f) = TARGET.get() {
            f.store(true, std::sync::atomic::Ordering::SeqCst);
            1
        } else {
            0
        }
    }

    unsafe {
        SetConsoleCtrlHandler(on_ctrl, 1);
    }
}

// ---------- Windows process, memory, power, RNG helpers ----------

#[cfg(windows)]
mod win_proc {
    use std::ffi::c_void;

    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;

    #[repr(C)]
    #[derive(Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(desired_access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn CloseHandle(handle: *mut c_void) -> i32;
        fn GetExitCodeProcess(process: *mut c_void, exit_code: *mut u32) -> i32;
        fn GetProcessTimes(
            process: *mut c_void,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
    }

    pub fn pid_alive(pid: u32) -> bool {
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return false;
            }
            let mut code: u32 = 0;
            let ok = GetExitCodeProcess(h, &mut code) != 0;
            CloseHandle(h);
            ok && code == STILL_ACTIVE
        }
    }

    pub fn start_time(pid: u32) -> Option<u64> {
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return None;
            }
            let (mut c, mut e, mut k, mut u) = (FileTime::default(), FileTime::default(), FileTime::default(), FileTime::default());
            let ok = GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) != 0;
            CloseHandle(h);
            ok.then_some(((c.high as u64) << 32) | (c.low as u64))
        }
    }

    pub fn can_query_process(pid: u32) -> bool {
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return false;
            }
            CloseHandle(h);
            true
        }
    }

    #[repr(C)]
    struct ProcessEntry32W {
        dw_size: u32,
        cnt_usage: u32,
        th32_process_id: u32,
        th32_default_heap_id: usize,
        th32_module_id: u32,
        cnt_threads: u32,
        th32_parent_process_id: u32,
        pc_pri_class_base: i32,
        dw_flags: u32,
        sz_exe_file: [u16; 260],
    }

    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    const INVALID_HANDLE_VALUE: isize = -1;

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> *mut c_void;
        fn Process32FirstW(h_snapshot: *mut c_void, lppe: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(h_snapshot: *mut c_void, lppe: *mut ProcessEntry32W) -> i32;
    }

    pub fn process_relations() -> (std::collections::HashMap<u32, Vec<u32>>, std::collections::HashMap<u32, u32>) {
        let mut kids: std::collections::HashMap<u32, Vec<u32>> = std::collections::HashMap::new();
        let mut parents: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap as isize == INVALID_HANDLE_VALUE || snap.is_null() {
                return (kids, parents);
            }
            let mut pe: ProcessEntry32W = std::mem::zeroed();
            pe.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;
            if Process32FirstW(snap, &mut pe) != 0 {
                loop {
                    kids.entry(pe.th32_parent_process_id).or_default().push(pe.th32_process_id);
                    parents.insert(pe.th32_process_id, pe.th32_parent_process_id);
                    if Process32NextW(snap, &mut pe) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snap);
        }
        (kids, parents)
    }

    #[repr(C)]
    struct MemoryStatusEx {
        dw_length: u32,
        dw_memory_load: u32,
        ull_total_phys: u64,
        ull_avail_phys: u64,
        ull_total_page_file: u64,
        ull_avail_page_file: u64,
        ull_total_virtual: u64,
        ull_avail_virtual: u64,
        ull_avail_extended_virtual: u64,
    }

    #[repr(C)]
    struct SystemPowerStatus {
        ac_line_status: u8,
        battery_flag: u8,
        battery_life_percent: u8,
        system_status_flag: u8,
        battery_life_time: u32,
        battery_full_life_time: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalMemoryStatusEx(lp_buffer: *mut MemoryStatusEx) -> i32;
        fn GetSystemPowerStatus(lp_system_power_status: *mut SystemPowerStatus) -> i32;
    }

    pub fn mem_available() -> u64 {
        unsafe {
            let mut st: MemoryStatusEx = std::mem::zeroed();
            st.dw_length = std::mem::size_of::<MemoryStatusEx>() as u32;
            if GlobalMemoryStatusEx(&mut st) != 0 { st.ull_avail_phys } else { 0 }
        }
    }

    pub fn on_battery() -> bool {
        unsafe {
            let mut st: SystemPowerStatus = std::mem::zeroed();
            GetSystemPowerStatus(&mut st) != 0 && st.ac_line_status == 0
        }
    }

    #[link(name = "bcrypt")]
    extern "system" {
        fn BCryptGenRandom(h_algorithm: *mut c_void, pb_buffer: *mut u8, cb_buffer: u32, dw_flags: u32) -> i32;
    }

    pub fn random_bytes(buf: &mut [u8]) -> std::io::Result<()> {
        const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
        let status = unsafe { BCryptGenRandom(std::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
        if status == 0 { Ok(()) } else { Err(std::io::Error::other(format!("BCryptGenRandom failed: {status}"))) }
    }
}

#[cfg(windows)]
pub use win_proc::{mem_available, on_battery, process_relations, random_bytes};

#[cfg(not(windows))]
pub fn mem_available() -> u64 {
    let t = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let kib = t.lines().find_map(|l| l.strip_prefix("MemAvailable:")).and_then(|l| l.split_whitespace().next()?.parse::<u64>().ok());
    kib.unwrap_or(0) * 1024
}

#[cfg(not(windows))]
pub fn random_bytes(buf: &mut [u8]) -> io::Result<()> {
    use std::io::Read;
    File::open("/dev/urandom").and_then(|mut f| f.read_exact(buf))
}

// ---------- Standard user directories ----------

pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| {
            #[cfg(windows)]
            {
                std::env::var_os("USERPROFILE")
            }
            #[cfg(not(windows))]
            {
                None
            }
        })
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

pub fn data_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(d));
    }
    #[cfg(windows)]
    {
        if let Some(d) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(d));
        }
        home_dir().map(|h| h.join("AppData").join("Local"))
    }
    #[cfg(not(windows))]
    {
        home_dir().map(|h| h.join(".local/share"))
    }
}

pub fn cache_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(d));
    }
    #[cfg(windows)]
    {
        data_dir().map(|d| d.join("kestrel-cache")).or_else(|| Some(std::env::temp_dir()))
    }
    #[cfg(not(windows))]
    {
        home_dir().map(|h| h.join(".cache"))
    }
}

pub fn runtime_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(d));
    }
    #[cfg(windows)]
    {
        let d = data_dir().map(|p| p.join("kestrel").join("run"))?;
        let _ = fs::create_dir_all(&d);
        Some(d)
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Find an executable `name` on PATH (honoring `PATHEXT` on Windows).
pub fn find_on_path_in(path: &OsStr, name: &str) -> Option<PathBuf> {
    #[cfg(unix)]
    {
        std::env::split_paths(path)
            .filter(|d| d.is_absolute())
            .map(|d| d.join(name))
            .find(|p| p.metadata().is_ok_and(|m| is_executable(&m)))
    }
    #[cfg(windows)]
    {
        let has_ext = Path::new(name).extension().is_some();
        let exts: Vec<String> = if has_ext {
            vec![String::new()]
        } else {
            let pe = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
            std::iter::once(String::new())
                .chain(pe.split(';').filter(|e| !e.is_empty()).map(str::to_string))
                .collect()
        };
        for dir in std::env::split_paths(path).filter(|d| d.is_absolute()) {
            for ext in &exts {
                let p = dir.join(format!("{name}{ext}"));
                if p.metadata().is_ok_and(|m| m.is_file()) {
                    return Some(p);
                }
            }
        }
        None
    }
}

/// Find TCP listening PIDs on Windows using `netstat -ano -p TCP`.
#[cfg(windows)]
pub fn windows_tcp_listeners(port: u16) -> (Option<u32>, Vec<String>) {
    let Ok(out) = Command::new("netstat").args(["-ano"]).output() else {
        return (None, Vec::new());
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut owners = Vec::new();
    let mut wide = Vec::new();
    for line in text.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 5 || !cols[0].eq_ignore_ascii_case("TCP") || !cols[3].eq_ignore_ascii_case("LISTENING") {
            continue;
        }
        let Some((addr, pstr)) = cols[1].rsplit_once(':') else { continue };
        let Ok(pnum) = pstr.parse::<u16>() else { continue };
        if pnum != port {
            continue;
        }
        if let Ok(pid) = cols[4].parse::<u32>() {
            owners.push(pid);
            if addr != "127.0.0.1" && addr != "[::1]" {
                wide.push(format!("{addr}:{pnum}"));
            }
        }
    }
    (owners.into_iter().min(), wide)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn random_bytes_produces_non_trivial_output() {
        let (mut a, mut b) = ([0u8; 32], [0u8; 32]);
        random_bytes(&mut a).unwrap();
        random_bytes(&mut b).unwrap();
        assert_ne!(a, b);
        assert_ne!(a, [0u8; 32]);
    }

    #[test]
    fn mem_and_process_info_work() {
        assert!(mem_available() > 0);
        let me = std::process::id();
        assert!(pid_alive(me));
        assert!(process_start_time(me).is_some());
        assert!(is_same_user(me));
        assert!(!pid_alive(0));
    }

    #[test]
    fn dirs_and_file_ops_work() {
        assert!(home_dir().is_some());
        assert!(data_dir().is_some());
        assert!(cache_dir().is_some());
        let dir = std::env::temp_dir().join(format!("kestrel-sys-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        create_private_dir_all(&dir).unwrap();
        ensure_private_dir(&dir).unwrap();
        let file = dir.join("test.bin");
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create(true).truncate(true);
        let mut f = set_mode(&mut opts, 0o600).open(&file).unwrap();
        f.write_all(b"hello world").unwrap();
        drop(f);

        let f = open_lock_file(&file).unwrap();
        assert!(try_lock(&f, true));
        write_all_at(&f, b"WORLD", 6).unwrap();
        let mut buf = [0u8; 11];
        assert_eq!(read_at(&f, &mut buf, 0).unwrap(), 11);
        assert_eq!(&buf, b"hello WORLD");
        unlock(&f);
        drop(f);

        let (rf, m) = open_regular_exact(&file).unwrap();
        drop(rf);
        assert_eq!(m.len(), 11);
        assert!(ctime_secs(&m) > 0);
        assert_eq!(file_stamp(&m).2, 11);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn path_lookup_works() {
        let path = std::env::var_os("PATH").unwrap();
        #[cfg(windows)]
        assert!(find_on_path_in(&path, "cmd").is_some());
        #[cfg(unix)]
        assert!(find_on_path_in(&path, "sh").is_some());
        assert!(find_on_path_in(&path, "definitely-no-such-kestrel-bin-xyz").is_none());
    }
}
