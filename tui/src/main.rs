//! Native zero-dependency Rust harness + TUI for `cachy-ask`.
//!
//! Includes:
//! - `json.rs`: zero-crate JSON parser/serializer
//! - `engine.rs`: native `/proc` engine gate (`m4/engine_gate.py` rules) + loopback HTTP/1.1 client + Qwen lifecycle
//! - `harness.rs`: native CaMeL `TaskLedger`, Qwen router, dossier loader, and citation synthesizer
//!
//! Invokes `bin/cachy-research` ONLY when a quarantined web/dark search VM actually needs to boot.

mod engine;
mod harness;
mod json;

use harness::{RouteDecision, TaskLedger, Turn};
use std::env;
use std::ffi::c_void;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);
const SIGTERM: i32 = 15;
const SIGHUP: i32 = 1;
const EINTR: i32 = 4;

extern "C" fn on_stop_signal(_sig: i32) {
    STOP_REQUESTED.store(true, Ordering::SeqCst);
}

extern "C" {
    fn signal(signum: i32, handler: extern "C" fn(i32)) -> usize;
}

const MAX_ENTRIES: usize = 200;
const MAX_LINES: usize = 2000;
const MAX_INPUT_HIST: usize = 100;

// ---------------------------------------------------------------- Linux/POSIX FFI (zero crates)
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
            raw.c_cc[VTIME] = 1;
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

fn find_repo_root() -> PathBuf {
    if let Ok(exe) = env::current_exe() {
        for anc in exe.ancestors() {
            if anc.join("bin").join("cachy-research").is_file() {
                return anc.to_path_buf();
            }
        }
    }
    env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

// ---------------------------------------------------------------- CLI args
#[derive(Clone)]
struct Config {
    abliterated: bool,
    start: bool,
    restart: bool,
    strict_confirm: bool,
    dry_route: bool,
    plain: bool,
    use_minicheck: bool,
    js_fallback: bool,
    check_engine: bool,
    profile: Option<String>,
    force_net: Option<String>,
    prompt: Vec<String>,
    port: u16,
    model: String,
    repo_root: PathBuf,
}

fn parse_args(args: &[String]) -> Result<Config, String> {
    let mut cfg = Config {
        abliterated: false,
        start: false,
        restart: false,
        strict_confirm: false,
        dry_route: false,
        plain: false,
        use_minicheck: true,
        js_fallback: false,
        check_engine: false,
        profile: None,
        force_net: None,
        prompt: Vec::new(),
        port: engine::DEFAULT_PORT,
        model: env::var("ASK_MODEL").unwrap_or_else(|_| engine::DEFAULT_MODEL.into()),
        repo_root: find_repo_root(),
    };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!(
                    "cachy-ask (native Rust)\n\n\
                     Usage: cachy-ask [OPTIONS] [PROMPT...]\n\n\
                     Options:\n\
                       --abliterated           Start/use abliterated Qwen4 offline\n\
                       --start                 Auto-start offline Qwen4 (stops on exit)\n\
                       --restart               Restart a running --web server offline\n\
                       --strict-confirm        Always ask [y/N] even on clean read-only answers\n\
                       --dry-route             Print routing JSON without running a VM\n\
                       --profile plain|short|deep\n\
                       --force-net tor|internet|none\n\
                       --no-minicheck          Skip host MiniCheck-FT5 verifier\n\
                       --js-fallback           Enable Lightpanda sibling js-fetch VM\n\
                       --check-engine [PORT]   Verify offline engine gate and exit (0/1)\n\
                       --plain                 Use line REPL instead of TUI"
                );
                std::process::exit(0);
            }
            "--abliterated" => cfg.abliterated = true,
            "--start" => cfg.start = true,
            "--restart" => cfg.restart = true,
            "--strict-confirm" => cfg.strict_confirm = true,
            "--dry-route" => cfg.dry_route = true,
            "--plain" => cfg.plain = true,
            "--no-minicheck" => cfg.use_minicheck = false,
            "--js-fallback" => cfg.js_fallback = true,
            "--check-engine" => {
                cfg.check_engine = true;
                if let Some(next) = args.get(i + 1) {
                    if let Ok(p) = next.parse::<u16>() {
                        cfg.port = p;
                        i += 1;
                    }
                }
            }
            s if s.starts_with("--check-engine=") => {
                cfg.check_engine = true;
                let v = &s["--check-engine=".len()..];
                cfg.port = v
                    .parse::<u16>()
                    .map_err(|_| format!("invalid --check-engine port: {}", v))?;
            }
            "--profile" => {
                i += 1;
                let v = args.get(i).ok_or("--profile needs plain|short|deep")?;
                if !matches!(v.as_str(), "plain" | "short" | "deep") {
                    return Err(format!("invalid --profile: {}", v));
                }
                cfg.profile = Some(v.clone());
            }
            s if s.starts_with("--profile=") => {
                let v = &s["--profile=".len()..];
                if !matches!(v, "plain" | "short" | "deep") {
                    return Err(format!("invalid --profile: {}", v));
                }
                cfg.profile = Some(v.to_string());
            }
            "--force-net" => {
                i += 1;
                let v = args.get(i).ok_or("--force-net needs tor|internet|none")?;
                if !matches!(v.as_str(), "tor" | "internet" | "none") {
                    return Err(format!("invalid --force-net: {}", v));
                }
                cfg.force_net = Some(v.clone());
            }
            s if s.starts_with("--force-net=") => {
                let v = &s["--force-net=".len()..];
                if !matches!(v, "tor" | "internet" | "none") {
                    return Err(format!("invalid --force-net: {}", v));
                }
                cfg.force_net = Some(v.to_string());
            }
            s if s.starts_with('-') => return Err(format!("unknown option: {}", s)),
            s => cfg.prompt.push(s.to_string()),
        }
        i += 1;
    }
    Ok(cfg)
}

