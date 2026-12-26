//! `GET /api/tor`: the screen for one page, and `tor_input`. Each stream is a connection of its own to the VM, so without a
//! page that looks nothing is asked for. The next update is asked for only when the last one is written to the page.

use super::super::api::{refuse, Refused};
use super::super::http::Response;
#[cfg(unix)]
use super::super::http::{Pipe, Stream};
#[cfg(unix)]
use super::input::{self, Input};
#[cfg(unix)]
use super::rfb::{Got, Screen};
#[cfg(unix)]
use super::{lock, Inner};
use super::Tor;
use crate::json::Val;
#[cfg(unix)]
use std::io::{ErrorKind, Result};
#[cfg(unix)]
use std::net::{Shutdown, TcpStream};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
#[cfg(unix)]
use std::path::PathBuf;
#[cfg(unix)]
use std::time::{Duration, Instant};

#[cfg(not(unix))]
pub struct Reader;

#[cfg(not(unix))]
impl Reader {
    pub fn cut(&self) {}
}

#[cfg(not(unix))]
impl Tor {
    pub fn stream(&self) -> std::result::Result<Response, Refused> {
        refuse(501, "The Tor VM window is only available on Linux.")
    }

    pub fn input(&self, _events: &Val) -> std::result::Result<(), Refused> {
        refuse(501, "The Tor VM window is only available on Linux.")
    }
}

#[cfg(unix)]
const NOTHING: [u8; 5] = [0; 5];
/// How soon a page that is gone is noticed.
#[cfg(unix)]
const LOOK: Duration = Duration::from_millis(250);
/// For the stream before this one to end.
#[cfg(unix)]
const HANDOVER: Duration = Duration::from_secs(3);
/// A VM that does not take its input any more.
#[cfg(unix)]
const WRITE: Duration = Duration::from_secs(1);

/// The stream that runs, to end it from elsewhere.
#[cfg(unix)]
pub struct Reader {
    page: TcpStream,
    guest: Option<UnixStream>,
}

#[cfg(unix)]
impl Reader {
    pub fn cut(&self) {
        let _ = self.page.shutdown(Shutdown::Both);
        if let Some(g) = &self.guest {
            // only the way in: what is held down can still go up
            let _ = g.shutdown(Shutdown::Read);
        }
    }
}

/// Takes the reader out, however its thread ends.
#[cfg(unix)]
struct Leave<'a>(&'a Inner);

#[cfg(unix)]
impl Drop for Leave<'_> {
    fn drop(&mut self) {
        if let Some(mut i) = lock(&self.0.input).take() {
            i.release();
        }
        lock(&self.0.state).reader = None;
        self.0.turned.notify_all();
    }
}

#[cfg(unix)]
impl Tor {
    pub fn stream(&self) -> std::result::Result<Response, Refused> {
        let s = lock(&self.0.state);
        let Some(id) = s.session.as_ref().filter(|s| !s.over).map(|s| s.id) else { return refuse(409, "The Tor window is not open.") };
        let inner = self.0.clone();
        let run = move |pipe: &Pipe| {
            if let Some(leave) = join(&inner, pipe) {
                let _ = watch(&inner, id, pipe); // the page comes again if it still wants to see it
                drop(leave);
            }
        };
        Ok(Response { status: 200, kind: "application/octet-stream".into(), stream: Some(Stream(Box::new(run))), ..Response::default() })
    }

    /// `tor_input`, on the thread of the connection.
    pub fn input(&self, events: &Val) -> std::result::Result<(), Refused> {
        let events = input::read(events).ok_or(Refused(400, "\"events\" must be a list of at most 256 pointer and key events".into()))?;
        let mut i = lock(&self.0.input);
        match i.as_mut().map(|i| i.apply(&events)) {
            None | Some(Err(_)) => refuse(409, "The screen of the Tor VM is not connected."),
            Some(Ok(false)) => refuse(429, "That was too much input at once; a part of it was left out."),
            Some(Ok(true)) => Ok(()),
        }
    }
}

/// The newest page gets the screen; the one before it ends first.
#[cfg(unix)]
fn join<'a>(inner: &'a Inner, pipe: &Pipe) -> Option<Leave<'a>> {
    let page = pipe.other_end().ok()?;
    let until = Instant::now() + HANDOVER;
    let mut s = lock(&inner.state);
    s.ticket += 1;
    let ticket = s.ticket;
    while let Some(r) = &s.reader {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return None;
        }
        r.cut();
        s = inner.turned.wait_timeout(s, left).unwrap_or_else(|e| e.into_inner()).0;
        if s.ticket != ticket {
            return None;
        }
    }
    s.reader = Some(Reader { page, guest: None });
    Some(Leave(inner))
}

/// Signs of life while nothing happens.
#[cfg(unix)]
struct Quiet<'a> {
    pipe: &'a Pipe<'a>,
    idle: Duration,
    last: Instant,
}

#[cfg(unix)]
impl Quiet<'_> {
    fn send(&mut self, bytes: &[u8]) -> Result<()> {
        self.last = Instant::now();
        self.pipe.send(bytes)
    }
    fn tick(&mut self) -> Result<()> {
        if self.pipe.gone() {
            return Err(ErrorKind::ConnectionAborted.into());
        }
        if self.last.elapsed() >= self.idle { self.send(&NOTHING) } else { Ok(()) }
    }
}

/// The socket of the screen, as soon as the VM is ready.
#[cfg(unix)]
fn socket(inner: &Inner, id: u64, page: &mut Quiet) -> Result<PathBuf> {
    loop {
        {
            let mut s = lock(&inner.state);
            let now = s.of(id).filter(|s| !s.over).ok_or(ErrorKind::NotFound)?;
            if let Some(p) = &now.socket {
                return Ok(p.clone());
            }
            drop(inner.turned.wait_timeout(s, LOOK));
        }
        page.tick()?;
    }
}

#[cfg(unix)]
fn watch(inner: &Inner, id: u64, pipe: &Pipe) -> Result<()> {
    let mut page = Quiet { pipe, idle: inner.times.idle, last: Instant::now() };
    let path = socket(inner, id, &mut page)?;
    let guest = UnixStream::connect(path)?;
    guest.set_write_timeout(Some(WRITE))?;
    {
        let mut s = lock(&inner.state);
        s.of(id).ok_or(ErrorKind::NotFound)?; // closed meanwhile
        if let Some(r) = &mut s.reader {
            r.guest = Some(guest.try_clone()?);
        }
    }
    let to_guest = guest.try_clone()?;
    let mut screen = Screen::open(guest, inner.times.guest)?;
    *lock(&inner.input) = Some(Input::new(to_guest, screen.size));
    screen.size_message(&mut |b| page.send(b))?;
    screen.flush(&mut |b| page.send(b))?;
    let request = |screen: &Screen, all: bool| {
        let mut i = lock(&inner.input);
        let i = i.as_mut().ok_or(ErrorKind::NotConnected)?;
        i.size = screen.size;
        i.send(&screen.request(all))
    };
    request(&screen, true)?;
    let mut asked = Instant::now();
    loop {
        if !screen.waits(LOOK)? {
            page.tick()?;
            continue;
        }
        if let Got::Update(all) = screen.message(&mut |b| page.send(b))? {
            std::thread::sleep(inner.times.frame.saturating_sub(asked.elapsed()));
            asked = Instant::now();
            request(&screen, all)?;
        }
    }
}
