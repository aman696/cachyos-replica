//! What a terminal has printed, as plain text: escape sequences are left out, and \r and backspace write over the line as
//! on a simple terminal. Nothing here ever answers the program: a terminal that is asked for its cursor or its name would
//! type the reply, and then a file that is only shown could type.

use crate::sanitize;

/// Bytes of finished lines that are kept, the newest.
pub(super) const KEEP: usize = 256 * 1024;
/// A line that grows beyond this is taken as finished, so that it cannot be written over any more.
const LINE: usize = 8192;
/// A title or the like without an end stops being one after this many characters.
const STRING: usize = 4096;

#[derive(Default)]
enum Esc {
    #[default]
    None,
    Start,
    /// One more character belongs to it, such as "(B".
    One,
    Csi(String),
    /// Title, clipboard and the like. The flag: an ESC came, and with "\" it is the end.
    Str(usize, bool),
}

#[derive(Default)]
pub(super) struct Screen {
    /// Finished lines.
    text: String,
    /// Bytes that `text` has lost at its start.
    dropped: usize,
    line: Vec<char>,
    col: usize,
    esc: Esc,
    /// The start of a character whose other bytes have not come yet.
    partial: Vec<u8>,
    /// Up to here, counted with `dropped`, Qwen has the text, and this part of the line after it.
    given: usize,
    given_line: String,
    /// Goes up with everything that comes.
    pub(super) changes: u64,
}

impl Screen {
    pub(super) fn push(&mut self, bytes: &[u8]) {
        self.changes += 1;
        let all = [std::mem::take(&mut self.partial), bytes.to_vec()].concat();
        let mut rest = &all[..];
        while !rest.is_empty() {
            let good = match std::str::from_utf8(rest) {
                Ok(s) => s.len(),
                Err(e) => e.valid_up_to(),
            };
            std::str::from_utf8(&rest[..good]).unwrap_or_default().chars().for_each(|c| self.put(c));
            rest = &rest[good..];
            match std::str::from_utf8(rest).err().map(|e| e.error_len()) {
                Some(Some(bad)) => {
                    self.put('\u{fffd}');
                    rest = &rest[bad..];
                }
                Some(None) => {
                    self.partial = rest.to_vec();
                    break;
                }
                None => {}
            }
        }
        if self.text.len() > KEEP + KEEP / 8 {
            let mut cut = self.text.len() - KEEP;
            while !self.text.is_char_boundary(cut) {
                cut += 1;
            }
            self.text.drain(..cut);
            self.dropped += cut;
        }
    }

    fn put(&mut self, c: char) {
        self.esc = match std::mem::take(&mut self.esc) {
            Esc::None => match c {
                '\x1b' => Esc::Start,
                '\u{9b}' => Esc::Csi(String::new()),
                '\u{90}' | '\u{98}' | '\u{9d}' | '\u{9e}' | '\u{9f}' => Esc::Str(0, false),
                c => return self.print(c),
            },
            Esc::Start => match c {
                '\x1b' => Esc::Start,
                '[' => Esc::Csi(String::new()),
                ']' | 'P' | '_' | '^' | 'X' => Esc::Str(0, false),
                '(' | ')' | '*' | '+' | '#' | '%' | ' ' => Esc::One,
                _ => Esc::None,
            },
            Esc::One => Esc::None,
            Esc::Csi(_) if c == '\x1b' => Esc::Start,
            // broken off: such a sequence holds no control characters
            Esc::Csi(_) if c.is_control() => return self.print(c),
            Esc::Csi(p) if ('\x40'..='\x7e').contains(&c) => return self.edit(c, &p),
            Esc::Csi(mut p) => {
                if p.len() < 32 {
                    p.push(c);
                }
                Esc::Csi(p)
            }
            Esc::Str(_, true) if c == '\\' => Esc::None,
            Esc::Str(n, _) if matches!(c, '\x07' | '\u{9c}') || n >= STRING => Esc::None,
            Esc::Str(n, _) => Esc::Str(n + 1, c == '\x1b'),
        };
    }

    fn print(&mut self, c: char) {
        match c {
            '\n' => {
                self.end_line();
                self.text.push('\n');
            }
            '\r' => self.col = 0,
            '\x08' => self.col = self.col.saturating_sub(1),
            '\t' => (0..8 - self.col % 8).for_each(|_| self.write(' ')),
            c if c.is_control() => {}
            c => self.write(c),
        }
    }

    fn write(&mut self, c: char) {
        match self.line.get_mut(self.col) {
            Some(old) => *old = c,
            None => self.line.push(c),
        }
        self.col += 1;
        if self.line.len() >= LINE {
            self.end_line();
        }
    }

    fn end_line(&mut self) {
        self.text.extend(self.line.drain(..));
        self.col = 0;
    }

