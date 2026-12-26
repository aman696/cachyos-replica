//! Pointer and keys of the page, into the VM. What is held down there is known here, so that nothing stays pressed when the
//! page goes away.

use crate::json::Val;
#[cfg(unix)]
use std::io::{Result, Write};
#[cfg(unix)]
use std::net::Shutdown;
#[cfg(unix)]
use std::os::unix::net::UnixStream;
#[cfg(unix)]
use std::time::Instant;

/// In one request.
const EVENTS: usize = 256;
/// Of a page that sends too much: so many at once, and so many a second.
const BURST: f64 = 1024.0;
const RATE: f64 = 800.0;
const HELD: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Event {
    /// Place and buttons: bits 0 to 2 are the buttons, 3 to 6 the wheel (up, down, left, right).
    Pointer(u16, u16, u8),
    /// X11 keysym; true: down.
    Key(u32, bool),
}

/// Characters, and the keys of a normal keyboard. No keys that switch consoles or screens.
fn is_key(k: u32) -> bool {
    let (dead, functions, unicode) = (0xfe50..=0xfe8f, 0xff08..=0xffff, 0x0100_0100..=0x0110_ffff);
    matches!(k, 0x20..=0x7e | 0xa0..=0xff | 0xfe03) || dead.contains(&k) || functions.contains(&k) || unicode.contains(&k)
}

/// All events of a request, or None if one of them is wrong.
pub fn read(events: &Val) -> Option<Vec<Event>> {
    let events = events.as_arr().filter(|e| e.len() <= EVENTS)?;
    events.iter().map(|e| match e.as_arr()? {
        [kind, x, y, b] if kind.as_str() == Some("m") => {
            let side = |v: &Val| u16::try_from(v.as_u64()?).ok();
            Some(Event::Pointer(side(x)?, side(y)?, u8::try_from(b.as_u64()?).ok().filter(|b| *b < 128)?))
        }
        [kind, k, down] if kind.as_str() == Some("k") => {
            let down = down.as_bool().or(match down.as_u64() { Some(0) => Some(false), Some(1) => Some(true), _ => None })?;
            Some(Event::Key(u32::try_from(k.as_u64()?).ok().filter(|k| is_key(*k))?, down))
        }
        _ => None,
    }).collect()
}

#[cfg(unix)]
pub struct Input {
    guest: UnixStream,
    pub size: (u16, u16),
    at: (u16, u16),
    buttons: u8,
    held: Vec<u32>,
    tokens: f64,
    since: Instant,
}

#[cfg(unix)]
fn pointer(out: &mut Vec<u8>, (x, y): (u16, u16), buttons: u8) {
    out.extend([5, buttons]);
    out.extend(x.to_be_bytes());
    out.extend(y.to_be_bytes());
}

#[cfg(unix)]
fn key(out: &mut Vec<u8>, k: u32, down: bool) {
    out.extend([4, u8::from(down), 0, 0]);
    out.extend(k.to_be_bytes());
}

#[cfg(unix)]
impl Input {
    /// `guest` has a time limit for writing.
    pub fn new(guest: UnixStream, size: (u16, u16)) -> Self {
        Input { guest, size, at: (0, 0), buttons: 0, held: Vec::new(), tokens: BURST, since: Instant::now() }
    }

    /// Whole or not at all: after a part of a message nothing more would be understood, so the stream ends then.
    pub fn send(&mut self, bytes: &[u8]) -> Result<()> {
        self.guest.write_all(bytes).inspect_err(|_| drop(self.guest.shutdown(Shutdown::Both)))
    }