// ---------------------------------------------------------------- Layout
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

fn answer_inline(
    prompt: &str,
    history: &[Turn],
    is_code: bool,
    chat: &mut dyn FnMut(&[(String, String)], u64, f64, &str) -> Result<String, String>,
) -> Result<String, String> {
    let mut msgs = Vec::new();
    let st = history.len().saturating_sub(harness::MAX_HISTORY_TURNS);
    for h in &history[st..] {
        msgs.push(("user".into(), h.user.chars().take(2000).collect()));
        msgs.push(("assistant".into(), h.assistant.chars().take(2000).collect()));
    }
    msgs.push(("user".into(), prompt.to_string()));
    if is_code {
        let mut ans = chat(&msgs, 2000, 0.2, "low")?;
        ans.push_str("\n\n_Note: answered inline (no files edited). Use `cachy-dev` to run/edit inside an offline VM._");
        Ok(ans)
    } else {
        chat(&msgs, 1500, 0.3, "low")
    }
}

// ---------------------------------------------------------------- Native turn execution
fn execute_turn(
    cfg: &Config,
    prompt: &str,
    history: &[Turn],
    status: &mut dyn FnMut(&str),
    meta: &mut dyn FnMut(&str),
    confirm: &mut dyn FnMut(&str) -> bool,
) -> Result<(RouteDecision, String), String> {
    let mut chat = |msgs: &[(String, String)], mt: u64, temp: f64, eff: &str| {
        engine::chat_completions(cfg.port, &cfg.model, msgs, mt, temp, eff)
    };
    status("Routing prompt...");
    let dec = harness::route_prompt(
        prompt,
        cfg.force_net.as_deref(),
        cfg.profile.as_deref(),
        history,
        &mut chat,
    )?;
    if cfg.dry_route {
        let out = format!(
            "{{\"route\":{},\"profile\":{},\"query\":{},\"needs_research\":{},\"reason\":{}}}",
            json::escape_str(&dec.route),
            json::escape_str(&dec.profile),
            json::escape_str(&dec.query),
            json::escape_str(&dec.needs_research),
            json::escape_str(&dec.reason),
        );
        return Ok((dec, out));
    }
    if dec.route == "direct" {
        status("Thinking (direct)...");
        let ans = answer_inline(prompt, history, false, &mut chat)?;
        return Ok((dec, ans));
    }
    let research_mode = if dec.route == "web" || dec.route == "dark" {
        dec.route.as_str()
    } else {
        dec.needs_research.as_str()
    };
    if dec.route == "code" && research_mode == "none" {
        status("Thinking (code, inline)...");
        meta(&format!("routing -> code (inline, no research) — {}", dec.reason));
        let ans = answer_inline(prompt, history, true, &mut chat)?;
        return Ok((dec, ans));
    }
    let net = if research_mode == "dark" { "tor" } else { "internet" };
    let name = harness::slug(if net == "tor" { "dark" } else { "web" });
    let job_dir = harness::jobs_root().join(&name);
    let mut led = TaskLedger::init(job_dir.join("ledger.json"), &name, prompt)?;
    led.start_research(net)?;
    meta(&format!(
        "routing -> {} (net={}, profile={}, job={}) — {}",
        research_mode, net, dec.profile, name, dec.reason
    ));
    let (actual_dir, gate_val, last_err) = harness::run_cachy_research(
        &cfg.repo_root,
        &name,
        &dec.query,
        net,
        &dec.profile,
        cfg.use_minicheck,
        cfg.js_fallback,
        status,
    );
    led.record_gate(&gate_val)?;
    let gate_ok = gate_val.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
    let gate_md = actual_dir.join("gate.md");
    if !gate_ok {
        if gate_md.is_file() {
            let summary = harness::format_gate_summary(&name, &actual_dir, &gate_val);
            meta(&summary);
            return Ok((
                dec,
                format!(
                    "Gate reported PROBLEMS — not approved automatically.\nReview {} (or inspect manually; use `cachy-research approve {} --force` only if you accept the risk).",
                    gate_md.display(),
                    name
                ),
            ));
        }
        let reason = last_err.unwrap_or_else(|| "cachy-research failed before writing gate.json".into());
        meta(&format!("cachy-research error ({}): {}", name, reason));
        return Ok((
            dec,
            format!(
                "Research failed before the gate ran: {}\nJob dir: {}",
                reason,
                actual_dir.display()
            ),
        ));
    }
    let summary = harness::format_gate_summary(&name, &actual_dir, &gate_val);
    meta(&summary);
    let seamless_ok = !cfg.strict_confirm && (dec.route == "web" || dec.route == "dark");
    if !seamless_ok {
        if !confirm(&summary) {
            return Ok((
                dec,
                format!(
                    "Stopped before approval. Review {} and run `cachy-research approve {}` when ready.",
                    gate_md.display(),
                    name
                ),
            ));
        }
        led.approve("human", &actual_dir.join("clean"))?;
        if !harness::run_research_subcmd(&cfg.repo_root, "approve", &name) {
            return Ok((dec, format!("Approval failed for {}.", name)));
        }
    }
    status("Synthesizing cited answer...");
    let notes = harness::load_dossier_notes(&actual_dir.join("clean"), &gate_val);
    let mut answer = harness::synthesize_answer(prompt, &notes, history, &mut chat)?;
    if dec.route == "code" && harness::run_research_subcmd(&cfg.repo_root, "build", &name) {
        let _ = led.start_build("none");
        answer.push_str(&format!(
            "\n\nOffline builder created: `builder-{}` (network=\"none\", approved notes at /workspace/dossier/).",
            name
        ));
    }
    Ok((dec, answer))
}

