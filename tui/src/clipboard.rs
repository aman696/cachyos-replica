//! Puts text on the clipboard with the desktop's own program. The text goes in over stdin only: arguments can be read by
//! every program of the user.

use crate::web::Group;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Tried in this order.
const TOOLS: [(&str, &[&str]); 3] = [("wl-copy", &["--type", "text/plain"]), ("xclip", &["-selection", "clipboard"]), ("xsel", &["--clipboard", "--input"])];
pub const NO_TOOL: &str = "no clipboard program found (wl-copy, xclip or xsel)";
/// For all programs together.
const LIMIT: Duration = Duration::from_secs(3);

/// Where to look for the programs.
#[derive(Clone, Default)]
pub struct Clipboard {
    /// Instead of PATH. Without it the unit tests find no program, so they never touch the real clipboard.
    pub path: Option<OsString>,
}

impl Clipboard {
    fn tools(&self) -> Vec<(PathBuf, &'static [&'static str])> {
        let path = self.path.clone().or_else(|| if cfg!(test) { None } else { std::env::var_os("PATH") }).unwrap_or_default();
        TOOLS.iter().filter_map(|(name, args)| Some((crate::mcp::on_path_in(&path, name)?, *args))).collect()
    }

    pub fn copy(&self, text: &str) -> Result<(), String> {
        let end = Instant::now() + LIMIT;
        let mut why = NO_TOOL.to_string();
        let tools = self.tools();
        for (i, (prog, args)) in tools.iter().enumerate() {
            // An equal share of what is left: one that hangs must not use up the time of the next.
            let share = end.saturating_duration_since(Instant::now()) / (tools.len() - i) as u32;
            match pipe(prog, args, text, share) {
                Ok(()) => return Ok(()),
                Err(e) => why = e,
            }
        }
        Err(why)
    }
}

const NO_IMAGE: &str = "there is no image on the clipboard";

impl Clipboard {
    /// The image on the clipboard as PNG.
    pub fn read_png(&self) -> Result<Vec<u8>, String> {
        let path = self.path.clone().or_else(|| if cfg!(test) { None } else { std::env::var_os("PATH") }).unwrap_or_default();
        let prog = crate::mcp::on_path_in(&path, "wl-paste").ok_or("wl-paste (wl-clipboard) is not installed; give the image as a file: /see PATH")?;
        // it fails when the clipboard is empty
        let types = take(&prog, &["--list-types"], 64 * 1024)?.ok_or(NO_IMAGE)?;
        if !String::from_utf8_lossy(&types).lines().any(|l| l.trim() == "image/png") {
            return Err(NO_IMAGE.into());
        }
        let data = take(&prog, &["--no-newline", "--type", "image/png"], crate::vision::IMAGE_CAP + 1)?;
        data.filter(|d| !d.is_empty()).ok_or_else(|| NO_IMAGE.into())
    }
}

