//! Zero-dependency native Rust TUI for `cachy-ask`.
//! Spawns `python3 -I -B <repo>/m5/ask.py --rpc ...` on a background pipe so
//! the TUI stays ~2-4 MiB RSS while reusing the audited Python router/gate/VM stack.

use std::env;
use std::ffi::c_void;
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

const MAX_ENTRIES: usize = 200;
const MAX_LINES: usize = 2000;
const MAX_INPUT_HIST: usize = 100;

// ---------------------------------------------------------------- Linux/POSIX FFI (no crates)
#[repr(C)]
#[derive(Clone, Copy)]
struct Termios {
    c_iflag: u32,
    c_oflag: u32,
    c_cflag: u32,
    c_lflag: u32,
    c_line: u8,
    c_cc: [u8; 32],
    c_ispeed: u32,
    c_ospeed: u32,
}

#[repr(C)]
#[derive(Default)]
struct WinSize {
    ws_row: u16,
    ws_col: u16,
    ws_xpixel: u16,
    ws_ypixel: u16,
}

const STDIN_FD: i32 = 0;
const TCSANOW: i32 = 0;
const TIOCGWINSZ: u64 = 0x5413;
const ICANON: u32 = 0x0002;
const ECHO: u32 = 0x0008;
const ISIG: u32 = 0x0001;
const IEXTEN: u32 = 0x8000;
const IXON: u32 = 0x0400;
const ICRNL: u32 = 0x0100;
const OPOST: u32 = 0x0001;
const VMIN: usize = 6;
const VTIME: usize = 5;

extern "C" {
    fn tcgetattr(fd: i32, termios_p: *mut Termios) -> i32;
    fn tcsetattr(fd: i32, optional_actions: i32, termios_p: *const Termios) -> i32;
    fn ioctl(fd: i32, request: u64, ...) -> i32;
    fn read(fd: i32, buf: *mut c_void, count: usize) -> isize;
}

struct RawGuard {
    orig: Termios,
}

impl RawGuard {
    fn enter() -> io::Result<Self> {
        let mut orig = Termios {
            c_iflag: 0,
            c_oflag: 0,
            c_cflag: 0,
            c_lflag: 0,
            c_line: 0,
            c_cc: [0; 32],
            c_ispeed: 0,
            c_ospeed: 0,
        };
        unsafe {
            if tcgetattr(STDIN_FD, &mut orig) != 0 {
                return Err(io::Error::last_os_error());
            }
            let mut raw = orig;
            raw.c_iflag &= !(IXON | ICRNL);
            raw.c_oflag &= !OPOST;
            raw.c_lflag &= !(ECHO | ICANON | ISIG | IEXTEN);
            raw.c_cc[VMIN] = 0;
            raw.c_cc[VTIME] = 1; // 100ms read timeout
            if tcsetattr(STDIN_FD, TCSANOW, &raw) != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        let mut out = io::stdout();
        let _ = out.write_all(b"\x1b[?1049h\x1b[?25h");
        let _ = out.flush();
        Ok(Self { orig })
    }
}

impl Drop for RawGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = tcsetattr(STDIN_FD, TCSANOW, &self.orig);
        }
        let mut out = io::stdout();
        let _ = out.write_all(b"\x1b[0m\x1b[?25h\x1b[?1049l");
        let _ = out.flush();
    }
}

fn term_size() -> (usize, usize) {
    let mut ws = WinSize::default();
    let rc = unsafe { ioctl(1, TIOCGWINSZ, &mut ws) };
    if rc == 0 && ws.ws_row > 0 && ws.ws_col > 0 {
        (ws.ws_row as usize, ws.ws_col as usize)
    } else {
        (24, 80)
    }
}

// ---------------------------------------------------------------- Minimal JSON helpers
fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn json_get_str(line: &str, key: &str) -> Option<String> {
    let pat = format!("\"{}\"", key);
    let mut idx = 0;
    while let Some(pos) = line[idx..].find(&pat) {
        let after = idx + pos + pat.len();
        let rest = line[after..].trim_start();
        if let Some(val) = rest.strip_prefix(':') {
            let v = val.trim_start();
            if let Some(s) = v.strip_prefix('"') {
                return parse_json_str(s);
            }
            return None;
        }
        idx = after;
    }
    None
}

