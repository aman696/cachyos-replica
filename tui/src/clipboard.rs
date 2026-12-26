//! Puts text on the clipboard with the desktop's own program, for good or only for one paste (`lend`). The text goes in
//! over stdin only: arguments can be read by every program of the user.

use crate::web::Group;
use std::ffi::OsString;
use std::io::{Read, Write};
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
    fn find(&self, prog: &str) -> Option<PathBuf> {
        let path = self.path.clone().or_else(|| if cfg!(test) { None } else { std::env::var_os("PATH") })?;
        crate::mcp::on_path_in(&path, prog)
    }

    fn tools(&self) -> Vec<(PathBuf, &'static [&'static str])> {
        TOOLS.iter().filter_map(|(name, args)| Some((self.find(name)?, *args))).collect()
    }

    pub fn copy(&self, text: &str) -> Result<(), String> {
        #[cfg(windows)]
        if self.path.is_none() && !cfg!(test) {
            return pipe(
                Path::new("powershell"),
                &["-NoProfile", "-Command", "$OutputEncoding = [System.Text.Encoding]::UTF8; [Console]::InputEncoding = [System.Text.Encoding]::UTF8; Set-Clipboard -Value ([Console]::In.ReadToEnd())"],
                text.as_bytes(),
                LIMIT,
            );
        }
        let end = Instant::now() + LIMIT;
        let mut why = NO_TOOL.to_string();
        let tools = self.tools();
        for (i, (prog, args)) in tools.iter().enumerate() {
            // An equal share of what is left: one that hangs must not use up the time of the next.
            let share = end.saturating_duration_since(Instant::now()) / (tools.len() - i) as u32;
            match pipe(prog, args, text.as_bytes(), share) {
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
        let prog = self.find("wl-paste").ok_or("wl-paste (wl-clipboard) is not installed; give the image as a file: /see PATH")?;
        // it fails when the clipboard is empty
        let types = take(&prog, &["--list-types"], TYPES_CAP)?.map_err(|_| NO_IMAGE)?;
        if !String::from_utf8_lossy(&types).lines().any(|l| l.trim() == "image/png") {
            return Err(NO_IMAGE.into());
        }
        let data = take(&prog, &["--no-newline", "--type", "image/png"], crate::vision::IMAGE_CAP + 1)?;
        data.ok().filter(|d| !d.is_empty()).ok_or_else(|| NO_IMAGE.into())
    }
}

/// What wl-paste says when the clipboard is empty; any other failure means that nobody knows what is on it.
const EMPTY: &str = "Nothing is copied";
const TYPES_CAP: u64 = 64 * 1024;
/// Most that is kept to be put back.
const HOLD_CAP: u64 = crate::vision::IMAGE_CAP;
/// Offered beside a password: programs that keep a history of the clipboard leave it out.
const SECRET: &str = "x-kde-passwordManagerHint";
/// Names of plain text in UTF-8, the clearest first.
const TEXTS: [&str; 3] = ["text/plain;charset=utf-8", "utf8_string", "text/plain"];
/// So long after ctrl+v the text stays at least, unless it was seen in the window: a program that asks later would get
/// what was there before.
const GRACE: Duration = Duration::from_millis(700);

/// What was on the clipboard. Only in memory, and without Debug: it can be a password.
enum Held {
    Nothing,
    Data { mime: String, data: Vec<u8>, secret: bool },
}

/// A text that is on the clipboard for one paste. What was there before comes back when this is dropped, unless somebody
/// has copied something else since.
pub struct Lent {
    copy: PathBuf,
    paste: PathBuf,
    text: Vec<u8>,
    held: Held,
    used: Option<Instant>,
    /// So long after `used` the text stays there.
    grace: Duration,
    done: bool,
}

impl Clipboard {
    /// Are the programs for `lend` there?
    pub fn can_lend(&self) -> bool {
        self.find("wl-copy").is_some() && self.find("wl-paste").is_some()
    }

    /// Is there a password on the clipboard, as far as the program that put it there says so?
    pub fn holds_secret(&self) -> bool {
        let types = self.find("wl-paste").and_then(|p| take(&p, &["--list-types"], TYPES_CAP).ok()?.ok());
        types.is_some_and(|t| String::from_utf8_lossy(&t).lines().any(|l| l.trim() == SECRET))
    }

    /// Put a text on the clipboard for one paste. None: that does not work, or what is there now could not be put back.
    pub fn lend(&self, text: &str) -> Option<Lent> {
        let (copy, paste) = (self.find("wl-copy")?, self.find("wl-paste")?);
        let held = hold(&paste)?;
        let secret = matches!(held, Held::Data { secret: true, .. });
        // from here on, dropping it cleans up
        let lent = Lent { copy, paste, text: text.as_bytes().to_vec(), held, used: None, grace: GRACE, done: false };
        let put = |args: &[&str]| pipe(&lent.copy, args, &lent.text, LIMIT / 2).is_ok();
        // an old wl-copy does not know --sensitive; then a password could not be put back as one either
        let there = put(&["--type", "text/plain", "--sensitive"]) || (!secret && put(&["--type", "text/plain"]));
        (there && lent.is_there() == Some(true)).then_some(lent)
    }
}

/// None: it is not known what is there, or it is more than one text or picture, so it could not be put back whole.
fn hold(paste: &Path) -> Option<Held> {
    let types = match take(paste, &["--list-types"], TYPES_CAP).ok()? {
        Ok(t) => String::from_utf8(t).ok()?,
        Err(why) => return why.contains(EMPTY).then_some(Held::Nothing),
    };
    let all: Vec<&str> = types.lines().map(str::trim).filter(|t| !t.is_empty()).collect();
    let secret = all.contains(&SECRET);
    // (what X11 programs offer about the content is no content)
    let kinds: Vec<&str> = all.into_iter().filter(|t| ![SECRET, "TARGETS", "MULTIPLE", "TIMESTAMP", "SAVE_TARGETS"].contains(t)).collect();
    let is_text = |t: &&str| t.starts_with("text/plain") || ["UTF8_STRING", "STRING", "TEXT", "COMPOUND_TEXT"].contains(t);
    // the same picture in several formats
    let is_picture = |t: &&str| (t.starts_with("image/") && !t.contains("svg")) || *t == "application/x-qt-image";
    let text = kinds.iter().all(is_text);
    let mime = if text {
        TEXTS.iter().find_map(|want| kinds.iter().find(|t| t.eq_ignore_ascii_case(want)))?
    } else {
        kinds.iter().find(|t| **t == "image/png").filter(|_| kinds.iter().all(is_picture))?
    };
    let data = take(paste, &["--no-newline", "--type", mime], HOLD_CAP + 1).ok()?.ok()?;
    if data.is_empty() {
        return Some(Held::Nothing);
    }
    let whole = data.len() as u64 <= HOLD_CAP && (!text || std::str::from_utf8(&data).is_ok());
    whole.then(|| Held::Data { mime: mime.to_string(), data, secret })
}

impl Lent {
    /// The key for the paste goes out now, so a program may ask for the text from here on.
    pub fn used(&mut self) {
        self.used = Some(Instant::now());
    }

    /// Nobody saw the paste arrive: a slow program may still ask, and must not get what was there before.
    pub fn unseen(&mut self, grace: Duration) {
        self.grace = self.grace.max(grace);
    }

    /// Nobody will ask for the text (any more).
    pub fn over(&mut self) {
        self.used = None;
    }

    /// Put back what was there. False: that did not work.
    pub fn give_back(mut self) -> bool {
        self.restore()
    }

    /// Is the text still on the clipboard? None: nobody knows.
    fn is_there(&self) -> Option<bool> {
        let now = take(&self.paste, &["--no-newline", "--type", "text/plain"], self.text.len() as u64 + 1).ok()?;
        Some(now.is_ok_and(|t| t == self.text))
    }

    fn restore(&mut self) -> bool {
        if std::mem::replace(&mut self.done, true) {
            return true;
        }
        if let Some(at) = self.used {
            std::thread::sleep(self.grace.saturating_sub(at.elapsed()));
        }
        match self.is_there() {
            Some(true) => {}
            Some(false) => return true, // somebody copied something else: that stays
            None => return false,
        }
        let (args, data): (Vec<&str>, &[u8]) = match &self.held {
            Held::Nothing => (vec!["--clear"], b""),
            Held::Data { mime, data, secret } => (["--type", mime].into_iter().chain(secret.then_some("--sensitive")).collect(), data),
        };
        (0..2).any(|_| pipe(&self.copy, &args, data, LIMIT / 2).is_ok())
    }
}

impl Drop for Lent {
    fn drop(&mut self) {
        self.restore();
    }
}

/// What a program prints, at most `cap` bytes. The inner Err: it failed, with what it said.
fn take(prog: &Path, args: &[&str], cap: u64) -> Result<Result<Vec<u8>, String>, String> {
    let spawned = crate::sys::own_group(Command::new(prog).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped())).spawn();
    let mut child = spawned.map_err(|e| format!("cannot run wl-paste: {}", e))?;
    let (mut from, errors) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
    let mut group = Group(child);
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut v = Vec::new();
        let res = std::io::Read::by_ref(&mut from).take(cap).read_to_end(&mut v);
        let mut said = Vec::new();
        if (v.len() as u64) < cap {
            let _ = errors.take(1000).read_to_end(&mut said);
        }
        let _ = tx.send(res.map(|_| (v, said)));
    });
    let (data, said) = rx.recv_timeout(LIMIT).map_err(|_| format!("wl-paste did not finish within {} s", LIMIT.as_secs()))?.map_err(|e| e.to_string())?;
    if data.len() as u64 >= cap {
        return Ok(Ok(data)); // it is still writing; the caller says that this is too much
    }
    let end = Instant::now() + LIMIT;
    while Instant::now() < end {
        if let Some(s) = group.0.try_wait().map_err(|e| e.to_string())? {
            return Ok(if s.success() { Ok(data) } else { Err(String::from_utf8_lossy(&said).into_owned()) });
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Err("wl-paste did not end".into())
}

fn pipe(prog: &Path, args: &[&str], data: &[u8], limit: Duration) -> Result<(), String> {
    let end = Instant::now() + limit;
    let name = prog.file_name().unwrap_or_default().to_string_lossy().into_owned();
    // These programs leave a process behind that holds the clipboard. It keeps the outputs open, so they are not read,
    // and it gets its own group, so that it outlives kestrel.
    let mut command = Command::new(prog);
    // wl-copy keeps what it serves in a nameless file: that folder is in memory, /tmp may be on the disk
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR").filter(|d| Path::new(d).is_absolute()) {
        command.env("TMPDIR", dir);
    }
    let mut child = crate::sys::own_group(command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null()))
        .spawn()
        .map_err(|e| format!("cannot run {}: {}", name, e))?;
    let (mut to, data) = (child.stdin.take().unwrap(), data.to_vec());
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

