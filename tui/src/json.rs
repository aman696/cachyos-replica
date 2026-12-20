//! Zero-dependency JSON parser and serializer (no serde crate).

use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq)]
pub enum Val {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Val>),
    Obj(BTreeMap<String, Val>),
}

impl Val {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Val::Str(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Val::Bool(b) => Some(*b),
            _ => None,
        }
    }
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Val::Num(n) => Some(*n),
            _ => None,
        }
    }
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Val::Num(n) if n.is_finite() && n.fract() == 0.0 && *n >= 0.0 && *n <= u64::MAX as f64 => {
                Some(*n as u64)
            }
            _ => None,
        }
    }
    pub fn as_arr(&self) -> Option<&[Val]> {
        match self {
            Val::Arr(a) => Some(a),
            _ => None,
        }
    }
    pub fn as_obj(&self) -> Option<&BTreeMap<String, Val>> {
        match self {
            Val::Obj(m) => Some(m),
            _ => None,
        }
    }
    pub fn get(&self, key: &str) -> Option<&Val> {
        self.as_obj()?.get(key)
    }
    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.get(key)?.as_str()
    }
    pub fn to_json(&self) -> String {
        let mut out = String::new();
        self.write_json(&mut out);
        out
    }
    fn write_json(&self, out: &mut String) {
        match self {
            Val::Null => out.push_str("null"),
            Val::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Val::Num(n) => {
                if n.is_finite() {
                    if n.fract() == 0.0 && n.abs() < 9e15 {
                        out.push_str(&format!("{}", *n as i64));
                    } else {
                        out.push_str(&format!("{}", n));
                    }
                } else {
                    out.push_str("null");
                }
            }
            Val::Str(s) => out.push_str(&escape_str(s)),
            Val::Arr(arr) => {
                out.push('[');
                for (i, v) in arr.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    v.write_json(out);
                }
                out.push(']');
            }
            Val::Obj(map) => {
                out.push('{');
                for (i, (k, v)) in map.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&escape_str(k));
                    out.push(':');
                    v.write_json(out);
                }
                out.push('}');
            }
        }
    }
}

pub fn escape_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

const MAX_DEPTH: usize = 64;

pub fn parse(input: &str) -> Result<Val, String> {
    let mut p = Parser {
        b: input.as_bytes(),
        i: 0,
        depth: 0,
    };
    let v = p.parse_val()?;
    p.ws();
    if p.i != p.b.len() {
        return Err(format!("trailing bytes at {}", p.i));
    }
    Ok(v)
}

/// Extract and parse the first complete JSON object embedded inside arbitrary text.
pub fn parse_first_object(input: &str) -> Option<Val> {
    let bytes = input.as_bytes();
    let mut start = 0;
    while let Some(rel) = input[start..].find('{') {
        let pos = start + rel;
        let mut p = Parser {
            b: bytes,
            i: pos,
            depth: 0,
        };
        if let Ok(v @ Val::Obj(_)) = p.parse_val() {
            return Some(v);
        }
        start = pos + 1;
    }
    None
}