fn json_get_bool(line: &str, key: &str) -> Option<bool> {
    let pat = format!("\"{}\"", key);
    let pos = line.find(&pat)?;
    let rest = line[pos + pat.len()..].trim_start().strip_prefix(':')?.trim_start();
    if rest.starts_with("true") {
        Some(true)
    } else if rest.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

fn json_get_usize(line: &str, key: &str) -> Option<usize> {
    let pat = format!("\"{}\"", key);
    let pos = line.find(&pat)?;
    let rest = line[pos + pat.len()..].trim_start().strip_prefix(':')?.trim_start();
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

fn parse_json_str(s: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'b' => out.push('\u{0008}'),
                'f' => out.push('\u{000C}'),
                'u' => {
                    let hex: String = (0..4).filter_map(|_| chars.next()).collect();
                    if let Ok(code) = u32::from_str_radix(&hex, 16) {
                        if let Some(c) = char::from_u32(code) {
                            out.push(c);
                        }
                    }
                }
                other => out.push(other),
            },
            c => out.push(c),
        }
    }
    None
}

fn mem_available_mib() -> usize {
    if let Ok(txt) = fs::read_to_string("/proc/meminfo") {
        for line in txt.lines() {
            if let Some(rest) = line.strip_prefix("MemAvailable:") {
                let kb: usize = rest
                    .split_whitespace()
                    .next()
                    .and_then(|x| x.parse().ok())
                    .unwrap_or(0);
                return kb / 1024;
            }
        }
    }
    0
}

// ---------------------------------------------------------------- Layout & App state
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    User,
    Assistant,
    Meta,
    Error,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Style {
    Normal,
    UserHdr,
    AsstHdr,
    Meta,
    Warn,
    Error,
}

fn wrap_para(para: &str, max_w: usize) -> Vec<String> {
    if para.is_empty() {
        return vec![String::new()];
    }
    let w = max_w.max(12);
    let mut lines = Vec::new();
    let mut cur = String::new();
    let mut cur_len = 0usize;
    for word in para.split_whitespace() {
        let wl = word.chars().count();
        if cur_len == 0 {
            if wl <= w {
                cur.push_str(word);
                cur_len = wl;
            } else {
                let mut chunk = String::new();
                for ch in word.chars() {
                    if chunk.chars().count() >= w {
                        lines.push(chunk);
                        chunk = String::new();
                    }
                    chunk.push(ch);
                }
                cur_len = chunk.chars().count();
                cur = chunk;
            }
        } else if cur_len + 1 + wl <= w {
            cur.push(' ');
            cur.push_str(word);
            cur_len += 1 + wl;
        } else {
            lines.push(cur);
            cur = word.to_string();
            cur_len = wl;
        }
    }
    if cur_len > 0 || lines.is_empty() {
        lines.push(cur);
    }
    lines
}

fn wrap_entries(entries: &[(Role, String)], width: usize) -> Vec<(Style, String)> {
    let w = width.saturating_sub(4).max(16);
    let mut out = Vec::new();
    for (role, text) in entries {
        match role {
            Role::User => {
                out.push((Style::UserHdr, "You >".to_string()));
                for para in text.split('\n') {
                    for ln in wrap_para(para, w) {
                        out.push((Style::Normal, format!("  {}", ln)));
                    }
                }
            }
            Role::Assistant => {
                out.push((Style::AsstHdr, "Qwen >".to_string()));
                for para in text.split('\n') {
                    for ln in wrap_para(para, w) {
                        let st = if ln.contains("[verifier-flag") || ln.contains("PROBLEMS") {
                            Style::Warn
                        } else {
                            Style::Normal
                        };
                        out.push((st, format!("  {}", ln)));
                    }
                }
            }
            Role::Meta => {
                for para in text.split('\n') {
                    for ln in wrap_para(para, w) {
                        let st = if ln.contains("PROBLEMS")
                            || (ln.contains("flagged:") && !ln.contains("flagged: 0"))
                        {
                            Style::Warn
                        } else {
                            Style::Meta
                        };
                        out.push((st, format!("  {}", ln)));
                    }
                }
            }
            Role::Error => {
                for para in text.split('\n') {
                    for ln in wrap_para(para, w) {
                        out.push((Style::Error, format!("  ! {}", ln)));
                    }
                }
            }
        }
        out.push((Style::Normal, String::new()));
    }
    if out.len() > MAX_LINES {
        out.drain(0..out.len() - MAX_LINES);
    }
    out
}

