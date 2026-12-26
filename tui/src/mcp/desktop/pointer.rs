//! A mouse of kestrel's own, for windows whose elements cannot be clicked by name.
//!
//! Hyprland takes a virtual pointer from every program of the user over its normal Wayland connection (protocol
//! wlr-virtual-pointer-unstable-v1), so nobody has to open /dev/uinput, through which any program could type anywhere. Only
//! the few messages for one click are written here. The button is pressed only after the desktop itself has said that the
//! pointer is at the right place.

use crate::vision::Area;

#[derive(Debug, PartialEq)]
pub(super) enum Missed {
    NotPressed(String),
    /// The button may have been pressed.
    #[cfg_attr(not(unix), allow(dead_code))]
    Unknown(String),
}

#[cfg(not(unix))]
pub fn there() -> bool {
    false
}

#[cfg(not(unix))]
pub(super) fn click(_point: (i64, i64), _all: Area, _there: impl FnOnce() -> Result<(), String>) -> Result<(), Missed> {
    Err(Missed::NotPressed("virtual pointer is only available on Linux/Wayland".into()))
}

#[cfg(unix)]
mod unix_impl {
    use super::{Area, Missed};
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    use std::path::PathBuf;
    use std::time::Duration;

    const MANAGER: &str = "zwlr_virtual_pointer_manager_v1";
    const LEFT: u32 = 0x110;
    /// Between press and release: some programs do not count a shorter one.
    const HOLD: Duration = Duration::from_millis(40);
    const LIMIT: Duration = Duration::from_secs(2);
    /// No answer to these few requests is longer.
    const ANSWER_MAX: usize = 1 << 20;

    // the first objects of a connection; the numbers of the later ones must follow without a gap
    const DISPLAY: u32 = 1;
    const REGISTRY: u32 = 2;

    struct Wayland {
        socket: UnixStream,
        last: u32,
        pointer: u32,
        start: std::time::Instant,
    }

    fn words(w: &[u32]) -> Vec<u8> {
        w.iter().flat_map(|x| x.to_ne_bytes()).collect()
    }

    /// A text with its length and a zero at the end, filled up to whole words.
    fn string(s: &str) -> Vec<u8> {
        let mut v = words(&[s.len() as u32 + 1]);
        v.extend(s.bytes());
        v.resize(4 + (s.len() + 4) / 4 * 4, 0);
        v
    }

    fn word(b: &[u8], at: usize) -> Option<u32> {
        Some(u32::from_ne_bytes(b.get(at..at + 4)?.try_into().ok()?))
    }

    impl Wayland {
        fn new(socket: UnixStream) -> Result<Wayland, String> {
            let limits = socket.set_read_timeout(Some(LIMIT)).and_then(|()| socket.set_write_timeout(Some(LIMIT)));
            limits.map_err(|e| e.to_string())?;
            Ok(Wayland { socket, last: REGISTRY, pointer: 0, start: std::time::Instant::now() })
        }

        fn new_id(&mut self) -> u32 {
            self.last += 1;
            self.last
        }

        fn send(&mut self, object: u32, request: u32, args: &[u8]) -> Result<(), String> {
            let mut m = words(&[object, ((args.len() as u32 + 8) << 16) | request]);
            m.extend(args);
            self.socket.write_all(&m).map_err(|e| format!("the desktop does not listen: {}", e))
        }

