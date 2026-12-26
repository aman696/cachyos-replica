//! One terminal: its processes, the threads that read, write and wait for its end, and what kestrel knows of its input.

use super::procs::{members, signal_group, Proc, CONT, HUP, INT, KILL};
use super::screen::Screen;
use super::typed::Typed;
use crate::agent::memory_limit::{ask, memory_note, scope_end};
use crate::agent::{network_rules, root, shell};
use portable_pty::{native_pty_system, CommandBuilder, MasterPty, PtySize};
use std::io::{Read, Write};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

/// Bash without the user's start files, as the tool `bash` has it, and without anything that changes a line after it was
/// checked: no completion, no history, no `!!`.
#[cfg(not(windows))]
const SHELL: [&str; 6] = ["--norc", "--noprofile", "--noediting", "+H", "+o", "history"];
const TICK: Duration = Duration::from_millis(20);
/// Output that comes faster is slowed down: bytes in one `WINDOW`.
const FAST: usize = 512 * 1024;
const WINDOW: Duration = Duration::from_millis(100);
/// `rev` goes up at most this often.
const REV: Duration = Duration::from_millis(200);
/// Without a word from the program for this long, it is taken as working and not as waiting.
const SILENT: Duration = Duration::from_secs(2);
/// The same after a line without an end, such as a prompt.
const PROMPT: Duration = Duration::from_millis(250);

pub(super) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct End {
    /// None: a signal.
    pub(super) code: Option<i32>,
    /// What kestrel knows about it, such as the memory limit.
    pub(super) note: Option<String>,
}

/// What the threads share. They do not hold the session, so that dropping it ends them.
#[derive(Default)]
struct Shared {
    screen: Mutex<Screen>,
    end: Mutex<Option<End>>,
    /// The terminal is being closed: let go of it.
    closing: AtomicBool,
    /// Bytes that the program has not taken yet.
    unread: AtomicUsize,
}

/// What kestrel knows of what was typed.
#[derive(Default)]
pub(super) struct Input {
    pub(super) typed: Typed,
    /// Something in this terminal can take code, such as python.
    pub(super) code: bool,
    /// Something in this terminal has reached the internet, so all that is typed may go there.
    pub(super) out: bool,
}

pub(super) struct Session {
    pub(super) id: u64,
    pub(super) command: String,
    /// Programs in it can become root.
    pub(super) root: bool,
    pub(super) input: Mutex<Input>,
    /// The first process; its number is also that of the session.
    pid: i32,
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    keys: Mutex<Option<Sender<Vec<u8>>>>,
    shared: Arc<Shared>,
    /// When Qwen last used it.
    pub(super) used: Mutex<Instant>,
    rev: Mutex<(u64, u64, Instant)>,
}

impl Session {
    /// `command` None: a shell. `mem`: the memory limit of `bash`.
    pub(super) fn start(id: u64, command: Option<&str>, cwd: &Path, mem: Option<&str>) -> Result<Session, String> {
        #[cfg(not(windows))]
        let start = root::bash(command.unwrap_or_default());
        #[cfg(windows)]
        let start: &[&str] = &["powershell", "-NoProfile"];
        let (mut c, fuse) = shell::start_bash(mem, start);
        #[cfg(not(windows))]
        match command {
            None => c.args(SHELL),
            Some(t) => c.arg("-c").arg(t),
        };
        #[cfg(windows)]
        if let Some(t) = command {
            c.arg("-Command").arg(t);
        }
        let mut b = CommandBuilder::from_argv(std::iter::once(c.get_program()).chain(c.get_args()).map(Into::into).collect());
        b.cwd(cwd);
        // It is no real terminal, and programs must not wait for its answers. Nor do they get the user's old command lines.
        for (k, v) in [("TERM", "dumb"), ("HISTFILE", ""), ("PYTHON_HISTORY", "/dev/null"), (crate::agent::inside::MARK, "1")] {
            b.env(k, v);
        }
        let failed = |e: &dyn std::fmt::Display| format!("cannot open a terminal: {}", e);
        let pair = native_pty_system().openpty(PtySize { rows: 40, cols: 120, pixel_width: 0, pixel_height: 0 }).map_err(|e| failed(&e))?;
        let (master, slave) = (pair.master, pair.slave);
        #[cfg(unix)]
        let (from, to) = {
            // Not take_writer: that one types Enter and Ctrl-D when it is dropped, and an unfinished line would run.
            let fd = master.as_raw_fd().ok_or_else(|| failed(&"no number"))?;
            // SAFETY: `master` is open until the end of this function.
            let fd = || unsafe { std::os::fd::BorrowedFd::borrow_raw(fd) }.try_clone_to_owned().map(std::fs::File::from).map_err(|e| failed(&e));
            (fd()?, fd()?)
        };
        #[cfg(not(unix))]
        let (from, to) = (
            master.try_clone_reader().map_err(|e| failed(&e))?,
            master.take_writer().map_err(|e| failed(&e))?,
        );
        let shared = Arc::new(Shared::default());
        let (keys, typed) = mpsc::channel::<Vec<u8>>();
        let (s, w) = (shared.clone(), shared.clone());
        let (read_all, reader_done) = mpsc::channel();
        let spawn = |name: &str, f: Box<dyn FnOnce() + Send>| thread::Builder::new().name(name.into()).spawn(f).map(drop).map_err(|e| failed(&e));
        // both end by themselves if nothing starts
        spawn("pty-out", Box::new(move || {
            read(from, &s);
            let _ = read_all.send(());
        }))?;
        spawn("pty-in", Box::new(move || write(to, typed, &w)))?;
        let child = slave.spawn_command(b).inspect_err(|_| shared.closing.store(true, Ordering::SeqCst)).map_err(|e| failed(&e))?;
        drop(slave);
        let pid = child.process_id().unwrap_or_default() as i32;
        let s = shared.clone();
        let waits = spawn("pty-end", Box::new(move || wait(child, pid, fuse, &s, &reader_done)));
        let now = Instant::now();
        let session = Session {
            id,
            command: command.unwrap_or("bash").to_string(),
            root: start.len() == 1 && root::names_root(command.unwrap_or_default()),
            input: Mutex::new(Input { code: command.is_some_and(network_rules::takes_code), ..Input::default() }),
            pid,
            master: Mutex::new(Some(master)),
            keys: Mutex::new(Some(keys)),
            shared,
            used: Mutex::new(now),
            rev: Mutex::new((1, 0, now)),
        };
        // without that thread nobody would notice the end
        waits.inspect_err(|_| session.members().iter().for_each(|p| { p.signal(KILL); }))?;
        Ok(session)
    }