fn parse_slash(line: &str) -> Option<(&str, &str)> {
    let s = line.trim();
    let rest = s.strip_prefix('/')?;
    if rest.is_empty() {
        return Some(("help", ""));
    }
    let mut it = rest.splitn(2, char::is_whitespace);
    let cmd = it.next()?;
    let arg = it.next().map(|x| x.trim()).unwrap_or("");
    Some((cmd, arg))
}

fn clamp_scroll(scroll: usize, total: usize, view_h: usize) -> usize {
    scroll.min(total.saturating_sub(view_h.max(1)))
}

enum Event {
    Ready {
        model: String,
        minicheck: bool,
        js_fallback: bool,
        strict_confirm: bool,
    },
    Status(String),
    Meta(String),
    Confirm(String),
    Answer {
        route: String,
        text: String,
        turns: usize,
    },
    Error(String),
    Fatal(String),
    Closed,
}

struct App {
    entries: Vec<(Role, String)>,
    input: String,
    cursor: usize, // byte index on char boundary
    input_hist: Vec<String>,
    hidx: Option<usize>,
    scroll: usize,
    model_label: String,
    mode: String,    // auto | direct | web | dark
    profile: String, // auto | plain | short | deep
    last_route: String,
    turns: usize,
    minicheck: bool,
    js_fallback: bool,
    strict_confirm: bool,
    busy: bool,
    busy_stage: String,
    busy_t0: Instant,
    pending_confirm: bool,
    quit: bool,
}

impl App {
    fn new() -> Self {
        let mut a = Self {
            entries: Vec::new(),
            input: String::new(),
            cursor: 0,
            input_hist: Vec::new(),
            hidx: None,
            scroll: 0,
            model_label: "starting...".to_string(),
            mode: "auto".to_string(),
            profile: "auto".to_string(),
            last_route: "auto".to_string(),
            turns: 0,
            minicheck: true,
            js_fallback: false,
            strict_confirm: false,
            busy: true,
            busy_stage: "Starting Qwen backend...".to_string(),
            busy_t0: Instant::now(),
            pending_confirm: false,
            quit: false,
        };
        a.add(
            Role::Meta,
            "cachy-ask (Rust TUI) — auto-routes direct / web (WARP) / dark (Tor) / code. (/help for commands)",
        );
        a
    }

    fn add(&mut self, role: Role, text: impl Into<String>) {
        self.entries.push((role, text.into()));
        if self.entries.len() > MAX_ENTRIES {
            let drop_n = self.entries.len() - MAX_ENTRIES;
            self.entries.drain(0..drop_n);
        }
    }