struct Parser<'a> {
    b: &'a [u8],
    i: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn ws(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\t' | b'\r' | b'\n') {
            self.i += 1;
        }
    }
    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }
    fn next_byte(&mut self) -> Result<u8, String> {
        let c = *self.b.get(self.i).ok_or_else(|| "unexpected eof".to_string())?;
        self.i += 1;
        Ok(c)
    }
    fn expect(&mut self, ch: u8) -> Result<(), String> {
        let got = self.next_byte()?;
        if got == ch {
            Ok(())
        } else {
            Err(format!("expected '{}' got '{}' at {}", ch as char, got as char, self.i))
        }
    }
    fn parse_val(&mut self) -> Result<Val, String> {
        self.ws();
        match self.peek().ok_or_else(|| "unexpected eof".to_string())? {
            b'n' => {
                self.consume_lit(b"null")?;
                Ok(Val::Null)
            }
            b't' => {
                self.consume_lit(b"true")?;
                Ok(Val::Bool(true))
            }
            b'f' => {
                self.consume_lit(b"false")?;
                Ok(Val::Bool(false))
            }
            b'"' => Ok(Val::Str(self.parse_str()?)),
            b'[' => self.parse_arr(),
            b'{' => self.parse_obj(),
            b'-' | b'0'..=b'9' => self.parse_num(),
            c => Err(format!("unexpected byte '{}' at {}", c as char, self.i)),
        }
    }
    fn consume_lit(&mut self, lit: &[u8]) -> Result<(), String> {
        if self.b[self.i..].starts_with(lit) {
            self.i += lit.len();
            Ok(())
        } else {
            Err(format!("bad literal at {}", self.i))
        }
    }
    fn parse_str(&mut self) -> Result<String, String> {
        self.expect(b'"')?;
        let mut out = String::new();
        while self.i < self.b.len() {
            let c = self.next_byte()?;
            if c == b'"' {
                return Ok(out);
            }
            if c == b'\\' {
                let esc = self.next_byte()?;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            if self.b[self.i..].starts_with(b"\\u") {
                                let saved = self.i;
                                self.i += 2;
                                let low = self.parse_hex4()?;
                                if (0xDC00..=0xDFFF).contains(&low) {
                                    let full = 0x10000
                                        + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                                    if let Some(ch) = char::from_u32(full) {
                                        out.push(ch);
                                    }
                                } else {
                                    self.i = saved;
                                    out.push('\u{FFFD}');
                                }
                            } else {
                                out.push('\u{FFFD}');
                            }
                        } else if (0xDC00..=0xDFFF).contains(&code) {
                            out.push('\u{FFFD}');
                        } else if let Some(ch) = char::from_u32(code as u32) {
                            out.push(ch);
                        }
                    }
                    other => return Err(format!("invalid escape '\\{}' at {}", other as char, self.i)),
                }
            } else if c < 0x20 {
                return Err(format!("unescaped control byte 0x{:02x} at {}", c, self.i));
            } else if c < 0x80 {
                out.push(c as char);
            } else {
                // Multi-byte UTF-8 sequence starting at self.i - 1.
                let start = self.i - 1;
                let width = if c & 0xE0 == 0xC0 {
                    2
                } else if c & 0xF0 == 0xE0 {
                    3
                } else {
                    4
                };
                let end = (start + width).min(self.b.len());
                let slice = std::str::from_utf8(&self.b[start..end])
                    .map_err(|_| format!("invalid utf-8 at {}", start))?;
                out.push_str(slice);
                self.i = end;
            }
        }
        Err("unterminated string".to_string())
    }
    fn parse_hex4(&mut self) -> Result<u16, String> {
        if self.i + 4 > self.b.len() {
            return Err("short unicode escape".to_string());
        }
        let s = std::str::from_utf8(&self.b[self.i..self.i + 4])
            .map_err(|_| "bad unicode escape".to_string())?;
        self.i += 4;
        u16::from_str_radix(s, 16).map_err(|_| "bad hex escape".to_string())
    }
    fn parse_num(&mut self) -> Result<Val, String> {
        let start = self.i;
        if self.peek() == Some(b'-') {
            self.i += 1;
        }
        match self.peek() {
            Some(b'0') => {
                self.i += 1;
                if matches!(self.peek(), Some(b'0'..=b'9')) {
                    return Err(format!("leading zero in number at {}", start));
                }
            }
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.i += 1;
                }
            }
            _ => return Err(format!("invalid number at {}", start)),
        }
        if self.peek() == Some(b'.') {
            self.i += 1;
            let fstart = self.i;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.i += 1;
            }
            if self.i == fstart {
                return Err(format!("missing fractional digits at {}", start));
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.i += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.i += 1;
            }
            let estart = self.i;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.i += 1;
            }
            if self.i == estart {
                return Err(format!("missing exponent digits at {}", start));
            }
        }
        let s = std::str::from_utf8(&self.b[start..self.i]).unwrap_or("0");
        let n: f64 = s.parse().map_err(|_| format!("bad number '{}'", s))?;
        if !n.is_finite() {
            return Err(format!("non-finite number '{}'", s));
        }
        Ok(Val::Num(n))
    }
    fn parse_arr(&mut self) -> Result<Val, String> {
        if self.depth >= MAX_DEPTH {
            return Err("json nesting too deep".to_string());
        }
        self.depth += 1;
        self.expect(b'[')?;
        let mut out = Vec::new();
        self.ws();
        if self.peek() == Some(b']') {
            self.i += 1;
            self.depth -= 1;
            return Ok(Val::Arr(out));
        }
        loop {
            out.push(self.parse_val()?);
            self.ws();
            match self.next_byte()? {
                b',' => continue,
                b']' => {
                    self.depth -= 1;
                    return Ok(Val::Arr(out));
                }
                c => return Err(format!("expected ',' or ']' got '{}' at {}", c as char, self.i)),
            }
        }
    }
    fn parse_obj(&mut self) -> Result<Val, String> {
        if self.depth >= MAX_DEPTH {
            return Err("json nesting too deep".to_string());
        }
        self.depth += 1;
        self.expect(b'{')?;
        let mut out = BTreeMap::new();
        self.ws();
        if self.peek() == Some(b'}') {
            self.i += 1;
            self.depth -= 1;
            return Ok(Val::Obj(out));
        }
        loop {
            self.ws();
            let k = self.parse_str()?;
            self.ws();
            self.expect(b':')?;
            let v = self.parse_val()?;
            out.insert(k, v);
            self.ws();
            match self.next_byte()? {
                b',' => continue,
                b'}' => {
                    self.depth -= 1;
                    return Ok(Val::Obj(out));
                }
                c => return Err(format!("expected ',' or '}}' got '{}' at {}", c as char, self.i)),
            }
        }
    }
}