    pub(super) fn end(&self) -> Option<End> {
        lock(&self.shared.end).clone()
    }

    pub(super) fn screen(&self) -> MutexGuard<'_, Screen> {
        lock(&self.shared.screen)
    }

    pub(super) fn members(&self) -> Vec<Proc> {
        if self.end().is_some() { Vec::new() } else { members(self.pid) }
    }

    /// The process group that gets what is typed.
    pub(super) fn foreground(&self) -> Option<i32> {
        #[cfg(unix)]
        {
            lock(&self.master).as_ref()?.process_group_leader()
        }
        #[cfg(not(unix))]
        {
            None
        }
    }

    /// Does a program ask for a password? Then whole lines are read and not shown.
    pub(super) fn hides_input(&self) -> bool {
        #[cfg(unix)]
        {
            let (whole_lines, shown): (u32, u32) = (2, 8); // ICANON and ECHO
            lock(&self.master).as_ref().and_then(|m| m.get_termios()).is_some_and(|t| t.local_flags.bits() & (whole_lines | shown) == whole_lines)
        }
        #[cfg(not(unix))]
        {
            false
        }
    }

    /// Goes up when there is something new, but not often.
    pub(super) fn rev(&self) -> u64 {
        let changes = self.screen().changes + u64::from(self.end().is_some());
        let mut r = lock(&self.rev);
        if changes != r.1 && (r.2.elapsed() >= REV || self.end().is_some()) {
            *r = (r.0 + 1, changes, Instant::now());
        }
        r.0
    }

    /// Err: the program does not read. The text still waits for it.
    pub(super) fn send(&self, bytes: Vec<u8>) -> Result<(), String> {
        let n = bytes.len();
        self.shared.unread.fetch_add(n, Ordering::SeqCst);
        let sent = lock(&self.keys).as_ref().is_some_and(|k| k.send(bytes).is_ok());
        let t0 = Instant::now();
        while sent && self.unread() && t0.elapsed() < SILENT {
            thread::sleep(Duration::from_millis(2));
        }
        match self.end().is_none() && self.unread() {
            true => Err("the program in this terminal does not read its input. Look with pty_read, or stop it with the key ctrl-c".into()),
            false => Ok(()),
        }
    }

    pub(super) fn unread(&self) -> bool {
        self.shared.unread.load(Ordering::SeqCst) > 0
    }

    /// Ctrl-C while older input still waits: it would come after that.
    pub(super) fn interrupt(&self) {
        signal_group(self.foreground().unwrap_or(0), INT);
    }

    /// Wait until the program seems to wait for input, has ended, or `max` is over. `news`: only output that Qwen has not
    /// seen counts, else what comes after `since`.
    pub(super) fn settle(&self, since: Option<u64>, max: Duration, cancel: &AtomicBool) {
        let t0 = Instant::now();
        let (mut seen, mut last) = (self.screen().changes, t0);
        while self.end().is_none() && !cancel.load(Ordering::SeqCst) && t0.elapsed() < max {
            let (changes, asks, news) = {
                let s = self.screen();
                (s.changes, s.asks(), since.map_or_else(|| s.has_news(), |n| s.changes > n))
            };
            if changes != seen {
                (seen, last) = (changes, Instant::now());
            }
            let quiet = last.elapsed();
            if news && asks && quiet >= PROMPT || quiet >= SILENT && (news || since.is_some()) {
                return;
            }
            thread::sleep(TICK);
        }
    }

    /// Ask all of it to end. `finish` has to follow.
    pub(super) fn hang_up(&self) {
        if self.end().is_none() {
            let all = self.members();
            for sig in [HUP, CONT] {
                all.iter().for_each(|p| { p.signal(sig); });
            }
        }
        // The system tells programs of other users, such as sudo, that their terminal is gone.
        self.shared.closing.store(true, Ordering::SeqCst);
        lock(&self.keys).take();
        lock(&self.master).take();
    }

    /// End what is left, also what ignores a hangup. False: something would not end.
    pub(super) fn finish(&self) -> bool {
        let t0 = Instant::now();
        let mut left = self.members();
        while self.end().is_none() && t0.elapsed() < Duration::from_secs(4) {
            if t0.elapsed() > Duration::from_millis(300) {
                let now = self.members();
                left.retain(|p| !now.contains(p));
                left.extend(now); // what has lost its parent since is on the old list only
                left.iter().for_each(|p| { p.signal(KILL); });
            }
            thread::sleep(TICK);
        }
        self.end().is_some()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.hang_up();
        self.finish();
    }
}