    fn force_net_json(&self) -> &'static str {
        match self.mode.as_str() {
            "direct" => "\"none\"",
            "web" => "\"internet\"",
            "dark" => "\"tor\"",
            _ => "null",
        }
    }

    fn profile_json(&self) -> String {
        match self.profile.as_str() {
            "plain" | "short" | "deep" => json_escape(&self.profile),
            _ => "null".to_string(),
        }
    }

    fn run_slash(&mut self, cmd: &str, arg: &str, tx_stdin: &mut ChildStdin) {
        match cmd.to_ascii_lowercase().as_str() {
            "quit" | "exit" | "q" => self.quit = true,
            "help" => self.add(
                Role::Meta,
                "Commands:\n  /mode auto|direct|web|dark   sticky route override\n  /profile auto|plain|short|deep   search depth\n  /status                      show active flags & free RAM\n  /clear                       clear transcript & memory\n  /quit                        exit (stops Qwen if started here)\nKeys: PgUp/PgDn scroll · Up/Down history · Ctrl-C/Ctrl-D exit",
            ),
            "clear" => {
                self.entries.clear();
                self.turns = 0;
                self.scroll = 0;
                let _ = writeln!(tx_stdin, "{{\"cmd\":\"clear\"}}");
                let _ = tx_stdin.flush();
                self.add(Role::Meta, "Cleared chat display and memory.");
            }
            "mode" => match arg {
                "auto" | "direct" | "web" | "dark" => {
                    self.mode = arg.to_string();
                    self.add(Role::Meta, format!("Mode set to: {}", arg));
                }
                _ => self.add(Role::Error, "Usage: /mode auto|direct|web|dark"),
            },
            "profile" => match arg {
                "auto" | "plain" | "short" | "deep" => {
                    self.profile = arg.to_string();
                    self.add(Role::Meta, format!("Profile set to: {}", arg));
                }
                "" => {
                    self.profile = "auto".to_string();
                    self.add(Role::Meta, "Profile set to: auto");
                }
                _ => self.add(Role::Error, "Usage: /profile auto|plain|short|deep"),
            },
            "status" => self.add(
                Role::Meta,
                format!(
                    "model={} | mode={} | profile={} | minicheck={} | js-fallback={} | strict-confirm={} | turns={} | MemAvailable={} MiB",
                    self.model_label,
                    self.mode,
                    self.profile,
                    if self.minicheck { "on" } else { "off" },
                    if self.js_fallback { "on" } else { "off" },
                    if self.strict_confirm { "on" } else { "off" },
                    self.turns,
                    mem_available_mib()
                ),
            ),
            other => self.add(Role::Error, format!("Unknown command \"/{}\". Try /help.", other)),
        }
    }

    fn apply_event(&mut self, ev: Event) {
        match ev {
            Event::Ready {
                model,
                minicheck,
                js_fallback,
                strict_confirm,
            } => {
                self.model_label = model;
                self.minicheck = minicheck;
                self.js_fallback = js_fallback;
                self.strict_confirm = strict_confirm;
                self.busy = false;
                self.busy_stage.clear();
            }
            Event::Status(ln) => {
                let trunc: String = ln.chars().take(120).collect();
                self.busy_stage = trunc;
            }
            Event::Meta(ln) => self.add(Role::Meta, ln),
            Event::Confirm(summary) => {
                self.add(Role::Meta, summary);
                self.pending_confirm = true;
                self.busy_stage = "Approval required: press y to approve, n to cancel".to_string();
            }
            Event::Answer { route, text, turns } => {
                self.busy = false;
                self.pending_confirm = false;
                self.busy_stage.clear();
                self.last_route = route;
                self.turns = turns;
                self.add(Role::Assistant, text);
                self.scroll = 0;
            }
            Event::Error(text) => {
                self.busy = false;
                self.pending_confirm = false;
                self.busy_stage.clear();
                self.add(Role::Error, text);
                self.scroll = 0;
            }
            Event::Fatal(text) => {
                self.busy = false;
                self.pending_confirm = false;
                self.busy_stage = "Backend stopped".to_string();
                self.add(Role::Error, text);
                self.scroll = 0;
            }
            Event::Closed => {
                if self.busy {
                    self.busy = false;
                    self.add(Role::Error, "Backend process exited.");
                }
            }
        }
    }

    fn draw(&mut self) -> io::Result<()> {
        let (rows, cols) = term_size();
        if rows < 5 || cols < 24 {
            let mut out = io::stdout();
            out.write_all(b"\x1b[2J\x1b[HSmall terminal")?;
            return out.flush();
        }
        let mut frame = String::with_capacity(4096);
        frame.push_str("\x1b[?25l\x1b[H");

        // Header bar
        let hdr = format!(
            " cachy-ask (rust) · {} · mode:{} · prof:{} · last:{} · turns:{} ",
            self.model_label, self.mode, self.profile, self.last_route, self.turns
        );
        frame.push_str("\x1b[30;46;1m");
        push_padded(&mut frame, &hdr, cols);
        frame.push_str("\x1b[0m\r\n");

        // Scrollable chat area
        let view_h = rows - 3;
        let wrapped = wrap_entries(&self.entries, cols);
        self.scroll = clamp_scroll(self.scroll, wrapped.len(), view_h);
        let end = wrapped.len().saturating_sub(self.scroll);
        let start = end.saturating_sub(view_h);
        for r in 0..view_h {
            frame.push_str("\x1b[2K");
            if let Some((st, line)) = wrapped.get(start + r) {
                match st {
                    Style::UserHdr => frame.push_str("\x1b[36;1m"),
                    Style::AsstHdr => frame.push_str("\x1b[32;1m"),
                    Style::Meta => frame.push_str("\x1b[35m"),
                    Style::Warn => frame.push_str("\x1b[33;1m"),
                    Style::Error => frame.push_str("\x1b[31;1m"),
                    Style::Normal => {}
                }
                let cut: String = line.chars().take(cols.saturating_sub(1)).collect();
                frame.push_str(&cut);
                frame.push_str("\x1b[0m");
            }
            frame.push_str("\r\n");
        }

        // Status bar
        let stxt = if self.pending_confirm {
            " APPROVE? Press [y] to approve or [n] to cancel ".to_string()
        } else if self.busy {
            let spin = ['|', '/', '-', '\\'][(self.busy_t0.elapsed().as_millis() / 125) as usize % 4];
            let dt = self.busy_t0.elapsed().as_secs();
            format!(
                " {} [{}s] {} ",
                spin,
                dt,
                if self.busy_stage.is_empty() {
                    "Working..."
                } else {
                    &self.busy_stage
                }
            )
        } else if self.scroll > 0 {
            format!(
                " Ready · +{}^ · PgUp/PgDn scroll · Up/Down hist · /help · Ctrl-D quit ",
                self.scroll
            )
        } else {
            " Ready · PgUp/PgDn scroll · Up/Down hist · /help · Ctrl-D quit ".to_string()
        };
        frame.push_str("\x1b[37;44m");
        push_padded(&mut frame, &stxt, cols);
        frame.push_str("\x1b[0m\r\n");

        // Input line
        let prompt = if self.pending_confirm { "y/N> " } else { "ask> " };
        frame.push_str("\x1b[2K\x1b[36;1m");
        frame.push_str(prompt);
        frame.push_str("\x1b[0m");
        let avail = cols.saturating_sub(prompt.len() + 1).max(1);
        let cur_chars = self.input[..self.cursor].chars().count();
        let vis_start = cur_chars.saturating_sub(avail.saturating_sub(1));
        let visible: String = self.input.chars().skip(vis_start).take(avail).collect();
        frame.push_str(&visible);
        let cx = (prompt.len() + cur_chars.saturating_sub(vis_start) + 1).min(cols);
        frame.push_str(&format!("\x1b[{};{}H\x1b[?25h", rows, cx));

        let mut out = io::stdout();
        out.write_all(frame.as_bytes())?;
        out.flush()
    }

    fn handle_key(&mut self, bytes: &[u8], tx_stdin: &mut ChildStdin) {
        if self.pending_confirm {
            if let Some(&b) = bytes.first() {
                if matches!(b, b'y' | b'Y' | b'n' | b'N' | 27) {
                    let ok = matches!(b, b'y' | b'Y');
                    self.pending_confirm = false;
                    let _ = writeln!(tx_stdin, "{{\"cmd\":\"confirm\",\"ok\":{}}}", ok);
                    let _ = tx_stdin.flush();
                } else if b == 3 {
                    let _ = writeln!(tx_stdin, "{{\"cmd\":\"quit\"}}");
                    let _ = tx_stdin.flush();
                    self.quit = true;
                }
            }
            return;
        }
        let (rows, _) = term_size();
        let page = rows.saturating_sub(5).max(1);
        match bytes {
            [3] => self.quit = true, // Ctrl-C
            [4] if self.input.is_empty() && !self.busy => self.quit = true,
            [1] => self.cursor = 0,                 // Ctrl-A
            [5] => self.cursor = self.input.len(),  // Ctrl-E
            [127] | [8] => {
                if self.cursor > 0 {
                    let prev = prev_char_boundary(&self.input, self.cursor);
                    self.input.drain(prev..self.cursor);
                    self.cursor = prev;
                }
            }
            [13] | [10] => {
                let line = self.input.trim().to_string();
                self.input.clear();
                self.cursor = 0;
                self.hidx = None;
                if line.is_empty() {
                    return;
                }
                if self.busy {
                    self.add(Role::Meta, "Still working on the current task — please wait.");
                    return;
                }
                if let Some((cmd, arg)) = parse_slash(&line) {
                    self.run_slash(cmd, arg, tx_stdin);
                    return;
                }
                self.input_hist.push(line.clone());
                if self.input_hist.len() > MAX_INPUT_HIST {
                    self.input_hist.remove(0);
                }
                self.add(Role::User, &line);
                self.busy = true;
                self.busy_stage = "Routing prompt...".to_string();
                self.busy_t0 = Instant::now();
                self.scroll = 0;
                let msg = format!(
                    "{{\"cmd\":\"ask\",\"prompt\":{},\"force_net\":{},\"profile\":{}}}",
                    json_escape(&line),
                    self.force_net_json(),
                    self.profile_json()
                );
                let _ = writeln!(tx_stdin, "{}", msg);
                let _ = tx_stdin.flush();
            }
            b"\x1b[5~" => self.scroll += page, // PgUp
            b"\x1b[6~" => self.scroll = self.scroll.saturating_sub(page), // PgDn
            b"\x1b[A" => {
                if !self.input_hist.is_empty() {
                    let ni = match self.hidx {
                        None => self.input_hist.len() - 1,
                        Some(i) => i.saturating_sub(1),
                    };
                    self.hidx = Some(ni);
                    self.input = self.input_hist[ni].clone();
                    self.cursor = self.input.len();
                }
            }
            b"\x1b[B" => {
                if let Some(i) = self.hidx {
                    if i + 1 >= self.input_hist.len() {
                        self.hidx = None;
                        self.input.clear();
                        self.cursor = 0;
                    } else {
                        self.hidx = Some(i + 1);
                        self.input = self.input_hist[i + 1].clone();
                        self.cursor = self.input.len();
                    }
                }
            }
            b"\x1b[D" => self.cursor = prev_char_boundary(&self.input, self.cursor),
            b"\x1b[C" => self.cursor = next_char_boundary(&self.input, self.cursor),
            b"\x1b[H" | b"\x1b[1~" => self.cursor = 0,
            b"\x1b[F" | b"\x1b[4~" => self.cursor = self.input.len(),
            b"\x1b[3~" => {
                if self.cursor < self.input.len() {
                    let nxt = next_char_boundary(&self.input, self.cursor);
                    self.input.drain(self.cursor..nxt);
                }
            }
            other => {
                if let Ok(s) = std::str::from_utf8(other) {
                    for ch in s.chars() {
                        if !ch.is_control() {
                            self.input.insert(self.cursor, ch);
                            self.cursor += ch.len_utf8();
                        }
                    }
                }
            }
        }
    }
}