        /// Wait until the desktop has done all that was asked. `event` gets each message: object, number, content.
        fn done(&mut self, mut event: impl FnMut(u32, u32, &[u8])) -> Result<(), String> {
            let callback = self.new_id();
            self.send(DISPLAY, 0, &words(&[callback]))?;
            let mut left = ANSWER_MAX;
            loop {
                let mut head = [0; 8];
                self.socket.read_exact(&mut head).map_err(|e| format!("the desktop does not answer: {}", e))?;
                let (object, second) = (word(&head, 0).unwrap_or(0), word(&head, 4).unwrap_or(0));
                let size = (second >> 16) as usize;
                left = left.checked_sub(size).filter(|_| size >= 8).ok_or("the desktop gives a strange answer")?;
                let mut body = vec![0; size - 8];
                self.socket.read_exact(&mut body).map_err(|e| format!("the desktop does not answer: {}", e))?;
                match (object, second & 0xffff) {
                    (DISPLAY, 0) => return Err("the desktop refuses a virtual pointer".into()),
                    (o, 0) if o == callback => return Ok(()),
                    (o, n) => event(o, n, &body),
                }
            }
        }

        /// Get a pointer. Err: this desktop has none.
        fn pointer(&mut self) -> Result<(), String> {
            self.send(DISPLAY, 1, &words(&[REGISTRY]))?;
            let mut name = None;
            self.done(|object, event, b| {
                let is_it = object == REGISTRY && event == 0 && word(b, 4).and_then(|n| b.get(8..(8 + n as usize).checked_sub(1)?)) == Some(MANAGER.as_bytes());
                name = if is_it { word(b, 0) } else { name };
            })?;
            let name = name.ok_or("this desktop has no virtual pointer")?;
            let mut bind = words(&[name]);
            bind.extend(string(MANAGER));
            let manager = self.new_id();
            self.pointer = self.new_id();
            bind.extend(words(&[1, manager]));
            self.send(REGISTRY, 0, &bind)?;
            self.send(manager, 0, &words(&[0, self.pointer]))
        }

        fn time(&self) -> u32 {
            self.start.elapsed().as_millis() as u32
        }

        fn button(&mut self, down: bool) -> Result<(), String> {
            self.send(self.pointer, 2, &words(&[self.time(), LEFT, down.into()]))?;
            self.send(self.pointer, 4, &[])?;
            self.done(|_, _, _| {})
        }

        /// `all`: the whole desktop. `there`: what the desktop says about the place of the pointer.
        fn click(&mut self, (x, y): (i64, i64), all: Area, there: impl FnOnce() -> Result<(), String>) -> Result<(), Missed> {
            let not = Missed::NotPressed;
            self.pointer().map_err(not)?;
            let at = [self.time(), (x - all.x) as u32, (y - all.y) as u32, all.w as u32, all.h as u32];
            self.send(self.pointer, 1, &words(&at)).and_then(|()| self.send(self.pointer, 4, &[])).and_then(|()| self.done(|_, _, _| {})).map_err(not)?;
            there().map_err(not)?;
            let down = self.button(true);
            std::thread::sleep(HOLD);
            // in any case: a button that stays down would drag things around
            let up = self.button(false);
            let _ = self.send(self.pointer, 8, &[]);
            down.and(up).map_err(Missed::Unknown)
        }
    }