/// What a program prints, at most `cap` bytes. None: it failed.
fn take(prog: &Path, args: &[&str], cap: u64) -> Result<Option<Vec<u8>>, String> {
    let spawned = Command::new(prog).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).process_group(0).spawn();
    let mut child = spawned.map_err(|e| format!("cannot run wl-paste: {}", e))?;
    let mut from = child.stdout.take().unwrap();
    let mut group = Group(child);
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut v = Vec::new();
        let res = std::io::Read::by_ref(&mut from).take(cap).read_to_end(&mut v);
        let _ = tx.send(res.map(|_| v));
    });
    let data = rx.recv_timeout(LIMIT).map_err(|_| format!("wl-paste did not finish within {} s", LIMIT.as_secs()))?.map_err(|e| e.to_string())?;
    if data.len() as u64 >= cap {
        return Ok(Some(data)); // it is still writing; the caller says that this is too much
    }
    let end = Instant::now() + LIMIT;
    while Instant::now() < end {
        if let Some(s) = group.0.try_wait().map_err(|e| e.to_string())? {
            return Ok(s.success().then_some(data));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Err("wl-paste did not end".into())
}

fn pipe(prog: &Path, args: &[&str], text: &str, limit: Duration) -> Result<(), String> {
    let end = Instant::now() + limit;
    let name = prog.file_name().unwrap_or_default().to_string_lossy().into_owned();
    // These programs leave a process behind that holds the clipboard. It keeps the outputs open, so they are not read,
    // and it gets its own group, so that it outlives kestrel.
    let mut child = Command::new(prog)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|e| format!("cannot run {}: {}", name, e))?;
    let (mut to, data) = (child.stdin.take().unwrap(), text.as_bytes().to_vec());
    let (tx, written) = mpsc::channel();
    std::thread::spawn(move || {
        let res = to.write_all(&data);
        drop(to); // the end of the text
        let _ = tx.send(res);
    });
    loop {
        match child.try_wait() {
            Ok(Some(s)) if s.success() => {
                let all = written.recv_timeout(end.saturating_duration_since(Instant::now())).is_ok_and(|r| r.is_ok());
                return if all { Ok(()) } else { Err(format!("{} did not take the whole text", name)) };
            }
            Ok(Some(s)) => return Err(format!("{} failed ({})", name, s)),
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(10)),
            res => {
                drop(Group(child)); // kills it
                return Err(res.err().map_or(format!("{} did not finish within {:.1} s", name, limit.as_secs_f32()), |e| e.to_string()));
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod testutil {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// Folder for fake clipboard programs; removed on drop.
    pub(crate) struct FakeClip(pub(crate) PathBuf);

    impl FakeClip {
        /// `tag` must be unique among the tests.
        pub(crate) fn new(tag: &str) -> FakeClip {
            let d = std::env::temp_dir().join(format!("kestrel-clip-{}-{}", tag, std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            FakeClip(d)
        }
        /// A bash script as program `name`; $D is the folder.
        pub(crate) fn add(self, name: &str, script: &str) -> FakeClip {
            let p = self.0.join(name);
            // Written by a child process: a write handle inherited by another test's fork would give "text file busy".
            let mut c = Command::new("tee").arg(&p).stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
            write!(c.stdin.take().unwrap(), "#!/usr/bin/env bash\nD='{}'\n{}\n", self.0.display(), script).unwrap();
            assert!(c.wait().unwrap().success());
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            self
        }
        /// One that keeps what it gets in the file `got`.
        pub(crate) fn working(tag: &str) -> FakeClip {
            Self::new(tag).add("wl-copy", "printf '%s\\n' \"$@\" > $D/args; cat > $D/got")
        }
        pub(crate) fn clipboard(&self) -> Clipboard {
            Clipboard { path: Some(self.0.clone().into()) }
        }
        pub(crate) fn got(&self) -> String {
            self.file("got")
        }
        pub(crate) fn file(&self, f: &str) -> String {
            std::fs::read_to_string(self.0.join(f)).unwrap_or_default()
        }
    }

    #[test]
    fn an_image_is_read_only_if_there_is_one() {
        let paste = |tag: &str, types: &str| FakeClip::new(tag).add("wl-paste", &format!("echo \"$*\" >> $D/args; case \"$*\" in *list*) {};; *) printf 'PNG\\n';; esac", types));
        let f = paste("png", "printf 'text/html\\nimage/png\\n'");
        assert_eq!(f.clipboard().read_png().unwrap(), b"PNG\n");
        assert!(f.file("args").contains("--type image/png"));
        for (tag, types) in [("pngtext", "echo text/plain"), ("pngempty", "exit 1")] {
            let f = paste(tag, types);
            assert_eq!(f.clipboard().read_png().unwrap_err(), NO_IMAGE);
        }
        let f = FakeClip::new("pnghang").add("wl-paste", "sleep 30");
        let t = Instant::now();
        assert!(f.clipboard().read_png().unwrap_err().contains("did not finish") && t.elapsed() < Duration::from_secs(10));
        assert!(Clipboard::default().read_png().unwrap_err().contains("not installed"));
    }

    impl Drop for FakeClip {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testutil::FakeClip;
    use super::*;

    #[test]
    fn text_goes_over_stdin_only() {
        let f = FakeClip::working("stdin");
        let text = "-n $(touch x) \"quoted\"\n".to_string() + &"grün ".repeat(100_000);
        f.clipboard().copy(&text).unwrap();
        assert!(f.got() == text);
        assert_eq!(f.file("args"), "--type\ntext/plain\n");
    }

    #[test]
    fn programs_are_tried_in_order() {
        let log = |n: &str, code: u32| format!("cat > $D/got; echo {} \"$@\" >> $D/ran; exit {}", n, code);
        let f = FakeClip::new("order").add("xsel", &log("xsel", 0)).add("xclip", &log("xclip", 1)).add("wl-copy", &log("wl-copy", 1));
        f.clipboard().copy("x").unwrap();
        assert_eq!(f.file("ran"), "wl-copy --type text/plain\nxclip -selection clipboard\nxsel --clipboard --input\n");
        let f = f.add("xsel", &log("xsel", 3));
        assert!(f.clipboard().copy("x").unwrap_err().starts_with("xsel failed (exit status: 3"));
    }

    #[test]
    fn only_absolute_folders_count() {
        assert_eq!(Clipboard::default().copy("x").unwrap_err(), NO_TOOL);
        // the way from here to the fake, as a relative path
        let f = FakeClip::working("relative");
        let up = "../".repeat(std::env::current_dir().unwrap().components().count() - 1);
        let rel = PathBuf::from(format!("{}{}", up, f.0.strip_prefix("/").unwrap().display()));
        assert!(rel.join("wl-copy").exists());
        assert_eq!(Clipboard { path: Some(rel.into()) }.copy("x").unwrap_err(), NO_TOOL);
        assert_eq!(f.got(), "");
    }

    #[test]
    fn the_process_that_holds_the_clipboard_lives_on() {
        let f = FakeClip::new("daemon").add("wl-copy", "cat > $D/got; sleep 20 & echo $! > $D/pid");
        let t0 = Instant::now();
        f.clipboard().copy("x").unwrap();
        assert!(t0.elapsed() < Duration::from_secs(2), "{:?}", t0.elapsed());
        let pid = f.file("pid").trim().to_string();
        assert!(Path::new("/proc").join(&pid).exists());
        let _ = Command::new("kill").arg(&pid).status();
    }

    #[test]
    fn a_program_that_hangs_leaves_time_for_the_next() {
        // the second one is not instant either
        let f = FakeClip::new("hang-next").add("wl-copy", "exec sleep 30").add("xclip", "sleep 0.3; cat > $D/got");
        let t0 = Instant::now();
        f.clipboard().copy("x").unwrap();
        assert!(f.got() == "x" && t0.elapsed() < LIMIT, "{:?}", t0.elapsed());
        let f = FakeClip::new("hang-all").add("wl-copy", "exec sleep 30").add("xclip", "exec sleep 30").add("xsel", "exec sleep 30");
        let t0 = Instant::now();
        assert!(f.clipboard().copy("x").unwrap_err().starts_with("xsel did not finish"));
        assert!(t0.elapsed() < LIMIT + Duration::from_secs(2), "{:?}", t0.elapsed());
    }

    #[test]
    fn a_program_that_hangs_is_stopped() {
        let f = FakeClip::new("hang").add("wl-copy", "echo $$ > $D/pid; exec sleep 30");
        let t0 = Instant::now();
        // more than a pipe holds, so writing hangs too
        let e = f.clipboard().copy(&"x".repeat(1 << 20)).unwrap_err();
        assert!(e.contains("within 3.0 s") && t0.elapsed() < Duration::from_secs(6), "{} {:?}", e, t0.elapsed());
        assert!(!Path::new("/proc").join(f.file("pid").trim()).exists() || f.file("pid").is_empty());
    }
}