// ---------------------------------------------------------------- Native Rust TUI
enum UiEvent {
    Status(String),
    Meta(String),
    Confirm(String, Sender<bool>),
    Done(String, RouteDecision, String),
    Err(String),
}

struct App {
    cfg: Config,
    entries: Vec<(Role, String)>,
    history: Vec<Turn>,
    input: String,
    cursor: usize,
    input_hist: Vec<String>,
    hidx: Option<usize>,
    scroll: usize,
    last_route: String,
    busy: bool,
    busy_stage: String,
    busy_t0: Instant,
    pending_confirm: Option<Sender<bool>>,
    quit: bool,
}

impl App {
    fn new(cfg: Config) -> Self {
        let mut a = Self {
            cfg,
            entries: Vec::new(),
            history: Vec::new(),
            input: String::new(),
            cursor: 0,
            input_hist: Vec::new(),
            hidx: None,
            scroll: 0,
            last_route: "auto".into(),
            busy: false,
            busy_stage: String::new(),
            busy_t0: Instant::now(),
            pending_confirm: None,
            quit: false,
        };
        a.add(
            Role::Meta,
            "cachy-ask (100% native Rust TUI + router + engine gate) — /help for commands",
        );
        a
    }

    fn add(&mut self, role: Role, text: impl Into<String>) {
        self.entries.push((role, text.into()));
        if self.entries.len() > MAX_ENTRIES {
            let n = self.entries.len() - MAX_ENTRIES;
            self.entries.drain(0..n);
        }
    }

