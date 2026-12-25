//! Strip terminal control sequences from untrusted text (model output, web notes, research logs)
//! so nothing drawn on screen can move the cursor, clear the screen or retitle the terminal.

#[derive(Clone, Copy)]
enum St {
    Normal,
    Esc,
    Csi,
    Str, // OSC / DCS / APC / PM / SOS: until BEL or ST
    StrEsc,
}

/// Is this a character that no reader sees, or that changes how the text beside it looks?
pub fn is_hidden(c: char) -> bool {
    matches!(c as u32, 0xad | 0x61c | 0x180e | 0x200b..=0x200f | 0x2028..=0x202e | 0x2060..=0x206f | 0xfe00..=0xfe0f | 0xfeff | 0xe0000..=0xe0fff)
}

pub fn clean(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut st = St::Normal;
    for c in s.chars() {
        st = match st {
            St::Normal => match c {
                '\x1b' => St::Esc,
                '\u{9b}' => St::Csi,
                '\u{90}' | '\u{9d}' | '\u{9e}' | '\u{9f}' | '\u{98}' => St::Str,
                '\n' | '\t' => {
                    out.push(c);
                    St::Normal
                }
                c if (c as u32) < 0x20 || (0x7f..=0x9f).contains(&(c as u32)) => St::Normal,
                '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => St::Normal,
                c => {
                    out.push(c);
                    St::Normal
                }
            },
            St::Esc => match c {
                '[' => St::Csi,
                ']' | 'P' | '_' | '^' | 'X' => St::Str,
                _ => St::Normal, // two-byte escape: drop both
            },
            St::Csi => {
                if ('\x40'..='\x7e').contains(&c) {
                    St::Normal
                } else {
                    St::Csi
                }
            }
            St::Str => match c {
                '\x07' | '\u{9c}' => St::Normal,
                '\x1b' => St::StrEsc,
                _ => St::Str,
            },
            St::StrEsc => {
                if c == '\\' {
                    St::Normal
                } else {
                    St::Str
                }
            }
        };
    }
    out
}

#[cfg(test)]
mod tests {
    use super::clean;

    #[test]
    fn strips_osc_title() {
        assert_eq!(clean("a\x1b]0;pwned\x07b"), "ab");
    }
    #[test]
    fn strips_csi_clear() {
        assert_eq!(clean("x\x1b[2Jy"), "xy");
    }
    #[test]
    fn strips_c1_csi() {
        assert_eq!(clean("p\u{9b}31mq"), "pq");
    }
    /// OSC 52 lets text set the clipboard of the terminal.
    #[test]
    fn strips_osc_52() {
        for s in [
            "a\x1b]52;c;ZXZpbA==\x07b", "a\x1b]52;c;ZXZpbA==\x1b\\b", "a\u{9d}52;c;ZXZpbA==\u{9c}b", "a\u{9d}52;p;ZXZpbA==\x07b", "a\x1b]52;c;?\x07b", "a\x1b]52;c;ZX\nZpbA==\x07b",
            // tmux and screen pass on what is wrapped like this
            "a\x1bPtmux;\x1b\x1b]52;c;ZXZpbA==\x07b",
        ] {
            assert_eq!(clean(s), "ab", "{:?}", s);
        }
        for s in ["a\x1b]52;c;ZXZpbA==", "a\x1b]52;c;ZXZpbA==\x1b", "a\u{9d}52;c;ZXZpbA==\nmore"] {
            assert_eq!(clean(s), "a", "without an end: {:?}", s);
        }
        // what stays has no control character, so a terminal sees plain text
        for s in ["\x1b\x1b]52;c;ZQ==\x07", "\x1b[\x1b]52;c;ZQ==\x07", "\x1b]0;a\x1b\x1b]52;c;ZQ==\x07", &clean("\x1b\u{202e}]52;c;ZQ==\x07")] {
            assert!(!clean(s).chars().any(|c| c.is_control()), "{:?}", s);
        }
    }
    #[test]
    fn keeps_newline_and_tab() {
        assert_eq!(clean("l1\nl2\tz"), "l1\nl2\tz");
    }
    #[test]
    fn strips_bidi_override() {
        assert_eq!(clean("ok\u{202e}rev"), "okrev");
    }
    #[test]
    fn keeps_unicode_text() {
        assert_eq!(clean("héllo 日本"), "héllo 日本");
    }
}