fn push_padded(buf: &mut String, s: &str, width: usize) {
    let mut n = 0;
    for ch in s.chars() {
        if n >= width {
            break;
        }
        buf.push(ch);
        n += 1;
    }
    while n < width {
        buf.push(' ');
        n += 1;
    }
}

fn prev_char_boundary(s: &str, idx: usize) -> usize {
    if idx == 0 {
        return 0;
    }
    let mut i = idx - 1;
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn next_char_boundary(s: &str, idx: usize) -> usize {
    if idx >= s.len() {
        return s.len();
    }
    let mut i = idx + 1;
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

fn find_ask_py() -> PathBuf {
    if let Ok(exe) = env::current_exe() {
        // <repo>/tui/target/release/cachy-tui -> <repo>/m5/ask.py
        for anc in exe.ancestors() {
            let cand = anc.join("m5").join("ask.py");
            if cand.is_file() {
                return cand;
            }
        }
    }
    PathBuf::from("m5/ask.py")
}

fn spawn_backend(args: &[String]) -> io::Result<(Child, ChildStdin, Receiver<Event>)> {
    let ask_py = find_ask_py();
    let mut cmd = Command::new("python3");
    cmd.arg("-I").arg("-B").arg(ask_py).arg("--rpc");
    for a in args {
        cmd.arg(a);
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdin = child.stdin.take().expect("piped stdin");
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let (tx, rx) = mpsc::channel();
    let tx_err = tx.clone();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().flatten() {
            let ty = json_get_str(&line, "type").unwrap_or_default();
            let ev = match ty.as_str() {
                "ready" => Event::Ready {
                    model: json_get_str(&line, "model").unwrap_or_else(|| "offline".into()),
                    minicheck: json_get_bool(&line, "minicheck").unwrap_or(true),
                    js_fallback: json_get_bool(&line, "js_fallback").unwrap_or(false),
                    strict_confirm: json_get_bool(&line, "strict_confirm").unwrap_or(false),
                },
                "status" => Event::Status(json_get_str(&line, "line").unwrap_or_default()),
                "meta" => Event::Meta(json_get_str(&line, "line").unwrap_or_default()),
                "confirm" => Event::Confirm(json_get_str(&line, "summary").unwrap_or_default()),
                "answer" => Event::Answer {
                    route: json_get_str(&line, "route").unwrap_or_else(|| "auto".into()),
                    text: json_get_str(&line, "text").unwrap_or_default(),
                    turns: json_get_usize(&line, "turns").unwrap_or(0),
                },
                "error" => Event::Error(json_get_str(&line, "text").unwrap_or_default()),
                "fatal" => Event::Fatal(json_get_str(&line, "text").unwrap_or_default()),
                _ => continue,
            };
            if tx.send(ev).is_err() {
                break;
            }
        }
        let _ = tx.send(Event::Closed);
    });
    thread::spawn(move || {
        for line in BufReader::new(stderr).lines().flatten() {
            if !line.trim().is_empty() {
                let _ = tx_err.send(Event::Status(line));
            }
        }
    });
    Ok((child, stdin, rx))
}

fn main() -> io::Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    let (mut child, mut tx_stdin, rx) = spawn_backend(&args)?;
    let _guard = RawGuard::enter()?;
    let mut app = App::new();
    let mut keybuf = [0u8; 32];
    while !app.quit {
        while let Ok(ev) = rx.try_recv() {
            app.apply_event(ev);
        }
        app.draw()?;
        let n = unsafe { read(STDIN_FD, keybuf.as_mut_ptr().cast::<c_void>(), keybuf.len()) };
        if n > 0 {
            app.handle_key(&keybuf[..n as usize], &mut tx_stdin);
        } else {
            thread::sleep(Duration::from_millis(10));
        }
    }
    let _ = writeln!(tx_stdin, "{{\"cmd\":\"quit\"}}");
    let _ = tx_stdin.flush();
    let _ = child.wait();
    Ok(())
}