#[cfg(unix)]
extern "C" {
    fn poll(fds: *mut PollFd, count: u64, wait_ms: i32) -> i32;
}

#[cfg(unix)]
#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

/// Until the last program has let go of the terminal, or kestrel closes it.
#[cfg(unix)]
fn read(mut from: std::fs::File, s: &Shared) {
    use std::os::fd::AsRawFd;
    let mut buf = [0u8; 8192];
    let (mut began, mut got) = (Instant::now(), 0);
    while !s.closing.load(Ordering::SeqCst) {
        let mut p = PollFd { fd: from.as_raw_fd(), events: 1, revents: 0 }; // POLLIN
        // SAFETY: one valid pollfd.
        if unsafe { poll(&mut p, 1, 50) } <= 0 {
            continue;
        }
        match from.read(&mut buf) {
            Ok(n) if n > 0 => {
                lock(&s.screen).push(&buf[..n]);
                got += n;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            _ => return,
        }
        if began.elapsed() >= WINDOW {
            (began, got) = (Instant::now(), 0);
        } else if got > FAST {
            thread::sleep(WINDOW.saturating_sub(began.elapsed()));
        }
    }
}

#[cfg(not(unix))]
fn read(mut from: Box<dyn Read + Send>, s: &Shared) {
    let mut buf = [0u8; 8192];
    let (mut began, mut got) = (Instant::now(), 0);
    while !s.closing.load(Ordering::SeqCst) {
        match from.read(&mut buf) {
            Ok(n) if n > 0 => {
                lock(&s.screen).push(&buf[..n]);
                got += n;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            _ => return,
        }
        if began.elapsed() >= WINDOW {
            (began, got) = (Instant::now(), 0);
        } else if got > FAST {
            thread::sleep(WINDOW.saturating_sub(began.elapsed()));
        }
    }
}

fn write(mut to: impl Write, typed: mpsc::Receiver<Vec<u8>>, s: &Shared) {
    for b in typed {
        let ok = to.write_all(&b).is_ok(); // waits while the program does not read
        s.unread.fetch_sub(b.len(), Ordering::SeqCst);
        if !ok {
            return;
        }
    }
}

/// Wait for the first process; then everything else of the terminal ends, too.
fn wait(mut child: Box<dyn portable_pty::Child + Send + Sync>, pid: i32, fuse: Option<(String, String)>, s: &Shared, read_all: &mpsc::Receiver<()>) {
    let status = child.wait();
    let t0 = Instant::now();
    loop {
        let left = members(pid);
        if left.is_empty() || t0.elapsed() > Duration::from_secs(1) {
            break;
        }
        left.iter().for_each(|p| { p.signal(KILL); });
        thread::sleep(Duration::from_millis(5));
    }
    let code = status.ok().filter(|s| s.signal().is_none()).map(|s| s.exit_code() as i32);
    let note = fuse.and_then(|(mem, unit)| {
        // also what left the session (setsid)
        let _ = ask(Command::new("systemctl").args(["--user", "kill", "--signal=KILL", &unit]));
        memory_note(scope_end(&unit), &mem, &Ok(code.unwrap_or(-1)), false)
    });
    let _ = read_all.recv_timeout(Duration::from_millis(500));
    *lock(&s.end) = Some(End { code, note });
}
