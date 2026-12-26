//! Text of PDFs, with the system's `pdftotext`. The PDF is untrusted: the child gets no network, a bare environment, a time limit and
//! an output limit, its whole process group is killed at the end, and its text is cleaned like all other foreign text.

use crate::sanitize;
use crate::web::Group;
use std::ffi::OsStr;
use std::io::{ErrorKind, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

pub const WEB_CAP: usize = 12 * 1024 * 1024;
pub const FILE_CAP: u64 = 32 * 1024 * 1024;
/// Most characters of text taken from one PDF: more than 500 dense pages.
pub const TEXT_KEEP: usize = 2_000_000;
pub const MAGIC: &[u8] = b"%PDF-";
pub const NO_TEXT: &str = "PDF has no selectable text (likely scanned images)";
pub const NOT_INSTALLED: &str = "cannot read PDF: pdftotext is not installed";

/// Wall-time limit of one pdftotext run.
const LIMIT: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(50);
/// Fewer visible characters than this is not a text PDF.
const MIN_TEXT: usize = 40;

/// `pdftotext` on PATH (absolute folders only).
pub fn find_bin() -> Option<String> {
    crate::web::on_path("pdftotext")?.to_str().map(str::to_string)
}

/// Text of a PDF in memory. `bin` None: look for pdftotext on PATH.
pub fn extract_bytes(data: &[u8], cancel: &AtomicBool, bin: Option<&str>) -> Result<String, String> {
    if data.len() > WEB_CAP {
        return Err(format!("PDF is too large (limit {} MiB)", WEB_CAP >> 20));
    }
    run(OsStr::new("-"), Some(data), cancel, bin, LIMIT)
}

/// Text of a PDF file. `bin` None: look for pdftotext on PATH.
pub fn extract_file(path: &Path, cancel: &AtomicBool, bin: Option<&str>) -> Result<String, String> {
    extract_file_in(&std::env::current_dir().unwrap_or_default(), path, cancel, bin)
}

/// `path` is made absolute with `cwd`: the child runs in `/`, and a name like `-x.pdf` must not look like an option.
fn extract_file_in(cwd: &Path, path: &Path, cancel: &AtomicBool, bin: Option<&str>) -> Result<String, String> {
    let path = cwd.join(path);
    let meta = path.metadata().map_err(|e| format!("cannot read PDF: {}", e))?;
    if !meta.is_file() {
        return Err("cannot read PDF: not a regular file".into());
    }
    if meta.len() > FILE_CAP {
        return Err(format!("PDF is too large (limit {} MiB)", FILE_CAP >> 20));
    }
    run(path.as_os_str(), None, cancel, bin, LIMIT)
}

/// `bin` without network and without a way to more rights, where this computer allows that (user namespaces), else as it
/// is. It stays the same process: pid, group, stdin and files do not change. The caller sets the rest of its environment.
pub(crate) fn offline(bin: &str) -> Command {
    #[cfg(not(windows))]
    {
        static WORKS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        const PRE: [&str; 6] = ["--map-current-user", "--net", "--", "/usr/bin/setpriv", "--no-new-privs", "--"];
        let wrapped = |bin: &str| {
            let mut c = Command::new("/usr/bin/unshare");
            c.args(PRE).arg(bin);
            c
        };
        let probe = || wrapped("true").current_dir("/").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
        if *WORKS.get_or_init(probe) { wrapped(bin) } else { Command::new(bin) }
    }
    #[cfg(windows)]
    {
        Command::new(bin)
    }
}

/// Can it be started? `offline` would only tell by an exit code.
fn runnable(bin: &str) -> Result<(), String> {
    match std::fs::metadata(bin) {
        Err(_) => Err(NOT_INSTALLED.into()),
        Ok(m) if !crate::sys::is_executable(&m) => Err("cannot run pdftotext: not an executable file".into()),
        Ok(_) => Ok(()),
    }
}

/// Run pdftotext on `input` (a path, or `-` for `data` on stdin). No thread is joined: something may still hold its pipe.
fn run(input: &OsStr, data: Option<&[u8]>, cancel: &AtomicBool, bin: Option<&str>, limit: Duration) -> Result<String, String> {
    let bin = bin.map(str::to_string).or_else(find_bin).ok_or(NOT_INSTALLED)?;
    runnable(&bin)?;
    let t0 = Instant::now();
    let mut cmd = offline(&bin);
    cmd.args(["-layout", "-enc", "UTF-8", "-nopgbrk"])
        .arg(input)
        .arg("-")
        .env_clear()
        .envs([("PATH", "/usr/bin:/bin"), ("HOME", "/nonexistent")])
        .stdin(if data.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(not(windows))]
    cmd.current_dir("/");
    let child = crate::sys::own_group(&mut cmd)
        .spawn()
        .map_err(|e| if e.kind() == ErrorKind::NotFound { NOT_INSTALLED.to_string() } else { format!("cannot run pdftotext: {}", e) })?;
    let mut group = Group(child);
    if let (Some(mut si), Some(data)) = (group.0.stdin.take(), data.map(<[u8]>::to_vec)) {
        // A broken pipe only means that the child has read enough.
        std::thread::spawn(move || si.write_all(&data));
    }
    let mut so = group.0.stdout.take().unwrap();
    let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(4);
    std::thread::spawn(move || {
        let mut buf = [0; 16 * 1024];
        loop {
            match so.read(&mut buf) {
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Ok(n) if n > 0 && tx.send(buf[..n].to_vec()).is_ok() => {}
                _ => break,
            }
        }
    });
    let mut se = group.0.stderr.take().unwrap();
    let (etx, erx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut v = Vec::new();
        let _ = se.by_ref().take(4096).read_to_end(&mut v);
        let _ = etx.send(v);
        // Read on, so that a child with many warnings does not block.
        let _ = std::io::copy(&mut se, &mut std::io::sink());
    });

    let mut out = Vec::new();
    // Add output; true once there is more than we keep: a UTF-8 character has at most 4 bytes.
    let mut full = |c: &[u8]| {
        out.extend_from_slice(c);
        out.len() > 4 * TEXT_KEEP
    };
    let ok = loop {
        if cancel.load(Ordering::SeqCst) {
            return Err("stopped".into());
        }
        if t0.elapsed() >= limit {
            return Err(format!("cannot read PDF: pdftotext timed out after {} s", limit.as_secs_f32()));
        }
        match rx.recv_timeout(POLL) {
            Ok(c) if full(&c) => break true,
            Ok(_) => {}
            Err(e) => {
                // Without the end of the output (Timeout), a process it started still holds the pipe.
                if let Some(ok) = exited(&group) {
                    break ok;
                }
                if e == RecvTimeoutError::Disconnected {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
    };
    drop(group);
    // What was still in the pipe; the kill has closed it.
    while t0.elapsed() < limit {
        match rx.recv_timeout(POLL) {
            Ok(c) if !full(&c) => {}
            _ => break,
        }
    }
    // Cut after cleaning: callers see by the length TEXT_KEEP that something is missing.
    let text: String = sanitize::clean(&String::from_utf8_lossy(&out)).chars().take(TEXT_KEEP).collect();
    if text.chars().filter(|c| !c.is_whitespace()).take(MIN_TEXT).count() == MIN_TEXT {
        return Ok(text); // also after an error: a damaged PDF can still give text
    }
    if ok {
        return Err(NO_TEXT.into());
    }
    let err = sanitize::clean(&String::from_utf8_lossy(&erx.recv_timeout(4 * POLL).unwrap_or_default()));
    let mut lines = err.lines().map(str::trim).filter(|l| !l.is_empty());
    // Warnings can come before the line that matters.
    let line = lines.clone().find(|l| l.contains("Incorrect password")).or_else(|| lines.next()).unwrap_or("pdftotext failed");
    Err(format!("cannot read PDF: {}", line.chars().take(160).collect::<String>()))
}

/// Some(success) once the group's leader has ended. On Unix it is not reaped, so `Group` can still kill the group by its id.
pub(crate) fn exited(g: &Group) -> Option<bool> {
    #[cfg(unix)]
    {
        extern "C" {
            fn waitid(idtype: i32, id: u32, info: *mut i32, options: i32) -> i32;
        }
        const P_PID: i32 = 1;
        const WNOHANG_WEXITED_WNOWAIT: i32 = 1 | 4 | 0x0100_0000;
        // siginfo_t of 64-bit Linux, 128 bytes: si_signo is [0] (0: still running), si_code [2], si_status [6].
        #[repr(align(8))]
        struct Info([i32; 32]);
        let mut i = Info([0; 32]);
        let r = unsafe { waitid(P_PID, g.0.id(), i.0.as_mut_ptr(), WNOHANG_WEXITED_WNOWAIT) };
        const CLD_EXITED: i32 = 1;
        (r != 0 || i.0[0] != 0).then_some(r == 0 && i.0[2] == CLD_EXITED && i.0[6] == 0)
    }
    #[cfg(not(unix))]
    {
        let _ = g;
        None
    }
}

/// A fake `pdftotext` for the tests, so they need no poppler.
#[cfg(all(test, unix))]
pub(crate) mod testutil {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};

    /// Folder with a fake `pdftotext`; removed on drop.
    pub(crate) struct FakePdf(pub(crate) PathBuf);

    impl FakePdf {
        /// `name` must be unique among the tests. The bash `script` can use $D, the folder of the fake.
        pub(crate) fn new(name: &str, script: &str) -> FakePdf {
            let d = std::env::temp_dir().join(format!("kestrel-pdf-{}-{}", name, std::process::id()));
            std::fs::create_dir_all(&d).unwrap();
            // Written by a child process: a write handle inherited by another test's fork would give "text file busy".
            let mut c = Command::new("tee").arg(d.join("pdftotext")).stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
            write!(c.stdin.take().unwrap(), "#!/usr/bin/env bash\nD='{}'\n{}\n", d.display(), script).unwrap();
            assert!(c.wait().unwrap().success());
            std::fs::set_permissions(d.join("pdftotext"), std::fs::Permissions::from_mode(0o755)).unwrap();
            FakePdf(d)
        }

        pub(crate) fn bin(&self) -> String {
            self.0.join("pdftotext").display().to_string()
        }
    }

    impl Drop for FakePdf {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::testutil::FakePdf;
    use super::*;
    use std::os::unix::ffi::OsStrExt;

    static GO: AtomicBool = AtomicBool::new(false);
    const LINE: &str = "The quick brown fox jumps over the lazy dog, twice.";
    /// Starts a grandchild that holds the pipes, and notes both pids.
    const KID: &str = "sleep 60 & echo $! > $D/kid; echo $$ > $D/pid";

    fn read(f: &FakePdf, name: &str) -> String {
        std::fs::read_to_string(f.0.join(name)).unwrap_or_default()
    }

    fn bytes(f: &FakePdf, data: &[u8]) -> Result<String, String> {
        extract_bytes(data, &GO, Some(&f.bin()))
    }

    /// The process whose pid is in file `name` is gone (or a zombie waiting for init).
    fn dead(f: &FakePdf, name: &str) -> bool {
        let pid = read(f, name).trim().to_string();
        assert!(!pid.is_empty(), "no pid in {}", name);
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(3) {
            match std::fs::read_to_string(format!("/proc/{}/stat", pid)) {
                Err(_) => return true,
                Ok(s) if s.contains(") Z ") => return true,
                _ => std::thread::sleep(Duration::from_millis(20)),
            }
        }
        false
    }

    #[test]
    fn bytes_go_to_stdin_with_exact_arguments() {
        let f = FakePdf::new("bytes", &format!("printf '%s\\n' \"$@\" > $D/args; env > $D/env; pwd > $D/cwd; cat > $D/in; echo '{}'", LINE));
        let data = b"%PDF-1.7\n\x00\xff\r\nbinary";
        assert_eq!(bytes(&f, data).unwrap(), format!("{}\n", LINE));
        assert_eq!(read(&f, "args"), "-layout\n-enc\nUTF-8\n-nopgbrk\n-\n-\n");
        assert_eq!(std::fs::read(f.0.join("in")).unwrap(), data);
        assert_eq!(read(&f, "cwd"), "/\n");
        // Only bash's own PWD, SHLVL and _ besides what we set.
        let mut env: Vec<String> = read(&f, "env").lines().filter(|l| !["PWD=", "SHLVL=", "_=", "OLDPWD="].iter().any(|k| l.starts_with(k))).map(String::from).collect();
        env.sort();
        assert_eq!(env, ["HOME=/nonexistent", "PATH=/usr/bin:/bin"]);
    }

    #[test]
    fn file_paths_are_made_absolute() {
        let f = FakePdf::new("file", &format!("printf '%s\\n' \"$@\" > $D/args; cat > $D/in; cat -- \"$5\"; echo '{}'", LINE));
        for name in [&b"a b.pdf"[..], b"-opt.pdf", b"-", b"caf\xe9.pdf"] {
            let name = Path::new(OsStr::from_bytes(name));
            let full = f.0.join(name);
            std::fs::write(&full, "FILE ").unwrap();
            for path in [name, &full] {
                assert_eq!(extract_file_in(&f.0, path, &GO, Some(&f.bin())).unwrap(), format!("FILE {}\n", LINE));
                let want = [b"-layout\n-enc\nUTF-8\n-nopgbrk\n", full.as_os_str().as_bytes(), b"\n-\n"].concat();
                assert_eq!(std::fs::read(f.0.join("args")).unwrap(), want);
                assert_eq!(read(&f, "in"), "");
            }
        }
        assert!(extract_file(&f.0.join("a b.pdf"), &GO, Some(&f.bin())).is_ok());
        assert!(extract_file(&f.0, &GO, Some(&f.bin())).unwrap_err().contains("not a regular file"));
        assert!(extract_file(&f.0.join("none.pdf"), &GO, Some(&f.bin())).unwrap_err().contains("No such file"));
    }

    #[test]
    fn the_child_has_no_network() {
        let f = FakePdf::new("offline", &format!("tail -n +3 /proc/net/dev | wc -l > $D/net; grep NoNewPrivs /proc/self/status > $D/priv; id -u > $D/id; echo '{}'", LINE));
        bytes(&f, b"%PDF-").unwrap();
        if offline("x").get_program() == "x" {
            return eprintln!("skipped: no user namespaces");
        }
        assert_eq!((read(&f, "net").trim(), read(&f, "priv").trim()), ("1", "NoNewPrivs:\t1"), "only lo");
        let me = Command::new("id").arg("-u").output().unwrap().stdout;
        assert_eq!(read(&f, "id").as_bytes(), me);
    }

    #[test]
    fn large_input_does_not_deadlock() {
        let data: Vec<u8> = (0..3 << 20).map(|i: usize| (i % 251) as u8).collect();
        // Writes more than a pipe holds, on both outputs, before it reads.
        let f = FakePdf::new("big-in", "head -c 150000 /dev/zero | tr '\\0' e >&2; head -c 150000 /dev/zero | tr '\\0' x; cat > $D/in; echo end");
        let text = bytes(&f, &data).unwrap();
        assert!(text.len() == 150_004 && text.ends_with("xend\n"), "{}", text.len());
        assert!(std::fs::read(f.0.join("in")).unwrap() == data);
        // Reads nothing: the broken pipe is no error.
        let f = FakePdf::new("early", &format!("echo '{}'", LINE));
        assert_eq!(bytes(&f, &data).unwrap(), format!("{}\n", LINE));
    }

    #[test]
    fn not_installed_and_not_runnable() {
        assert_eq!(extract_bytes(b"%PDF-", &GO, Some("/nonexistent/pdftotext")).unwrap_err(), NOT_INSTALLED);
        let f = FakePdf::new("noexec", "");
        std::fs::write(f.0.join("plain"), "x").unwrap();
        let err = extract_bytes(b"%PDF-", &GO, f.0.join("plain").to_str()).unwrap_err();
        assert!(err.starts_with("cannot run pdftotext: "), "{}", err);
    }

    #[test]
    fn too_large_is_refused_before_running() {
        let f = FakePdf::new("large", &format!("echo run >> $D/ran; echo '{}'", LINE));
        let err = bytes(&f, &vec![0; WEB_CAP + 1]).unwrap_err();
        assert!(err.contains("12 MiB"), "{}", err);
        let path = f.0.join("big.pdf");
        std::fs::File::create(&path).unwrap().set_len(FILE_CAP + 1).unwrap();
        let err = extract_file(&path, &GO, Some(&f.bin())).unwrap_err();
        assert!(err.contains("32 MiB"), "{}", err);
        assert_eq!(read(&f, "ran"), "");
        std::fs::File::create(&path).unwrap().set_len(FILE_CAP).unwrap();
        assert!(extract_file(&path, &GO, Some(&f.bin())).is_ok());
    }

    #[test]
    fn endless_output_is_cut_and_killed() {
        for (name, unit) in [("yes-ascii", "abcdefg"), ("yes-utf8", "aé日😀")] {
            let f = FakePdf::new(name, &format!("{}; yes '{}'", KID, unit));
            let t0 = Instant::now();
            let text = bytes(&f, b"%PDF-").unwrap();
            assert!(t0.elapsed() < Duration::from_secs(5), "{:?}", t0.elapsed());
            let want: String = format!("{}\n", unit).chars().cycle().take(TEXT_KEEP).collect();
            assert!(text == want, "{} {}", name, text.chars().count());
            assert!(dead(&f, "pid") && dead(&f, "kid"));
        }
        // No UTF-8 at all: the byte limit ends it.
        let f = FakePdf::new("yes-junk", "tr '\\0' '\\200' < /dev/zero");
        assert_eq!(bytes(&f, b"%PDF-").unwrap().chars().count(), TEXT_KEEP);
    }

    #[test]
    fn cut_text_has_full_length_after_cleaning() {
        let f = FakePdf::new("cut-clean", "yes \"$(printf 'some text\\f\\e[1m')\" | head -n 300000");
        assert_eq!(bytes(&f, b"%PDF-").unwrap().chars().count(), TEXT_KEEP);
    }

    #[test]
    fn scanned_pdf_has_no_text() {
        for (name, script) in [("empty", ""), ("spaces", "printf '%500s\\n\\f' ''"), ("few", "echo 'Page 1 of 1'; echo warning >&2"), ("39", "printf '%39s' '' | tr ' ' x")] {
            assert_eq!(bytes(&FakePdf::new(name, script), b"%PDF-").unwrap_err(), NO_TEXT, "{}", name);
        }
        assert_eq!(bytes(&FakePdf::new("40", "printf '%40s' '' | tr ' ' x"), b"%PDF-").unwrap().len(), 40);
    }

    #[test]
    fn escape_sequences_are_removed() {
        let f = FakePdf::new("esc", &format!("printf 'a\\e]0;title\\ab\\e[2Jc\\f\\n{}'", LINE));
        assert_eq!(bytes(&f, b"%PDF-").unwrap(), format!("abc\n{}", LINE));
    }

    #[test]
    fn failed_run_shows_stderr_or_the_text() {
        for (name, script, want) in [
            ("pw", "echo 'Command Line Error: Incorrect password' >&2; exit 1", "cannot read PDF: Command Line Error: Incorrect password"),
            ("pw2", "echo 'Syntax Warning: x' >&2; echo 'Command Line Error: Incorrect password' >&2; exit 1", "cannot read PDF: Command Line Error: Incorrect password"),
            ("esc-err", "printf '\\n\\e[31mSyntax Error: bad\\e[0m xref\\nmore\\n' >&2; echo few; exit 3", "cannot read PDF: Syntax Error: bad xref"),
            ("quiet", "exit 1", "cannot read PDF: pdftotext failed"),
            ("signal", "kill -9 $$", "cannot read PDF: pdftotext failed"),
        ] {
            assert_eq!(bytes(&FakePdf::new(name, script), b"%PDF-").unwrap_err(), want, "{}", name);
        }
        let f = FakePdf::new("long-err", "head -c 1000000 /dev/zero | tr '\\0' e >&2; exit 1");
        assert_eq!(bytes(&f, b"%PDF-").unwrap_err(), format!("cannot read PDF: {}", "e".repeat(160)));
        let f = FakePdf::new("damaged", &format!("echo '{}'; echo 'Syntax Error' >&2; exit 1", LINE));
        assert_eq!(bytes(&f, b"%PDF-").unwrap(), format!("{}\n", LINE));
    }

    #[test]
    fn grandchild_with_open_pipes_is_killed_after_a_normal_end() {
        let f = FakePdf::new("orphan", &format!("{}; echo '{}'", KID, LINE));
        let t0 = Instant::now();
        assert_eq!(bytes(&f, &vec![0; 1 << 20]).unwrap(), format!("{}\n", LINE));
        assert!(t0.elapsed() < Duration::from_secs(5), "{:?}", t0.elapsed());
        assert!(dead(&f, "pid") && dead(&f, "kid"));
    }

    #[test]
    fn timeout_kills_the_group() {
        let f = FakePdf::new("slow", &format!("echo '{}'; {}; wait", LINE, KID));
        // The long limit is only for a machine too busy to start the script in the short one.
        for ms in [300, 5000] {
            let t0 = Instant::now();
            let err = run(OsStr::new("-"), Some(&vec![0; 1 << 20]), &GO, Some(&f.bin()), Duration::from_millis(ms)).unwrap_err();
            assert!(err.contains("timed out") && t0.elapsed() < Duration::from_millis(ms + 2000), "{} {:?}", err, t0.elapsed());
            if !read(&f, "pid").is_empty() {
                break;
            }
        }
        assert!(dead(&f, "pid") && dead(&f, "kid"));
    }

    #[test]
    fn cancel_kills_the_group() {
        let f = FakePdf::new("cancel", &format!("{}; wait", KID));
        let cancel = AtomicBool::new(false);
        let (res, took) = std::thread::scope(|s| {
            let (f, cancel) = (&f, &cancel);
            let esc = s.spawn(move || {
                let t0 = Instant::now();
                while read(f, "pid").is_empty() && t0.elapsed() < Duration::from_secs(10) {
                    std::thread::sleep(Duration::from_millis(10));
                }
                cancel.store(true, Ordering::SeqCst);
                Instant::now()
            });
            let res = extract_bytes(b"%PDF-", cancel, Some(&f.bin()));
            let end = Instant::now();
            (res, end.duration_since(esc.join().unwrap()))
        });
        assert!(res == Err("stopped".into()) && took < Duration::from_secs(1), "{:?} {:?}", res, took);
        assert!(dead(&f, "pid") && dead(&f, "kid"));
    }

    /// Check with the real pdftotext: `cargo test live_pdf -- --ignored`.
    #[test]
    #[ignore = "needs poppler"]
    fn live_pdf() {
        let draw = format!("BT /F1 12 Tf 72 700 Td ({}) Tj ET", LINE);
        // No xref table: poppler rebuilds it.
        let pdf = format!(
            "%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\n\
             3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 612 792]/Contents 4 0 R/Resources<</Font<</F1 5 0 R>>>>>>endobj\n\
             4 0 obj<</Length {}>>stream\n{}\nendstream endobj\n5 0 obj<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>endobj\n\
             trailer<</Root 1 0 R/Size 6>>\n%%EOF\n",
            draw.len(),
            draw
        );
        assert!(extract_bytes(pdf.as_bytes(), &GO, None).unwrap().contains(LINE));
        let f = FakePdf::new("live", "");
        std::fs::write(f.0.join("-a b.pdf"), pdf).unwrap();
        assert!(extract_file_in(&f.0, Path::new("-a b.pdf"), &GO, None).unwrap().contains(LINE));
        println!("{}", extract_bytes(b"%PDF-1.4 junk", &GO, None).unwrap_err());
    }
}