    fn connect() -> Result<Wayland, String> {
        let name = std::env::var_os("WAYLAND_DISPLAY").filter(|n| !n.is_empty()).ok_or("there is no Wayland desktop")?;
        // (an absolute name replaces the folder)
        let path = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_default()).join(name);
        Wayland::new(UnixStream::connect(path).map_err(|e| format!("the desktop does not answer: {}", e))?)
    }

    /// Can kestrel move the mouse here? Nothing is moved.
    pub fn there() -> bool {
        (!cfg!(test) || std::env::var_os("KESTREL_LIVE_SCREEN").is_some()) && connect().and_then(|mut w| w.pointer().and_then(|()| w.done(|_, _, _| {}))).is_ok()
    }

    /// Click a point of the desktop, in its units.
    pub(super) fn click(point: (i64, i64), all: Area, there: impl FnOnce() -> Result<(), String>) -> Result<(), Missed> {
        connect().map_err(Missed::NotPressed)?.click(point, all, there)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// A desktop that offers these interfaces. Returns the messages it got: object, request, words.
        fn desktop(mut s: UnixStream, offers: Vec<&'static str>) -> std::thread::JoinHandle<Vec<(u32, u32, Vec<u32>)>> {
            std::thread::spawn(move || {
                let mut got = Vec::new();
                let mut head = [0; 8];
                while s.read_exact(&mut head).is_ok() {
                    let (object, second) = (word(&head, 0).unwrap(), word(&head, 4).unwrap());
                    let mut body = vec![0; (second >> 16) as usize - 8];
                    s.read_exact(&mut body).unwrap();
                    let args: Vec<u32> = body.chunks(4).map(|c| word(c, 0).unwrap()).collect();
                    let mut say = |o: u32, e: u32, b: Vec<u8>| {
                        let mut m = words(&[o, ((b.len() as u32 + 8) << 16) | e]);
                        m.extend(b);
                        s.write_all(&m).unwrap();
                    };
                    match (object, second & 0xffff) {
                        (DISPLAY, 0) => say(args[0], 0, words(&[1])),
                        (DISPLAY, 1) => offers.iter().enumerate().for_each(|(i, n)| say(REGISTRY, 0, [words(&[i as u32 + 10]), string(n), words(&[2])].concat())),
                        (o, r) => got.push((o, r, args)),
                    }
                }
                got
            })
        }

        const ALL: Area = Area { x: -100, y: 0, w: 3000, h: 1200 };

        #[test]
        fn one_click_at_the_right_place() {
            let (a, b) = UnixStream::pair().unwrap();
            let d = desktop(b, vec!["wl_seat", MANAGER, "wl_output"]);
            Wayland::new(a).unwrap().click((250, 40), ALL, || Ok(())).unwrap();
            let got = d.join().unwrap();
            assert_eq!((got[0].0, got[0].1, got[0].2[0]), (REGISTRY, 0, 11), "the one it wants by its number");
            assert_eq!((got[0].2.last(), &got[1]), (Some(&4), &(4, 0, vec![0, 5])), "numbers without a gap");
            assert_eq!((got[2].1, &got[2].2[1..]), (1, &[350, 40, 3000, 1200][..]));
            let rest: Vec<(u32, Vec<u32>)> = got[3..].iter().map(|m| (m.1, m.2.iter().skip(1).copied().collect())).collect();
            assert_eq!(rest, [(4, vec![]), (2, vec![LEFT, 1]), (4, vec![]), (2, vec![LEFT, 0]), (4, vec![]), (8, vec![])]);
        }

        #[test]
        fn nothing_is_pressed_at_a_wrong_place_or_without_a_pointer() {
            let (a, b) = UnixStream::pair().unwrap();
            let d = desktop(b, vec![MANAGER]);
            assert_eq!(Wayland::new(a).unwrap().click((1, 1), ALL, || Err("elsewhere".into())), Err(Missed::NotPressed("elsewhere".into())));
            assert!(d.join().unwrap().iter().all(|m| m.1 != 2));
            let (a, b) = UnixStream::pair().unwrap();
            let d = desktop(b, vec!["wl_seat"]);
            assert_eq!(Wayland::new(a).unwrap().click((1, 1), ALL, || Ok(())), Err(Missed::NotPressed("this desktop has no virtual pointer".into())));
            assert!(d.join().unwrap().is_empty());
            // one that hangs up
            let (a, b) = UnixStream::pair().unwrap();
            drop(b);
            assert!(matches!(Wayland::new(a).unwrap().click((1, 1), ALL, || Ok(())), Err(Missed::NotPressed(_))));
        }

        #[test]
        fn texts_fill_whole_words() {
            for (s, len) in [("abc", 8), ("abcd", 12), ("", 8)] {
                assert_eq!(string(s).len(), len, "{:?}", s);
            }
        }
    }
}

#[cfg(unix)]
pub use unix_impl::there;
#[cfg(unix)]
pub(super) use unix_impl::click;