    /// The sequences that programs use to write over a line, such as a progress bar. All others change nothing.
    fn edit(&mut self, what: char, params: &str) {
        let n = params.parse::<usize>().unwrap_or(1).max(1);
        match (what, params) {
            ('K', "" | "0") => self.line.truncate(self.col),
            ('K', "2") => {
                self.line.clear();
                self.col = 0;
            }
            ('G', _) => self.col = (n - 1).min(self.line.len()),
            ('C', _) => self.col = self.col.saturating_add(n).min(self.line.len()),
            ('D', _) => self.col = self.col.saturating_sub(n),
            ('P', _) => drop(self.line.drain(self.col..self.col.saturating_add(n).min(self.line.len()))),
            _ => {}
        }
    }

    /// Is there a line without an end, such as a prompt?
    pub(super) fn asks(&self) -> bool {
        self.line.iter().any(|c| !c.is_whitespace())
    }

    /// Is there anything that `news` would give?
    pub(super) fn has_news(&self) -> bool {
        self.given < self.dropped + self.text.len() || self.line.iter().collect::<String>() != self.given_line
    }

    /// What came since the last call, and the bytes of it that are lost.
    pub(super) fn news(&mut self) -> (String, usize) {
        let from = self.given.max(self.dropped);
        let lost = from - self.given;
        let line: String = self.line.iter().collect();
        let all = format!("{}{}", &self.text[from - self.dropped..], line);
        // the start of its first line was given already, unless it was written over
        let new = all.strip_prefix(self.given_line.as_str()).filter(|_| lost == 0).unwrap_or(&all);
        let new = sanitize::clean(new);
        self.given = self.dropped + self.text.len();
        self.given_line = line;
        (new, lost)
    }

    /// The last `max` bytes, for the user.
    pub(super) fn end(&self, max: usize) -> String {
        let all = self.text.clone() + &self.line.iter().collect::<String>();
        let mut at = all.len().saturating_sub(max);
        while !all.is_char_boundary(at) {
            at += 1;
        }
        sanitize::clean(&all[at..])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(parts: &[&[u8]]) -> String {
        let mut s = Screen::default();
        parts.iter().for_each(|p| s.push(p));
        s.end(usize::MAX)
    }

    #[test]
    fn escape_codes_go_and_lines_are_written_over() {
        for (raw, want) in [
            ("a\x1b[31mred\x1b[0m\r\nb", "ared\nb"),
            ("\x1b]0;title\x07x\x1b]52;c;ZQ==\x1b\\y\x1bPq#0\x1b\\z\x1b(Bw", "xyzw"),
            ("10%\r20%\r100%\n", "100%\n"),
            ("long line\rab\x1b[K\n", "ab\n"),
            ("abc\x08\x08X", "aXc"),
            ("x\x08\x08\x08y", "y"),
            ("a\tb\x07\x00\x0c", "a       b"),
            ("\u{9b}31mp\u{9d}t\u{9c}q\u{202e}r", "pqr"),
            ("\x1b[6n\x1b[c\x1b[?1049h\x1b[2J.", "."),
            ("\x1b[12\nnext", "\nnext"),
            ("abcdef\x1b[4D\x1b[2P!", "ab!f"),
            ("old\x1b[2Knew", "new"),
        ] {
            assert_eq!(shown(&[raw.as_bytes()]), want, "{:?}", raw);
            // in the smallest pieces
            assert_eq!(shown(&raw.as_bytes().chunks(1).collect::<Vec<_>>()), want, "{:?}", raw);
        }
        assert_eq!(shown(&[b"a\xff", "é".as_bytes()]), "a\u{fffd}é");
        let endless = format!("\x1b]0;{}after", "x".repeat(STRING));
        assert!(shown(&[endless.as_bytes()]).ends_with("after"), "a title without an end does not hide all that follows");
        assert!(!shown(&[b"\x1b\x1b\x1b[\x1b]\x1bP\x01\x02\x7f ok"]).chars().any(|c| c.is_control()));
    }

    #[test]
    fn only_the_newest_text_is_kept() {
        let mut s = Screen::default();
        for i in 0..60_000 {
            s.push(format!("line {}\n", i).as_bytes());
        }
        let all = s.end(usize::MAX);
        assert!((KEEP..=KEEP + KEEP / 8).contains(&all.len()) && all.ends_with("line 59999\n"), "{}", all.len());
        let (news, lost) = s.news();
        assert!(news == all && lost > 200_000, "{}", lost);
        assert!(s.end(100).len() <= 100);
        // no line end at all
        let mut s = Screen::default();
        s.push("é".repeat(KEEP).as_bytes());
        assert!(s.end(usize::MAX).len() <= KEEP + KEEP / 8 + 2 * LINE && s.line.len() < LINE);
    }

    #[test]
    fn news_come_once() {
        let mut s = Screen::default();
        assert!(!s.has_news());
        s.push(b"hello\n$ ");
        assert!(s.has_news() && s.asks());
        assert_eq!(s.news(), ("hello\n$ ".into(), 0));
        assert!(!s.has_news());
        s.push(b"ls\r\na.txt\r\n$ ");
        assert_eq!(s.news().0, "ls\na.txt\n$ ");
        s.push(b"\rXY");
        assert_eq!(s.news().0, "XY", "written over: the line as it is now");
        s.push(b"\n");
        assert!(!s.asks());
        assert_eq!(s.news().0, "\n");
    }
}
