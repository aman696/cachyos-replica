//! The client side of RFB 3.8 (RFC 6143), as far as the screen of the VM needs it: raw pixels and copies, no compression,
//! because the socket is local. The server is in the VM and untrusted: every number is checked, and none decides how much
//! memory is used.

#[cfg(unix)]
use std::io::{Error, ErrorKind, Read, Result, Write};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
#[cfg(unix)]
use std::time::{Duration, Instant};

pub const MAX_W: u16 = 2560;
pub const MAX_H: u16 = 1600;
/// Read at once from the socket.
const BUF: usize = 16 << 10;
/// Pixels of one message to the page. A whole row always fits.
const STRIP: usize = 64 << 10;
/// Text that the VM copied, or its name. It is read and thrown away.
const TEXT_MAX: u32 = 16 << 20;
/// Bells and the like in one second.
const NOISE: u32 = 200;
/// 5 bits red, 6 green, 5 blue, little endian.
const RGB565: [u8; 16] = [16, 16, 0, 1, 0, 31, 0, 63, 0, 31, 11, 5, 0, 0, 0, 0];

pub const SIZE: u8 = 1;
pub const RECT: u8 = 2;
pub const COPY: u8 = 3;

/// Where the messages for the page go.
#[cfg(unix)]
pub type Page<'a> = dyn FnMut(&[u8]) -> Result<()> + 'a;

#[cfg(unix)]
fn bad(why: &'static str) -> Error {
    Error::new(ErrorKind::InvalidData, why)
}

fn be16(b: &[u8]) -> u16 {
    u16::from_be_bytes([b[0], b[1]])
}

fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

#[cfg(unix)]
pub struct Screen {
    guest: UnixStream,
    /// For one piece of a message.
    time: Duration,
    buf: Box<[u8]>,
    start: usize,
    end: usize,
    /// Messages for the page that are not written yet.
    out: Vec<u8>,
    pub size: (u16, u16),
    noise: (Instant, u32),
}

/// What a message of the server was.
#[derive(Debug, PartialEq)]
pub enum Got {
    /// All of it is written to the page. True: the screen has another size now, so everything must come again.
    Update(bool),
    Other,
}

#[cfg(unix)]
impl Screen {
    /// The greeting, up to the size of the screen.
    pub fn open(guest: UnixStream, time: Duration) -> Result<Screen> {
        let mut s = Screen {
            guest, time, buf: vec![0; BUF].into(), start: 0, end: 0, out: Vec::with_capacity(2 * STRIP), size: (0, 0), noise: (Instant::now(), 0),
        };
        if &s.take::<12>()? != b"RFB 003.008\n" {
            return Err(bad("not RFB 3.8"));
        }
        s.guest.write_all(b"RFB 003.008\n")?;
        // no kinds at all: the server refuses and says why, which nobody needs
        let mut kinds = [0; 255];
        let n = s.take::<1>()?[0] as usize;
        s.read(&mut kinds[..n])?;
        if !kinds[..n].contains(&1) {
            return Err(bad("the server wants a password"));
        }
        s.guest.write_all(&[1])?;
        if s.take::<4>()? != [0; 4] {
            return Err(bad("refused"));
        }
        s.guest.write_all(&[1])?; // shared: an old connection may not be gone yet
        let init = s.take::<24>()?;
        s.resize(be16(&init), be16(&init[2..]))?;
        s.skip(be32(&init[20..]))?;
        let mut setup = vec![0, 0, 0, 0];
        setup.extend(RGB565);
        setup.extend([2, 0, 0, 3]);
        // copies, raw pixels, changes of the size
        for kind in [1i32, 0, -223] {
            setup.extend(kind.to_be_bytes());
        }
        s.guest.write_all(&setup)?;
        Ok(s)
    }

    /// Asks for the next update: of everything, or of what changes.
    pub fn request(&self, all: bool) -> [u8; 10] {
        let ((wa, wb), (ha, hb)) = (self.size.0.to_be_bytes().into(), self.size.1.to_be_bytes().into());
        [3, u8::from(!all), 0, 0, 0, 0, wa, wb, ha, hb]
    }

    /// Is there something to read? Waits at most this long.
    pub fn waits(&mut self, time: Duration) -> Result<bool> {
        if self.start < self.end {
            return Ok(true);
        }
        match self.fill(Instant::now() + time) {
            Err(e) if e.kind() == ErrorKind::TimedOut => Ok(false),
            r => r.map(|()| true),
        }
    }

    /// One message of the server, passed on to the page.
    pub fn message(&mut self, page: &mut Page) -> Result<Got> {
        match self.take::<1>()?[0] {
            0 => {
                let resized = self.update(page)?;
                self.flush(page)?;
                return Ok(Got::Update(resized));
            }
            1 => {
                let head = self.take::<5>()?;
                self.skip(u32::from(be16(&head[3..])) * 6)?;
            }
            2 => {}
            3 => {
                let head = self.take::<7>()?;
                self.skip(be32(&head[3..]))?;
            }
            _ => return Err(bad("unknown message")),
        }
        if self.noise.0.elapsed() > Duration::from_secs(1) {
            self.noise = (Instant::now(), 0);
        }
        self.noise.1 += 1;
        if self.noise.1 > NOISE { Err(bad("too many messages")) } else { Ok(Got::Other) }
    }