    fn run_slash(&mut self, cmd: &str, arg: &str) {
        match cmd.to_ascii_lowercase().as_str() {
            "quit" | "exit" | "q" => self.quit = true,
            "help" => self.add(
                Role::Meta,
                "Commands:\n  /mode auto|direct|web|dark   sticky route override\n  /profile auto|plain|short|deep   search depth\n  /status                      flags & free RAM\n  /clear                       clear transcript & memory\n  /quit                        exit (stops Qwen if started here)\nKeys: PgUp/PgDn scroll · Up/Down hist · Ctrl-C/Ctrl-D exit",
            ),
            "clear" => {
                self.entries.clear();
                self.history.clear();
                self.scroll = 0;
                self.add(Role::Meta, "Cleared chat display and memory.");
            }
            "mode" => match arg {
                "auto" => {
                    self.cfg.force_net = None;
                    self.add(Role::Meta, "Mode set to: auto");
                }
                "direct" => {
                    self.cfg.force_net = Some("none".into());
                    self.add(Role::Meta, "Mode set to: direct");
                }
                "web" => {
                    self.cfg.force_net = Some("internet".into());
                    self.add(Role::Meta, "Mode set to: web");
                }
                "dark" => {
                    self.cfg.force_net = Some("tor".into());
                    self.add(Role::Meta, "Mode set to: dark");
                }
                _ => self.add(Role::Error, "Usage: /mode auto|direct|web|dark"),
            },
            "profile" => match arg {
                "auto" | "" => {
                    self.cfg.profile = None;
                    self.add(Role::Meta, "Profile set to: auto");
                }
                "plain" | "short" | "deep" => {
                    self.cfg.profile = Some(arg.into());
                    self.add(Role::Meta, format!("Profile set to: {}", arg));
                }
                _ => self.add(Role::Error, "Usage: /profile auto|plain|short|deep"),
            },
            "status" => {
                let mode = match self.cfg.force_net.as_deref() {
                    Some("none") => "direct",
                    Some("internet") => "web",
                    Some("tor") => "dark",
                    _ => "auto",
                };
                self.add(
                    Role::Meta,
                    format!(
                        "model={} | mode={} | profile={} | minicheck={} | js-fallback={} | turns={} | MemAvailable={} MiB",
                        if self.cfg.abliterated { "qwen4-abliterated" } else { "qwen4-offline" },
                        mode,
                        self.cfg.profile.as_deref().unwrap_or("auto"),
                        if self.cfg.use_minicheck { "on" } else { "off" },
                        if self.cfg.js_fallback { "on" } else { "off" },
                        self.history.len(),
                        mem_available_mib()
                    ),
                );
            }
            other => self.add(Role::Error, format!("Unknown command \"/{}\". Try /help.", other)),
        }
    }

    fn spawn_turn(&mut self, prompt: String, tx: Sender<UiEvent>) {
        self.busy = true;
        self.busy_stage = "Routing prompt...".into();
        self.busy_t0 = Instant::now();
        self.scroll = 0;
        self.add(Role::User, &prompt);
        let cfg = self.cfg.clone();
        let hist = self.history.clone();
        thread::spawn(move || {
            let mut on_status = |s: &str| {
                let _ = tx.send(UiEvent::Status(s.chars().take(120).collect()));
            };
            let mut on_meta = |m: &str| {
                let _ = tx.send(UiEvent::Meta(m.to_string()));
            };
            let mut on_confirm = |summary: &str| -> bool {
                let (ct, cr) = mpsc::channel();
                if tx.send(UiEvent::Confirm(summary.to_string(), ct)).is_err() {
                    return false;
                }
                cr.recv().unwrap_or(false)
            };
            match execute_turn(&cfg, &prompt, &hist, &mut on_status, &mut on_meta, &mut on_confirm) {
                Ok((dec, ans)) => {
                    let _ = tx.send(UiEvent::Done(prompt, dec, ans));
                }
                Err(e) => {
                    let _ = tx.send(UiEvent::Err(e));
                }
            }
        });
    }

