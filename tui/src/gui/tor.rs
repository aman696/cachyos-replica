//! The Tor window: a real Tor Browser in a throwaway VM, its screen on a canvas of the page.
//!
//! - here: what the loop and the page ask for, and the state that the page shows
//! - `tor/program.rs`: `bin/cachy-tor`, which owns the VM; `tor/address.rs`: which addresses may be opened
//! - `tor/stream.rs`: `GET /api/tor` and the input; `tor/rfb.rs`: the screen protocol (RFB, as VNC uses it)
//!
//! Everything from the VM is untrusted. The address is only in memory, in the page and in the pipe to the program: never in
//! a log, a file, the arguments of a process or the chat. Qwen has no tool for this.

mod address;
mod input;
mod program;
mod rfb;
mod stream;

use super::api::{refuse, status, Refused};
use crate::json::{escape_str, Val};
use crate::sanitize::clean;
use crate::turn::Config;
use crate::ui::app::rules;
use std::path::{Path, PathBuf};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

const STACK: usize = 256 << 10;

/// The tests use shorter ones.
#[derive(Clone, Copy)]
struct Times {
    /// Until the browser in the VM is on the screen.
    start: Duration,
    /// For the program to delete its VM after the end of its input, and once more after SIGTERM.
    stop: Duration,
    check: Duration,
    /// Between two signs of life on a stream.
    idle: Duration,
    /// For one piece of a message from the VM.
    guest: Duration,
    /// Between two updates of the screen.
    frame: Duration,
}

const TIMES: Times = Times {
    start: Duration::from_secs(300),
    stop: Duration::from_secs(12),
    check: Duration::from_secs(60),
    idle: Duration::from_secs(10),
    guest: Duration::from_secs(10),
    frame: Duration::from_millis(33),
};

/// What the page asks the loop for.
#[derive(Debug)]
pub enum TorAsk {
    Open { url: String, pictures: bool, scripts: bool, size: (u16, u16) },
    Set { pictures: bool, scripts: bool },
    Close,
}