    fn update(&mut self, page: &mut Page) -> Result<bool> {
        let count = be16(&self.take::<3>()?[1..]);
        let mut resized = false;
        // A server that sends the screen again and again in one update would never let the page breathe.
        let mut left = 4 * u64::from(MAX_W) * u64::from(MAX_H);
        for _ in 0..count {
            let head = self.take::<12>()?;
            let [x, y, w, h] = [0, 2, 4, 6].map(|i| be16(&head[i..]));
            let kind = be32(&head[8..]) as i32;
            if kind == -223 {
                resized |= self.size != (w, h);
                self.resize(w, h)?;
                self.size_message(page)?;
                continue;
            }
            self.inside(x, y, w, h)?;
            left = left.checked_sub(u64::from(w) * u64::from(h)).ok_or(bad("too many pixels"))?;
            match kind {
                0 => self.raw(x, y, w, h, page)?,
                1 => {
                    let from = self.take::<4>()?;
                    let (fx, fy) = (be16(&from), be16(&from[2..]));
                    self.inside(fx, fy, w, h)?;
                    if w > 0 && h > 0 {
                        self.begin(COPY, &[x, y, w, h, fx, fy], 0, page)?;
                    }
                }
                _ => return Err(bad("unknown encoding")),
            }
        }
        Ok(resized)
    }

    /// In strips, so that no buffer ever holds more than a small part of the screen.
    fn raw(&mut self, x: u16, y: u16, w: u16, h: u16, page: &mut Page) -> Result<()> {
        if w == 0 || h == 0 {
            return Ok(());
        }
        let row = usize::from(w) * 2;
        let (mut y, mut left) = (y, h);
        while left > 0 {
            let rows = left.min((STRIP / row) as u16);
            let bytes = row * usize::from(rows);
            self.begin(RECT, &[x, y, w, rows], bytes, page)?;
            let at = self.out.len();
            self.out.resize(at + bytes, 0);
            let mut out = std::mem::take(&mut self.out);
            let done = self.read(&mut out[at..]);
            self.out = out;
            done?;
            (y, left) = (y + rows, left - rows);
        }
        Ok(())
    }

    pub fn size_message(&mut self, page: &mut Page) -> Result<()> {
        self.begin(SIZE, &[self.size.0, self.size.1], 0, page)
    }

    /// Head and numbers of a message for the page; `more` bytes follow.
    fn begin(&mut self, kind: u8, numbers: &[u16], more: usize, page: &mut Page) -> Result<()> {
        if self.out.len() + more + 32 > 2 * STRIP {
            self.flush(page)?;
        }
        self.out.push(kind);
        self.out.extend(((numbers.len() * 2 + more) as u32).to_be_bytes());
        numbers.iter().for_each(|n| self.out.extend(n.to_be_bytes()));
        Ok(())
    }

    pub fn flush(&mut self, page: &mut Page) -> Result<()> {
        if !self.out.is_empty() {
            page(&self.out)?;
            self.out.clear();
        }
        Ok(())
    }

    fn resize(&mut self, w: u16, h: u16) -> Result<()> {
        if !(1..=MAX_W).contains(&w) || !(1..=MAX_H).contains(&h) {
            return Err(bad("size of the screen"));
        }
        self.size = (w, h);
        Ok(())
    }

    fn inside(&self, x: u16, y: u16, w: u16, h: u16) -> Result<()> {
        let fits = |at: u16, len: u16, max: u16| u32::from(at) + u32::from(len) <= u32::from(max);
        if fits(x, w, self.size.0) && fits(y, h, self.size.1) { Ok(()) } else { Err(bad("outside of the screen")) }
    }

    fn take<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut out = [0; N];
        self.read(&mut out).map(|()| out)
    }

    fn skip(&mut self, n: u32) -> Result<()> {
        if n > TEXT_MAX {
            return Err(bad("too long"));
        }
        let (mut left, until) = (n as usize, Instant::now() + self.time);
        while left > 0 {
            if self.start == self.end {
                self.fill(until)?;
            }
            let n = left.min(self.end - self.start);
            self.start += n;
            left -= n;
        }
        Ok(())
    }

    fn read(&mut self, out: &mut [u8]) -> Result<()> {
        let until = Instant::now() + self.time;
        let mut at = 0;
        while at < out.len() {
            if self.start == self.end {
                if out.len() - at >= BUF {
                    at += self.receive(until, Some(&mut out[at..]))?;
                    continue;
                }
                self.fill(until)?;
            }
            let n = (out.len() - at).min(self.end - self.start);
            out[at..at + n].copy_from_slice(&self.buf[self.start..self.start + n]);
            (at, self.start) = (at + n, self.start + n);
        }
        Ok(())
    }

    fn fill(&mut self, until: Instant) -> Result<()> {
        self.end = self.receive(until, None)?;
        self.start = 0;
        Ok(())
    }

    /// At least one byte, into `to` or the buffer.
    fn receive(&mut self, until: Instant, to: Option<&mut [u8]>) -> Result<usize> {
        let to = to.unwrap_or(&mut self.buf);
        loop {
            let left = until.saturating_duration_since(Instant::now());
            if left < Duration::from_millis(1) {
                return Err(ErrorKind::TimedOut.into());
            }
            self.guest.set_read_timeout(Some(left))?;
            match self.guest.read(to) {
                Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(n) => return Ok(n),
                Err(e) if matches!(e.kind(), ErrorKind::Interrupted | ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(e) => return Err(e),
            }
        }
    }
}