    fn apply_event(&mut self, ev: UiEvent) {
        match ev {
            UiEvent::Status(s) => self.busy_stage = s,
            UiEvent::Meta(m) => self.add(Role::Meta, m),
            UiEvent::Confirm(_summary, reply_tx) => {
                self.pending_confirm = Some(reply_tx);
                self.scroll = 0;
                self.busy_stage = "APPROVE? Press [y] to approve or [n] to cancel (PgUp/PgDn scroll)".into();
            }
            UiEvent::Done(prompt, dec, ans) => {
                self.busy = false;
                self.pending_confirm = None;
                self.busy_stage.clear();
                self.last_route = dec.route;
                self.add(Role::Assistant, &ans);
                self.history.push(Turn {
                    user: prompt,
                    assistant: ans,
                });
                if self.history.len() > 12 {
                    self.history.remove(0);
                }
                self.scroll = 0;
            }
            UiEvent::Err(e) => {
                self.busy = false;
                self.pending_confirm = None;
                self.busy_stage.clear();
                self.add(Role::Error, e);
                self.scroll = 0;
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
        let mode = match self.cfg.force_net.as_deref() {
            Some("none") => "direct",
            Some("internet") => "web",
            Some("tor") => "dark",
            _ => "auto",
        };
        let label = if self.cfg.abliterated { "qwen4-abliterated" } else { "qwen4-offline" };
        let hdr = format!(
            " cachy-ask (rust) · {} · mode:{} · prof:{} · last:{} · turns:{} ",
            label,
            mode,
            self.cfg.profile.as_deref().unwrap_or("auto"),
            self.last_route,
            self.history.len()
        );
        frame.push_str("\x1b[30;46;1m");
        push_padded(&mut frame, &hdr, cols);
        frame.push_str("\x1b[0m\r\n");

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

        let stxt = if self.pending_confirm.is_some() {
            " APPROVE? Press [y] to approve or [n] to cancel ".into()
        } else if self.busy {
            let spin = ['|', '/', '-', '\\'][(self.busy_t0.elapsed().as_millis() / 125) as usize % 4];
            let dt = self.busy_t0.elapsed().as_secs();
            format!(
                " {} [{}s] {} ",
                spin,
                dt,
                if self.busy_stage.is_empty() { "Working..." } else { &self.busy_stage }
            )
        } else if self.scroll > 0 {
            format!(" Ready · +{}^ · PgUp/PgDn scroll · Up/Down hist · /help · Ctrl-D quit ", self.scroll)
        } else {
            " Ready · PgUp/PgDn scroll · Up/Down hist · /help · Ctrl-D quit ".into()
        };
        frame.push_str("\x1b[37;44m");
        push_padded(&mut frame, &stxt, cols);
        frame.push_str("\x1b[0m\r\n");

        let prompt = if self.pending_confirm.is_some() { "y/N> " } else { "ask> " };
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

    fn handle_key(&mut self, bytes: &[u8], tx: &Sender<UiEvent>) {
        let (rows, _) = term_size();
        let page = rows.saturating_sub(5).max(1);
        if let Some(reply_tx) = self.pending_confirm.take() {
            match bytes {
                b"\x1b[5~" => {
                    self.scroll += page;
                    self.pending_confirm = Some(reply_tx);
                }
                b"\x1b[6~" => {
                    self.scroll = self.scroll.saturating_sub(page);
                    self.pending_confirm = Some(reply_tx);
                }
                [b'y'] | [b'Y'] => {
                    let _ = reply_tx.send(true);
                }
                [b'n'] | [b'N'] | [27] => {
                    let _ = reply_tx.send(false);
                }
                [3] => {
                    let _ = reply_tx.send(false);
                    self.quit = true;
                }
                _ => self.pending_confirm = Some(reply_tx),
            }
            return;
        }
        match bytes {
            [3] => self.quit = true,
            [4] if self.input.is_empty() && !self.busy => self.quit = true,
            [1] => self.cursor = 0,
            [5] => self.cursor = self.input.len(),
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
                    self.run_slash(cmd, arg);
                    return;
                }
                self.input_hist.push(line.clone());
                if self.input_hist.len() > MAX_INPUT_HIST {
                    self.input_hist.remove(0);
                }
                self.spawn_turn(line, tx.clone());
            }
            b"\x1b[5~" => self.scroll += page,
            b"\x1b[6~" => self.scroll = self.scroll.saturating_sub(page),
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

fn is_tty() -> bool {
    let mut ws = WinSize::default();
    unsafe { ioctl(0, TIOCGWINSZ, &mut ws) == 0 && ioctl(1, TIOCGWINSZ, &mut ws) == 0 }
}

fn next_key_event(buf: &mut Vec<u8>) -> Option<Vec<u8>> {
    if buf.is_empty() {
        return None;
    }
    let b0 = buf[0];
    if b0 == 0x1b {
        if buf.len() == 1 {
            return Some(buf.drain(..1).collect());
        }
        if buf[1] == b'[' {
            // CSI sequence: ends at byte in 0x40..=0x7E.
            if let Some(pos) = buf[2..].iter().position(|&b| (0x40..=0x7E).contains(&b)) {
                let end = 2 + pos + 1;
                return Some(buf.drain(..end).collect());
            }
            if buf.len() < 16 {
                return None; // wait for rest of escape sequence
            }
        }
        return Some(buf.drain(..1).collect());
    }
    if b0 < 0x80 {
        return Some(buf.drain(..1).collect());
    }
    let width = if b0 & 0xE0 == 0xC0 {
        2
    } else if b0 & 0xF0 == 0xE0 {
        3
    } else {
        4
    };
    if buf.len() < width {
        return None; // incomplete UTF-8 char
    }
    Some(buf.drain(..width).collect())
}

fn run_tui(cfg: Config) -> io::Result<()> {
    let _guard = RawGuard::enter()?;
    let (tx, rx): (Sender<UiEvent>, Receiver<UiEvent>) = mpsc::channel();
    let mut app = App::new(cfg);
    let mut keybuf = [0u8; 64];
    let mut pending = Vec::<u8>::new();
    while !app.quit && !STOP_REQUESTED.load(Ordering::SeqCst) {
        while let Ok(ev) = rx.try_recv() {
            app.apply_event(ev);
        }
        app.draw()?;
        let n = unsafe { read(STDIN_FD, keybuf.as_mut_ptr().cast::<c_void>(), keybuf.len()) };
        if n > 0 {
            pending.extend_from_slice(&keybuf[..n as usize]);
            while let Some(ev_bytes) = next_key_event(&mut pending) {
                app.handle_key(&ev_bytes, &tx);
                if app.quit {
                    break;
                }
            }
        } else if n < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() != Some(EINTR) {
                break;
            }
        } else {
            thread::sleep(Duration::from_millis(10));
        }
    }
    Ok(())
}

fn cli_confirm(summary: &str) -> bool {
    eprintln!("\n{}\nApprove? [y/N]: ", summary);
    let _ = io::stderr().flush();
    let mut line = String::new();
    if io::stdin().read_line(&mut line).is_err() {
        return false;
    }
    matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

fn main() {
    unsafe {
        signal(SIGTERM, on_stop_signal);
        signal(SIGHUP, on_stop_signal);
    }
    let args: Vec<String> = env::args().skip(1).collect();
    let cfg = match parse_args(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("cachy-ask: {}", e);
            std::process::exit(1);
        }
    };
    if cfg.check_engine {
        match engine::verify_port(cfg.port) {
            Ok(()) => {
                println!("OK 127.0.0.1:{}", cfg.port);
                std::process::exit(0);
            }
            Err(why) => {
                eprintln!("FAIL 127.0.0.1:{}: {}", cfg.port, why);
                std::process::exit(1);
            }
        }
    }
    let init_res = if cfg.abliterated || cfg.start || cfg.restart {
        engine::ensure_qwen_offline(cfg.port, cfg.abliterated, cfg.restart, 150, &mut |s| {
            eprintln!("cachy-ask: {}", s);
        })
    } else {
        engine::verify_port(cfg.port).map(|()| false)
    };
    let started_qwen = match init_res {
        Ok(s) => s,
        Err(why) => {
            eprintln!(
                "cachy-ask: model on 127.0.0.1:{} failed engine gate ({})\n\
                 Run with `--abliterated --restart` (or `qwen --stop && qwen --abliterated --no-web`)",
                cfg.port, why
            );
            std::process::exit(1);
        }
    };

    let exit_code = if !cfg.prompt.is_empty() {
        let p = cfg.prompt.join(" ");
        match execute_turn(
            &cfg,
            &p,
            &[],
            &mut |s| eprintln!("cachy-ask: {}", s),
            &mut |m| eprintln!("{}", m),
            &mut cli_confirm,
        ) {
            Ok((_d, ans)) => {
                println!("{}", ans);
                0
            }
            Err(e) => {
                eprintln!("cachy-ask: {}", e);
                1
            }
        }
    } else if !cfg.plain && is_tty() {
        match run_tui(cfg) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("cachy-ask: TUI error: {}", e);
                1
            }
        }
    } else {
        println!("cachy-ask plain REPL (native Rust; empty line or Ctrl-D to exit).");
        let mut history = Vec::new();
        loop {
            print!("\nask> ");
            let _ = io::stdout().flush();
            let mut line = String::new();
            match io::stdin().read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let trimmed = line.trim().to_string();
            if trimmed.is_empty() {
                break;
            }
            match execute_turn(
                &cfg,
                &trimmed,
                &history,
                &mut |s| eprintln!("cachy-ask: {}", s),
                &mut |m| eprintln!("{}", m),
                &mut cli_confirm,
            ) {
                Ok((_d, ans)) => {
                    println!("\n{}", ans);
                    history.push(Turn {
                        user: trimmed,
                        assistant: ans,
                    });
                    if history.len() > 12 {
                        history.remove(0);
                    }
                }
                Err(e) => eprintln!("cachy-ask: {}", e),
            }
        }
        0
    };

    if started_qwen {
        eprintln!("cachy-ask: stopping Qwen server we started...");
        engine::stop_qwen();
    }
    std::process::exit(exit_code);
}

// ---------------------------------------------------------------- Unit tests
#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn json_nested_and_unicode() {
        let v = json::parse(r#"{"a":1,"b":true,"c":"hi \u2713","d":[null,{"x":"y\"z"}]}"#).unwrap();
        assert_eq!(v.get("a").and_then(|x| x.as_u64()), Some(1));
        assert_eq!(v.get("b").and_then(|x| x.as_bool()), Some(true));
        assert_eq!(v.get_str("c"), Some("hi \u{2713}"));
        let d = v.get("d").unwrap().as_arr().unwrap();
        assert_eq!(d[1].get_str("x"), Some("y\"z"));
        let embedded = json::parse_first_object("prose {\"route\":\"dark\"} trailing").unwrap();
        assert_eq!(embedded.get_str("route"), Some("dark"));
    }