// ---------------------------------------------------------------- Unit tests
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_roundtrip_escapes() {
        let raw = "hello \"world\"\nline2 \\ path";
        let esc = json_escape(raw);
        let line = format!("{{\"text\":{}}}", esc);
        assert_eq!(json_get_str(&line, "text").as_deref(), Some(raw));
    }

    #[test]
    fn json_unicode_and_scalars() {
        let line = r#"{"type":"ready","model":"qwen4","minicheck":true,"turns":3,"text":"ok \u2713"}"#;
        assert_eq!(json_get_str(line, "type").as_deref(), Some("ready"));
        assert_eq!(json_get_bool(line, "minicheck"), Some(true));
        assert_eq!(json_get_usize(line, "turns"), Some(3));
        assert_eq!(json_get_str(line, "text").as_deref(), Some("ok \u{2713}"));
    }

    #[test]
    fn wrap_and_styles() {
        let entries = vec![
            (Role::User, "hello world ".repeat(8)),
            (Role::Assistant, "note [n1] [verifier-flag: 0.22]".to_string()),
            (Role::Meta, "MiniCheck flagged: 1".to_string()),
            (Role::Error, "boom".to_string()),
        ];
        let wrapped = wrap_entries(&entries, 32);
        assert!(wrapped.iter().any(|(s, _)| *s == Style::UserHdr));
        assert!(wrapped.iter().any(|(s, _)| *s == Style::AsstHdr));
        assert!(wrapped.iter().any(|(s, _)| *s == Style::Warn));
        assert!(wrapped.iter().any(|(s, _)| *s == Style::Error));
        assert!(wrapped.iter().all(|(_, ln)| ln.chars().count() <= 32));
    }

    #[test]
    fn slash_and_scroll() {
        assert_eq!(parse_slash("/mode dark"), Some(("mode", "dark")));
        assert_eq!(parse_slash("/quit"), Some(("quit", "")));
        assert_eq!(parse_slash("plain prompt"), None);
        assert_eq!(clamp_scroll(500, 100, 20), 80);
        assert_eq!(clamp_scroll(5, 10, 20), 0);
    }

    #[test]
    fn bounded_entries() {
        let mut app = App::new();
        for i in 0..(MAX_ENTRIES + 40) {
            app.add(Role::Meta, format!("row {}", i));
        }
        assert_eq!(app.entries.len(), MAX_ENTRIES);
    }
}