#[cfg(all(test, unix))]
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
        /// A clipboard with this on it, kept in the files `types` and `data`; no types: it is empty. What wl-copy was
        /// called with is in `log`. With a file `old`, wl-copy does not know --sensitive.
        pub(crate) fn board(tag: &str, types: &str, data: &str) -> FakeClip {
            const COPY: &str = r#"echo "$*" >> $D/log
[[ -e $D/old && $* == *--sensitive* ]] && exit 1
if [ "$1" = --clear ]; then rm -f $D/types $D/data; exit; fi
cat > $D/new; echo "$2" > $D/types
if [ "$3" ]; then echo x-kde-passwordManagerHint >> $D/types; fi
mv $D/new $D/data
if [ -e $D/broken ]; then rm $D/broken; exit 1; fi"#;
            const PASTE: &str = r#"[ -e $D/types ] || { echo 'Nothing is copied' >&2; exit 1; }
if [ "$1" = --list-types ]; then cat $D/types; exit; fi
[[ $3 == text/plain* ]] && grep -q image $D/types && exit 1
cat $D/data"#;
            let f = Self::new(tag).add("wl-copy", COPY).add("wl-paste", PASTE);
            if !types.is_empty() {
                std::fs::write(f.0.join("types"), types).unwrap();
                std::fs::write(f.0.join("data"), data).unwrap();
            }
            f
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

#[cfg(all(test, unix))]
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
    fn a_lent_clipboard_comes_back_as_it_was() {
        for (tag, types, data) in [
            ("lend-text", "text/plain;charset=utf-8\ntext/plain\nUTF8_STRING\nTARGETS\n", "grün\n\n"),
            ("lend-png", "image/png\nimage/bmp\n", "PNG\n"),
            ("lend-secret", "text/plain\nx-kde-passwordManagerHint\n", "hunter2"),
            ("lend-empty", "", ""),
        ] {
            let f = FakeClip::board(tag, types, data);
            let same = || {
                assert_eq!(f.file("data"), data, "{}", tag);
                assert_eq!(f.file("types").lines().next(), types.lines().next(), "{}", tag);
                assert_eq!(f.file("types").contains(SECRET), types.contains(SECRET), "{}", tag);
            };
            let lent = f.clipboard().lend("new\ntext").unwrap();
            assert_eq!((f.file("data").as_str(), f.file("types").contains(SECRET)), ("new\ntext", true));
            assert!(lent.give_back());
            same();
            assert!(!f.file("log").contains("hunter2") && !f.file("log").contains("new"));
            // also when nobody says so
            drop(f.clipboard().lend("again").unwrap());
            same();
        }
    }

    #[test]
    fn what_cannot_be_put_back_whole_is_not_touched() {
        for (tag, types) in [
            ("keep-files", "text/uri-list\nx-special/gnome-copied-files\ntext/plain\n"),
            ("keep-html", "text/html\ntext/plain\n"),
            ("keep-svg", "image/svg+xml\nimage/png\n"),
            ("keep-jpeg", "image/jpeg\n"),
        ] {
            let f = FakeClip::board(tag, types, "x");
            assert!(f.clipboard().lend("new").is_none() && f.file("log").is_empty() && f.file("data") == "x", "{}", tag);
        }
        let f = FakeClip::board("keep-big", "", "").add("wl-paste", "if [ \"$1\" = --list-types ]; then echo image/png; else head -c 40000000 /dev/zero; fi");
        assert!(f.clipboard().lend("new").is_none() && f.file("log").is_empty());
        // a failure is not an empty clipboard
        let f = FakeClip::board("keep-fail", "", "").add("wl-paste", "echo 'Failed to connect to a Wayland server' >&2; exit 1");
        assert!(f.clipboard().lend("new").is_none() && f.file("log").is_empty());
        assert!(!FakeClip::working("keep-half").clipboard().can_lend());
    }

    #[test]
    fn an_old_wl_copy_lends_too_but_not_over_a_password() {
        let f = FakeClip::board("old", "text/plain\n", "before");
        std::fs::write(f.0.join("old"), "").unwrap();
        let lent = f.clipboard().lend("new").unwrap();
        assert_eq!(f.file("data"), "new");
        drop(lent);
        assert_eq!(f.file("data"), "before");
        std::fs::write(f.0.join("types"), "text/plain\nx-kde-passwordManagerHint\n").unwrap();
        assert!(f.clipboard().lend("new").is_none() && f.file("data") == "before");
    }

    #[test]
    fn a_wl_copy_that_fails_after_all_leaves_no_trace() {
        let f = FakeClip::board("half", "text/plain\n", "before");
        // the first call is refused, the second one takes the clipboard and then fails
        std::fs::write(f.0.join("old"), "").unwrap();
        std::fs::write(f.0.join("broken"), "").unwrap();
        assert!(f.clipboard().lend("new").is_none());
        assert_eq!(f.file("data"), "before");
    }

    #[test]
    fn what_the_user_copies_meanwhile_stays() {
        let f = FakeClip::board("theirs", "text/plain\n", "before");
        let lent = f.clipboard().lend("new").unwrap();
        std::fs::write(f.0.join("data"), "theirs").unwrap();
        assert!(lent.give_back());
        assert_eq!(f.file("data"), "theirs");
    }

    #[test]
    fn a_text_that_may_be_asked_for_stays_a_moment() {
        let f = FakeClip::board("grace", "text/plain\n", "before");
        let mut lent = f.clipboard().lend("new").unwrap();
        lent.used();
        let t0 = Instant::now();
        drop(lent);
        assert!(t0.elapsed() >= GRACE / 2 && f.file("data") == "before");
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