    #[test]
    fn chunked_http_decode() {
        let body = "5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        assert_eq!(engine::decode_chunked(body), "hello world");
    }

    #[test]
    fn router_dark_upgrades_plain_to_short() {
        let mut fake = |_m: &[(String, String)], _mt: u64, _t: f64, _e: &str| {
            Ok(r#"{"route":"dark","profile":"plain","query":"securedrop","reason":"onion"}"#.into())
        };
        let dec = harness::route_prompt("find securedrop", None, None, &[], &mut fake).unwrap();
        assert_eq!(dec.route, "dark");
        assert_eq!(dec.profile, "short");
        assert_eq!(dec.query, "securedrop");
    }

    #[test]
    fn router_bad_json_falls_back_direct() {
        let mut fake = |_m: &[(String, String)], _mt: u64, _t: f64, _e: &str| Ok("garbage".into());
        let dec = harness::route_prompt("hello", None, None, &[], &mut fake).unwrap();
        assert_eq!(dec.route, "direct");
    }

    #[test]
    fn ledger_camel_invariants() {
        let tmp_dir = env::temp_dir().join(format!("cachy_rs_led_{}", harness::slug("t")));
        let clean = tmp_dir.join("clean");
        fs::create_dir_all(&clean).unwrap();
        let dos = clean.join("dossier.jsonl");
        fs::write(&dos, b"{\"id\":1}\n").unwrap();
        let sha = harness::sha256_hex(b"{\"id\":1}\n");
        let mut led = TaskLedger::init(tmp_dir.join("ledger.json"), "t1", "goal").unwrap();
        assert!(led.record_gate(&json::parse(r#"{"ok":true}"#).unwrap()).is_err());
        led.start_research("tor").unwrap();
        let g = json::parse(&format!(
            r#"{{"ok":true,"notes":1,"refused_notes":0,"clean_sha256":{{"dossier.jsonl":"{}"}}}}"#,
            sha
        ))
        .unwrap();
        led.record_gate(&g).unwrap();
        assert!(led.start_build("none").is_err());
        assert!(led.approve("qwen", &clean).is_err());
        fs::write(&dos, b"tampered\n").unwrap();
        assert!(led.approve("aman", &clean).is_err());
        fs::write(&dos, b"{\"id\":1}\n").unwrap();
        led.approve("aman", &clean).unwrap();
        assert!(led.start_build("tor").is_err());
        led.start_build("none").unwrap();
        assert_eq!(led.state(), "building");
        led.finish(true, "ok").unwrap();
        assert_eq!(led.state(), "verified");
        let _ = fs::remove_dir_all(tmp_dir);
    }

    #[test]
    fn json_surrogate_and_strict_numbers() {
        assert!(json::parse(r#""\uD800\u0041""#).is_ok());
        assert!(json::parse("01").is_err());
        assert!(json::parse("1e999").is_err());
        assert!(json::parse(r#""bad\x""#).is_err());
        assert_eq!(json::parse("1.9").unwrap().as_u64(), None);
        assert_eq!(json::parse("42").unwrap().as_u64(), Some(42));
    }

    #[test]
    fn key_event_buffering_and_chunked_utf8() {
        let mut b = b"ab\x1b[5~\r".to_vec();
        assert_eq!(next_key_event(&mut b).as_deref(), Some(&b"a"[..]));
        assert_eq!(next_key_event(&mut b).as_deref(), Some(&b"b"[..]));
        assert_eq!(next_key_event(&mut b).as_deref(), Some(&b"\x1b[5~"[..]));
        assert_eq!(next_key_event(&mut b).as_deref(), Some(&b"\r"[..]));
        let cjk = "a\u{2713}".as_bytes();
        let chunked = format!("2\r\n{}\r\n2\r\n{}\r\n0\r\n\r\n", unsafe { std::str::from_utf8_unchecked(&cjk[..2]) }, "");
        let _ = chunked;
        let mut raw = Vec::new();
        raw.extend_from_slice(b"2\r\n");
        raw.extend_from_slice(&cjk[..2]);
        raw.extend_from_slice(b"\r\n2\r\n");
        raw.extend_from_slice(&cjk[2..]);
        raw.extend_from_slice(b"\r\n0\r\n\r\n");
        assert_eq!(engine::decode_chunked_bytes(&raw).unwrap(), cjk);
    }

    #[test]
    fn gate_summary_shows_minicheck_flags() {
        let g = json::parse(
            r#"{"ok":true,"notes":2,"refused_notes":0,"kinds":{"onion":2},"sites":{"a.onion":2},"minicheck":{"status":"ok","flagged":["n1"]}}"#,
        )
        .unwrap();
        let s = harness::format_gate_summary("job1", Path::new("/tmp/job1"), &g);
        assert!(s.contains("MiniCheck flagged: 1"));
        assert!(s.contains("a.onion"));
    }

    #[test]
    fn tui_wrap_scroll_and_slash() {
        let entries = vec![
            (Role::User, "hello world ".repeat(8)),
            (Role::Assistant, "note [n1] [verifier-flag: 0.22]".into()),
            (Role::Error, "boom".into()),
        ];
        let wrapped = wrap_entries(&entries, 32);
        assert!(wrapped.iter().any(|(s, _)| *s == Style::Warn));
        assert!(wrapped.iter().any(|(s, _)| *s == Style::Error));
        assert_eq!(parse_slash("/mode dark"), Some(("mode", "dark")));
        assert_eq!(clamp_scroll(500, 100, 20), 80);
    }

    #[test]
    fn engine_gate_fails_cleanly_on_unused_port() {
        let err = engine::verify_port(59997).unwrap_err();
        assert!(err.contains("nothing"));
    }

    #[test]
    fn router_injects_utc_date_and_force_net() {
        let mut seen_sys = String::new();
        let mut fake = |m: &[(String, String)], _mt: u64, _t: f64, _e: &str| {
            seen_sys = m[0].1.clone();
            Ok(r#"{"route":"web","profile":"plain","query":"linux kernel","needs_research":"web","reason":"fresh"}"#.into())
        };
        let dec = harness::route_prompt("latest kernel", None, None, &[], &mut fake).unwrap();
        let forced = harness::route_prompt("q", Some("tor"), Some("deep"), &[], &mut fake).unwrap();
        assert_eq!(dec.route, "web");
        assert!(seen_sys.contains("Today (UTC): "));
        assert_eq!(forced.route, "dark");
        assert_eq!(forced.profile, "deep");
    }

    #[test]
    fn inline_code_appends_cachy_dev_note_and_dossier_flags() {
        let mut fake = |m: &[(String, String)], mt: u64, _t: f64, _e: &str| {
            assert_eq!(mt, 2000);
            assert_eq!(m.last().unwrap().1, "write add");
            Ok("def add(a, b): return a + b".into())
        };
        let ans = answer_inline("write add", &[], true, &mut fake).unwrap();
        assert!(ans.contains("def add"));
        assert!(ans.contains("cachy-dev"));

        let tmp = env::temp_dir().join(format!("cachy_rs_dos_{}", harness::slug("d")));
        fs::create_dir_all(&tmp).unwrap();
        fs::write(
            tmp.join("dossier.jsonl"),
            "{\"id\":1,\"kind\":\"onion\",\"claim\":\"c1\",\"quote\":\"q1\",\"url\":\"http://a.onion\"}\n",
        )
        .unwrap();
        let g = json::parse(r#"{"minicheck":{"flagged":["n1"],"scores":{"n1":0.12}}}"#).unwrap();
        let notes = harness::load_dossier_notes(&tmp, &g);
        assert_eq!(notes.len(), 1);
        assert!(notes[0].flagged);
        assert_eq!(notes[0].mc_score, Some(0.12));
        let _ = fs::remove_dir_all(tmp);
    }
}