    /// False: there were too many, and some are left out. What goes up again always gets through.
    pub fn apply(&mut self, events: &[Event]) -> Result<bool> {
        let now = Instant::now();
        self.tokens = (self.tokens + RATE * now.duration_since(self.since).as_secs_f64()).min(BURST);
        self.since = now;
        let (mut out, mut all) = (Vec::with_capacity(events.len() * 8), true);
        for e in events {
            let free = self.tokens >= 1.0;
            match *e {
                Event::Pointer(x, y, b) => {
                    let b = if free { b } else { b & self.buttons };
                    all &= free;
                    if free || b != self.buttons {
                        self.at = (x.min(self.size.0 - 1), y.min(self.size.1 - 1));
                        self.buttons = b;
                        pointer(&mut out, self.at, b);
                    }
                }
                Event::Key(k, true) => {
                    let known = self.held.contains(&k);
                    if !free || !known && self.held.len() >= HELD {
                        all = false;
                        continue;
                    }
                    if !known {
                        self.held.push(k);
                    }
                    key(&mut out, k, true);
                }
                Event::Key(k, false) => {
                    if let Some(i) = self.held.iter().position(|h| *h == k) {
                        self.held.swap_remove(i);
                        key(&mut out, k, false);
                    }
                }
            }
            self.tokens = (self.tokens - 1.0).max(0.0);
        }
        self.send(&out)?;
        Ok(all)
    }

    /// Everything goes up.
    pub fn release(&mut self) {
        let mut out = Vec::new();
        self.held.drain(..).for_each(|k| key(&mut out, k, false));
        if self.buttons != 0 {
            pointer(&mut out, self.at, 0);
            self.buttons = 0;
        }
        let _ = self.send(&out);
    }
}

#[cfg(not(unix))]
pub struct Input;

#[cfg(not(unix))]
impl Input {
    pub fn release(&mut self) {}
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::json::parse;
    use std::io::Read;

    fn events(s: &str) -> Option<Vec<Event>> {
        read(&parse(s).unwrap())
    }

    #[test]
    fn reads_only_what_the_page_may_send() {
        assert_eq!(events(r#"[["m",3,4,1],["k",65,true],["k",65293,0]]"#), Some(vec![Event::Pointer(3, 4, 1), Event::Key(65, true), Event::Key(0xff0d, false)]));
        for bad in [
            "{}", "[1]", "[[]]", r#"[["m",1,2]]"#, r#"[["m",-1,2,0]]"#, r#"[["m",1.5,2,0]]"#, r#"[["m",65536,2,0]]"#, r#"[["m",1,2,128]]"#, r#"[["k",0,true]]"#,
            r#"[["k",10,true]]"#, r#"[["k",65,2]]"#, r#"[["k",269025025,true]]"#, r#"[["k",4294967361,true]]"#, r#"[["x",1,true]]"#, r#"[["k",65,true],["k",65]]"#,
        ] {
            assert_eq!(events(bad), None, "{bad}");
        }
        assert!(events(&format!("[{}]", vec![r#"["k",65,true]"#; 256].join(","))).is_some());
        assert!(events(&format!("[{}]", vec![r#"["k",65,true]"#; 257].join(","))).is_none());
    }

    #[test]
    fn too_many_events_are_dropped_but_never_a_release() {
        let (a, mut b) = UnixStream::pair().unwrap();
        let mut i = Input::new(a, (100, 50));
        assert!(i.apply(&[Event::Key(65, true), Event::Pointer(500, 500, 1)]).unwrap());
        assert_eq!(i.at, (99, 49));
        let flood = [Event::Pointer(1, 1, 1); 256];
        let took = (0..20).filter(|_| i.apply(&flood).unwrap()).count();
        assert!((3..8).contains(&took), "{took}");
        assert!(!i.apply(&[Event::Key(66, true)]).unwrap() || took > 4);
        i.tokens = 0.0;
        i.apply(&[Event::Pointer(2, 2, 0), Event::Key(65, false)]).unwrap();
        assert_eq!((i.buttons, i.held.contains(&65)), (0, false));
        // more keys than hands
        i.tokens = BURST;
        i.release();
        let many: Vec<_> = (0..40).map(|k| Event::Key(0x30 + k, true)).collect();
        assert!(!i.apply(&many).unwrap() && i.held.len() == HELD);
        i.release();
        assert!(i.held.is_empty());
        drop(i);
        let mut all = Vec::new();
        b.read_to_end(&mut all).unwrap();
        assert_eq!(all[all.len() - 8..][..2], [4, 0], "the last thing is a key that goes up");
    }
}