impl TorAsk {
    /// None: not an action of this window. Missing switches are off.
    pub fn read(v: &Val) -> Option<Result<TorAsk, Refused>> {
        let switch = |k: &str| match v.get(k) {
            None => Ok(false),
            Some(b) => b.as_bool().ok_or_else(|| Refused(400, format!("{:?} must be true or false", k))),
        };
        // The VM gets a sane screen, whatever the panel measures.
        let side = |k: &str, usual: u16, min: u64, max: u64| match v.get(k) {
            None => Ok(usual),
            Some(n) => n.as_u64().map(|n| n.clamp(min, max) as u16).ok_or_else(|| Refused(400, format!("{:?} must be a whole number", k))),
        };
        let open = || {
            let url = v.get_str("url").ok_or(Refused(400, "\"url\" is missing".into()))?.to_string();
            let size = (side("width", 1280, 640, rfb::MAX_W.into())?, side("height", 800, 480, rfb::MAX_H.into())?);
            Ok(TorAsk::Open { url, pictures: switch("pictures")?, scripts: switch("scripts")?, size })
        };
        match v.get_str("do")? {
            "tor_open" => Some(open()),
            "tor_set" => Some(switch("pictures").and_then(|pictures| Ok(TorAsk::Set { pictures, scripts: switch("scripts")? }))),
            "tor_close" => Some(Ok(TorAsk::Close)),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Starting,
    Ready,
    Error,
}

/// One VM, from the click to the end.
struct Session {
    id: u64,
    phase: Phase,
    text: String,
    url: String,
    pictures: bool,
    scripts: bool,
    size: (u16, u16),
    /// The switches that the program was started with.
    started_with: (bool, bool),
    /// The input of the program. It ends with this, and the program then deletes its VM.
    commands: Option<SyncSender<String>>,
    /// There from the moment the VM is ready.
    socket: Option<PathBuf>,
    /// The program has ended; only its last text is left.
    over: bool,
}

#[derive(Default)]
struct State {
    /// `cachy-tor check` passed.
    ready: bool,
    session: Option<Session>,
    /// A program runs or is on its way out. The next one waits: only one VM at a time.
    running: bool,
    checking: bool,
    reader: Option<stream::Reader>,
    /// Of the newest stream.
    ticket: u64,
    next: u64,
    /// kestrel ends.
    shut: bool,
    changed: bool,
}

struct Inner {
    bin: PathBuf,
    times: Times,
    /// Held for a moment only, never while something is read or written.
    state: Mutex<State>,
    /// Something in `state` is different.
    turned: Condvar,
    /// The way into the VM, as long as a stream runs. Apart from `state`: writing can take a while.
    input: Mutex<Option<input::Input>>,
}

#[derive(Clone)]
pub struct Tor(Arc<Inner>);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `Builder`, because `thread::spawn` panics when no thread can be made.
fn thread(name: &str, run: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    std::thread::Builder::new().name(name.into()).stack_size(STACK).spawn(run).map(drop)
}

impl Session {
    /// False: the program does not take it.
    fn tell(&self, line: String) -> bool {
        self.commands.as_ref().is_some_and(|c| c.try_send(line).is_ok())
    }

    /// The switches go first: with the address they load the page only once.
    fn tell_all(&self, pictures: Option<bool>, scripts: Option<bool>, open: bool) -> Result<(), String> {
        let mut lines = Vec::new();
        lines.extend(pictures.map(|on| format!("{{\"pictures\":{}}}\n", on)));
        lines.extend(scripts.map(|on| format!("{{\"scripts\":{}}}\n", on)));
        if open {
            lines.push(format!("{{\"open\":{}}}\n", escape_str(&self.url)));
        }
        match lines.into_iter().all(|l| self.tell(l)) {
            true => Ok(()),
            false => Err("The Tor VM does not answer. Close it and open the address again.".into()),
        }
    }

    /// Changed switches, None for those that stay.
    fn switch(&mut self, pictures: bool, scripts: bool) -> (Option<bool>, Option<bool>) {
        let new = ((self.pictures != pictures).then_some(pictures), (self.scripts != scripts).then_some(scripts));
        (self.pictures, self.scripts) = (pictures, scripts);
        new
    }
}

impl State {
    /// The session with this number, if it is still the present one.
    fn of(&mut self, id: u64) -> Option<&mut Session> {
        self.session.as_mut().filter(|s| s.id == id)
    }

    fn drop_session(&mut self) {
        self.changed |= self.session.is_some();
        self.session = None;
        if let Some(r) = &self.reader {
            r.cut();
        }
    }
}

impl Tor {
    pub fn new(repo_root: &Path) -> Tor {
        Self::with(repo_root, TIMES)
    }

    fn with(repo_root: &Path, times: Times) -> Tor {
        let bin = repo_root.join("bin/cachy-tor");
        Tor(Arc::new(Inner { bin, times, state: Mutex::default(), turned: Condvar::new(), input: Mutex::default() }))
    }

    /// Finds out if the window can be used at all. It takes seconds, so the state follows later.
    pub fn check(&self) {
        let inner = self.0.clone();
        let _ = thread("gui-tor-check", move || drop(program::check(&inner)));
    }

    /// On the thread of the loop: nothing here waits.
    pub fn handle(&self, ask: TorAsk, cfg: &Config) -> Result<(), Refused> {
        match ask {
            TorAsk::Close => {
                self.close();
                Ok(())
            }
            TorAsk::Open { url, pictures, scripts, size } => {
                rules::tor_window(cfg).map_err(status(403))?;
                self.open(address::check(&url).map_err(status(400))?, pictures, scripts, size)
            }
            TorAsk::Set { pictures, scripts } => {
                rules::tor_window(cfg).map_err(status(403))?;
                self.set(pictures, scripts)
            }
        }
    }

    fn open(&self, url: String, pictures: bool, scripts: bool, size: (u16, u16)) -> Result<(), Refused> {
        let mut s = lock(&self.0.state);
        if s.shut {
            return refuse(409, "kestrel is ending.");
        }
        s.changed = true;
        if let Some(now) = s.session.as_mut().filter(|now| !now.over) {
            // the VM is there: the same browser goes to the new address
            let (p, c) = now.switch(pictures, scripts);
            now.url = url;
            now.text.clear();
            if now.socket.is_none() {
                now.phase = Phase::Starting; // sent as soon as it is ready
                return Ok(());
            }
            now.phase = Phase::Ready;
            return now.tell_all(p, c, true).map_err(status(503));
        }
        s.next += 1;
        let id = s.next;
        s.session = Some(Session {
            id, phase: Phase::Starting, text: "Starting the Tor VM".into(), url, pictures, scripts, size,
            started_with: (pictures, scripts), commands: None, socket: None, over: false,
        });
        drop(s);
        let inner = self.0.clone();
        thread("gui-tor", move || program::run(&inner, id)).map_err(|_| {
            lock(&self.0.state).drop_session();
            Refused(503, "The Tor VM could not start: this computer has no room for another thread.".into())
        })
    }

    fn set(&self, pictures: bool, scripts: bool) -> Result<(), Refused> {
        let mut s = lock(&self.0.state);
        let Some(now) = s.session.as_mut().filter(|now| !now.over) else { return refuse(409, "The Tor window is not open.") };
        let (p, c) = now.switch(pictures, scripts);
        let told = if now.socket.is_some() { now.tell_all(p, c, false) } else { Ok(()) };
        s.changed = true;
        told.map_err(status(503))
    }

    /// The VM goes away beside this. Does nothing without one.
    pub fn close(&self) {
        lock(&self.0.state).drop_session();
        self.0.turned.notify_all();
    }

    /// kestrel ends: returns when no program runs any more.
    pub fn end(&self) {
        let mut s = lock(&self.0.state);
        s.shut = true;
        s.drop_session();
        self.0.turned.notify_all();
        let longest = self.0.times.stop * 2 + Duration::from_secs(3);
        drop(self.0.turned.wait_timeout_while(s, longest, |s| s.running || s.checking || s.reader.is_some()));
    }

    /// Has something changed since the last call?
    pub fn news(&self) -> bool {
        std::mem::take(&mut lock(&self.0.state).changed)
    }

    /// `tor` and `tor_ready` of the state message.
    pub fn json(&self) -> (String, bool) {
        let s = lock(&self.0.state);
        let now = s.session.as_ref().map_or("null".into(), |s| {
            let state = match s.phase {
                Phase::Starting => "starting",
                Phase::Ready => "ready",
                Phase::Error => "error",
            };
            format!(
                r#"{{"state":"{}","text":{},"url":{},"pictures":{},"scripts":{}}}"#,
                state, escape_str(&clean(&s.text)), escape_str(&s.url), s.pictures, s.scripts
            )
        });
        (now, s.ready)
    }
}

#[cfg(all(test, unix))]
pub mod tests;
