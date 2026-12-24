//! Terminals that stay open for Qwen: `pty_open`, `pty_send`, `pty_read`, `pty_close`. For programs that ask and wait, which
//! `bash` cannot answer. Only in the user's own chat in laptop mode: a run gets them from `Config::terminals`, and nothing
//! but `App` puts them there.
//!
//! The rules are those of `bash`. What is typed is looked at together with all that was typed before it and is not
//! finished (`typed.rs`), before it goes in. Here are the refusals; the questions are in `turn/terminal.rs`. What a program
//! prints never types anything (`screen.rs`).

mod procs;
mod screen;
mod session;
#[cfg(test)]
mod tests;
mod typed;

use super::command_rules::{starts_server, uses_tor};
use super::{network_rules, root, short, Agent, NO_TOR};
use crate::engine::ToolCall;
use crate::json::{self, Val};
use crate::sanitize;
use procs::{has_shell, shell_reads};
use session::{lock, Session};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Open at once.
const MAX: usize = 2;
/// Closed after this long without a call of Qwen.
const IDLE: Duration = Duration::from_secs(30 * 60);
/// Bytes of one answer to Qwen, and of the text for the page.
const SHOW: usize = 8000;
const PAGE: usize = 64 * 1024;
/// Bytes of one input.
const SEND: usize = 16 * 1024;
/// How long opening and sending wait at most, and `pty_read`.
const WAIT: Duration = Duration::from_secs(10);
const READ_MAX: u64 = 30;

const NO_ROOT: &str = "\n[kestrel: nothing in this terminal can become root. If the user asked for something that needs it, use bash, or open a terminal whose command is the one with sudo]";
const NOT_HERE: &str = "there are no terminals in this run; use bash";

pub fn tool_defs() -> Vec<Val> {
    let v = json::parse(
        r#"[
 {"type":"function","function":{"name":"pty_open","description":"Open a terminal that stays open, for programs that ask questions or wait for input: a debugger, python3 -i, an installer, ssh. For everything else use bash. Returns the number of the terminal and what the program printed. At most 2 at once.","parameters":{"type":"object","properties":{"command":{"type":"string","description":"default: a bash shell"},"cwd":{"type":"string","description":"default: the working directory"}}}}},
 {"type":"function","function":{"name":"pty_send","description":"Type into a terminal, wait until the program is quiet, and get what it printed. Give text (Enter follows, unless enter is false) or one key. Never type a password.","parameters":{"type":"object","properties":{"id":{"type":"integer"},"text":{"type":"string"},"enter":{"type":"boolean"},"key":{"type":"string","enum":["ctrl-c","ctrl-d","escape","tab","up","down"]}},"required":["id"]}}},
 {"type":"function","function":{"name":"pty_read","description":"New output of a terminal without typing anything. wait: how long to wait for it, in s (at most 30).","parameters":{"type":"object","properties":{"id":{"type":"integer"},"wait":{"type":"integer"}},"required":["id"]}}},
 {"type":"function","function":{"name":"pty_close","description":"End a terminal and everything that runs in it. Do this as soon as you do not need it any more.","parameters":{"type":"object","properties":{"id":{"type":"integer"}},"required":["id"]}}}
]"#,
    )
    .expect("static tool defs");
    v.as_arr().unwrap().to_vec()
}

pub fn is_tool(name: &str) -> bool {
    matches!(name, "pty_open" | "pty_send" | "pty_read" | "pty_close")
}

/// One line of the list for the user.
#[derive(Debug, PartialEq)]
pub struct Listed {
    pub id: u64,
    pub command: String,
    pub alive: bool,
    /// Goes up with new output.
    pub rev: u64,
}

pub struct Text {
    pub text: String,
    pub alive: bool,
    pub rev: u64,
    pub code: Option<i32>,
}

#[derive(Default)]
struct Inner {
    list: Mutex<Vec<Arc<Session>>>,
    last: AtomicU64,
    /// kestrel ends: no new ones.
    ended: AtomicBool,
    told: Mutex<Vec<(u64, bool, u64)>>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        close_these(&std::mem::take(&mut *lock(&self.list)));
    }
}

/// All together, so that several take no longer than one.
fn close_these(all: &[Arc<Session>]) -> bool {
    all.iter().for_each(|s| s.hang_up());
    all.iter().filter(|s| !s.finish()).count() == 0
}

/// The terminals of one `App`. A turn has a copy of this handle, so they outlive it; they close with the last copy.
#[derive(Clone, Default)]
pub struct Terminals(Arc<Inner>);

impl Terminals {
    fn all(&self) -> Vec<Arc<Session>> {
        lock(&self.0.list).clone()
    }

    fn find(&self, id: u64) -> Result<Arc<Session>, String> {
        self.all().into_iter().find(|s| s.id == id).ok_or(format!("There is no terminal {}.", id))
    }

    pub fn list(&self) -> Vec<Listed> {
        self.all().iter().map(|s| Listed { id: s.id, command: s.command.clone(), alive: s.end().is_none(), rev: s.rev() }).collect()
    }

    /// How many are open.
    pub fn open(&self) -> usize {
        self.all().iter().filter(|s| s.end().is_none()).count()
    }

    /// The end of what a terminal shows.
    pub fn text(&self, id: u64) -> Result<Text, String> {
        let s = self.find(id)?;
        let (rev, end) = (s.rev(), s.end());
        let text = s.screen().end(PAGE);
        Ok(Text { text, alive: end.is_none(), rev, code: end.and_then(|e| e.code) })
    }

    /// Also for one that has ended already. It stays in the list.
    pub fn close(&self, id: u64) -> Result<(), String> {
        close_these(&[self.find(id)?]).then_some(()).ok_or(format!("Terminal {} does not end. A program in it may belong to root.", id))
    }

    /// For a new chat: they end, and the list is empty.
    pub fn close_all(&self) {
        let all = std::mem::take(&mut *lock(&self.0.list));
        close_these(&all);
    }

    /// kestrel ends.
    pub fn end(&self) {
        self.0.ended.store(true, Ordering::SeqCst);
        self.close_all();
    }

    /// Often, from the loop: closes what is not used any more. True: the list has changed.
    pub fn tick(&self, now: Instant) -> bool {
        let old: Vec<_> = self.all().into_iter().filter(|s| s.end().is_none() && now.saturating_duration_since(*lock(&s.used)) >= IDLE).collect();
        close_these(&old);
        let list: Vec<_> = self.list().iter().map(|l| (l.id, l.alive, l.rev)).collect();
        let mut told = lock(&self.0.told);
        let changed = *told != list;
        *told = list;
        changed
    }

    fn add(&self, start: impl FnOnce(u64) -> Result<Session, String>) -> Result<Arc<Session>, String> {
        {
            let mut list = lock(&self.0.list);
            list.retain(|s| s.end().is_none());
            if list.len() >= MAX {
                let open: Vec<_> = list.iter().map(|s| format!("{} ({})", s.id, short(&s.command, 60))).collect();
                return Err(format!("{} terminals are open already: {}. End one with pty_close first", MAX, open.join(", ")));
            }
        }
        // without the lock, which the screen needs. Only the one turn that runs opens terminals, so none comes in between
        let s = Arc::new(start(self.0.last.fetch_add(1, Ordering::SeqCst) + 1)?);
        let mut list = lock(&self.0.list);
        if self.0.ended.load(Ordering::SeqCst) {
            return Err("kestrel is ending".into()); // dropping it closes it
        }
        list.push(s.clone());
        Ok(s)
    }
}

/// What a call would type or start, for the questions to the user.
#[derive(Clone, Debug, PartialEq)]
pub struct Typing {
    /// Every way in which it can be read together with what was typed before.
    pub readings: Vec<String>,
    /// The unfinished line with it, as the user should see it.
    pub whole: String,
    /// The number and command of the terminal; None: a new one.
    pub terminal: Option<String>,
    /// It can send something off this laptop.
    pub sends_out: bool,
    /// Something in this terminal has done so before.
    pub was_out: bool,
    /// Enter would run a line that a key may have changed.
    pub unseen: bool,
}

struct Sent {
    session: Arc<Session>,
    text: String,
    key: Option<(&'static str, &'static [u8])>,
}

/// The keys, and what a terminal sends for them.
const KEYS: [(&str, &[u8]); 6] = [("ctrl-c", b"\x03"), ("ctrl-d", b"\x04"), ("escape", b"\x1b"), ("tab", b"\t"), ("up", b"\x1b[A"), ("down", b"\x1b[B")];

/// `!!`, `!x` and `^a^b`, which a shell replaces by parts of earlier lines.
fn recalls_history(line: &str) -> bool {
    let c: Vec<char> = line.chars().collect();
    let event = |i: usize| c[i] == '!' && !matches!(c.get(i + 1), None | Some(' ' | '\n' | '=' | '(' | '"' | '\'')) && !(i > 0 && (matches!(c[i - 1], '$' | '[') || c[i - 1] == '{' && i > 1 && c[i - 2] == '$'));
    (0..c.len()).any(event) || line.lines().any(|l| l.trim_start().starts_with('^')) || line.split([';', '&', '|', '(', '{', '\n']).any(|p| p.split_whitespace().next() == Some("fc"))
}

impl Agent {
    fn terminals(&self) -> Result<&Terminals, String> {
        self.terminals.as_ref().ok_or(NOT_HERE.into())
    }

    fn terminal_of(&self, args: &Val) -> Result<Arc<Session>, String> {
        let id = args.get("id").and_then(|v| v.as_u64().or_else(|| v.as_str()?.trim().parse().ok())).ok_or("\"id\" is missing: the number of the terminal")?;
        self.terminals()?.find(id)
    }

    /// The command of `pty_open`; None: a shell.
    fn wanted(args: &Val) -> Option<String> {
        let c = args.get_str("command").unwrap_or("").trim();
        (!matches!(c, "" | "bash" | "bash -i" | "/bin/bash" | "/usr/bin/bash")).then(|| c.to_string())
    }

    /// What `pty_open` or `pty_send` would do; None for the other calls. Err: it is refused whatever the user says.
    pub fn typing(&self, c: &ToolCall) -> Result<Option<Typing>, String> {
        let args = json::parse(&c.arguments).unwrap_or(Val::Null);
        match c.name.as_str() {
            "pty_open" => {
                self.terminals()?;
                let cmd = Self::wanted(&args).unwrap_or_default();
                refused(std::slice::from_ref(&cmd))?;
                Ok(Some(Typing { sends_out: network_rules::sends_out(&cmd), readings: vec![cmd.clone()], whole: cmd, terminal: None, was_out: false, unseen: false }))
            }
            "pty_send" => self.sent(&args).and_then(|s| look(&s)).map(Some),
            _ => Ok(None),
        }
    }

    /// Can the output of this call be text from the internet?
    pub fn shows_the_net(&self, c: &ToolCall) -> bool {
        let args = json::parse(&c.arguments).unwrap_or(Val::Null);
        c.name != "pty_open" && self.terminal_of(&args).is_ok_and(|s| lock(&s.input).out)
    }

    /// The input of a `pty_send`. A line end in it is an Enter.
    fn sent(&self, args: &Val) -> Result<Sent, String> {
        let session = self.terminal_of(args)?;
        let text = args.get_str("text").unwrap_or("");
        if let Some(k) = args.get_str("key").filter(|k| !k.is_empty()) {
            if !text.is_empty() {
                return Err("give text or a key, not both".into());
            }
            let key = KEYS.into_iter().find(|(n, _)| *n == k).ok_or(format!("unknown key; there are {}", KEYS.map(|k| k.0).join(", ")))?;
            return Ok(Sent { session, text: String::new(), key: Some(key) });
        }
        if text.chars().any(|c| c.is_control() && c != '\n') {
            return Err("not sent: the text has control characters. Give keys as \"key\", spaces instead of tabs, and make files with write".into());
        }
        let enter = args.get("enter").and_then(Val::as_bool).unwrap_or(true);
        if text.is_empty() && !enter {
            return Err("pty_send needs \"text\" or \"key\"".into());
        }
        if text.len() > SEND {
            return Err("not sent: this is too long to type. Make a file with write".into());
        }
        Ok(Sent { session, text: format!("{}{}", text, if enter { "\n" } else { "" }), key: None })
    }

    /// Run one of the four tools: the line for the UI, and the result.
    pub(super) fn terminal(&mut self, c: &ToolCall, cancel: &AtomicBool) -> (String, Result<String, String>) {
        let args = json::parse(&c.arguments).unwrap_or(Val::Null);
        let id = args.get("id").map_or("?".into(), |v| short(&v.as_str().map_or_else(|| v.to_json(), str::to_string), 10));
        // looked at again, right before it goes in
        let checked = self.typing(c);
        match c.name.as_str() {
            "pty_open" => {
                let label = |n: &str| format!("▣ open terminal{}: {}", n, short(&Self::wanted(&args).unwrap_or("bash".into()), 70));
                match checked.and_then(|_| self.open_terminal(&args, cancel)) {
                    Ok((s, out)) => (label(&format!(" {}", s.id)), Ok(out)),
                    Err(e) => (label(""), Err(e)),
                }
            }
            "pty_send" => {
                let what = args.get_str("key").filter(|k| !k.is_empty()).map_or_else(|| short(args.get_str("text").unwrap_or(""), 70), |k| format!("[{}]", short(k, 10)));
                let what = if what.is_empty() { "[enter]".into() } else { what };
                (format!("▣ terminal {}: {}", id, what), checked.and_then(|t| self.type_into(&args, t, cancel)))
            }
            "pty_read" => {
                let wait = args.get("wait").and_then(|v| v.as_f64()).unwrap_or(0.0).clamp(0.0, READ_MAX as f64);
                let out = self.terminal_of(&args).map(|s| {
                    *lock(&s.used) = Instant::now();
                    s.settle(None, Duration::from_secs_f64(wait), cancel);
                    *lock(&s.used) = Instant::now();
                    report(&s)
                });
                (format!("▣ terminal {}: read", id), out)
            }
            _ => (format!("▣ close terminal {}", id), self.terminal_of(&args).and_then(|s| self.terminals()?.close(s.id).map(|()| report(&s)))),
        }
    }

    fn open_terminal(&self, args: &Val, cancel: &AtomicBool) -> Result<(Arc<Session>, String), String> {
        let cwd = args.get_str("cwd").filter(|p| !p.trim().is_empty()).map_or_else(|| self.cwd.clone(), |p| self.path(p));
        if !cwd.is_dir() {
            return Err(format!("{} is no folder", cwd.display()));
        }
        let command = Self::wanted(args);
        let s = self.terminals()?.add(|id| Session::start(id, command.as_deref(), &cwd, self.mem.as_deref()))?;
        lock(&s.input).out = command.as_deref().is_some_and(network_rules::sends_out);
        s.settle(Some(0), WAIT, cancel);
        let out = report(&s);
        Ok((s, out))
    }

    fn type_into(&self, args: &Val, checked: Option<Typing>, cancel: &AtomicBool) -> Result<String, String> {
        let Sent { session: s, text, key } = self.sent(args)?;
        if let Some(end) = s.end() {
            return Err(format!("terminal {} has ended{}", s.id, end.code.map_or(String::new(), |c| format!(" (exit code {})", c))));
        }
        *lock(&s.used) = Instant::now();
        let before = s.screen().changes;
        let sent = match key {
            Some(("ctrl-c", _)) if s.unread() => {
                s.interrupt();
                Ok(())
            }
            _ if s.unread() => return Err("not sent: the program in this terminal has not read the last input yet. Look with pty_read, or stop it with the key ctrl-c".into()),
            Some((_, bytes)) => s.send(bytes.to_vec()),
            // the Enter key sends \r
            None => s.send(text.replace('\n', "\r").into_bytes()),
        };
        {
            let mut i = lock(&s.input);
            i.typed.add(&text);
            i.typed.unseen |= key.is_some_and(|k| edits_line(k.0));
            i.code |= network_rules::takes_code(&text);
            i.out |= checked.is_some_and(|t| t.sends_out);
        }
        sent?;
        s.settle(Some(before), WAIT, cancel);
        *lock(&s.used) = Instant::now();
        Ok(report(&s))
    }
}

/// Keys that a program can take as "complete", "the line before" and the like.
fn edits_line(key: &str) -> bool {
    !matches!(key, "ctrl-c" | "ctrl-d")
}

/// The rules that `bash` has for every command.
fn refused(readings: &[String]) -> Result<(), String> {
    if readings.iter().any(|r| uses_tor(r)) {
        return Err(NO_TOR.into());
    }
    if readings.iter().any(|r| starts_server(r)) {
        return Err("not started: a server belongs into open_result, with \"path\" = the folder that has index.html, or with \"command\" and \"url\"".into());
    }
    Ok(())
}

/// The refusals for an input, and what the user may have to be asked about.
fn look(sent: &Sent) -> Result<Typing, String> {
    let (s, i) = (&sent.session, lock(&sent.session.input));
    let interrupts = sent.key.is_some_and(|k| k.0 == "ctrl-c");
    let readings = i.typed.readings(&sent.text);
    let whole = i.typed.whole(&sent.text);
    if !interrupts {
        refused(&readings)?;
        if sent.key.is_none() && s.hides_input() {
            return Err("not sent: the program asks for something secret, such as a password, and you must never type one. End it with ctrl-c and ask the user to do this step".into());
        }
        if i.typed.longest(&sent.text) > typed::LINE {
            return Err("not sent: this line is too long for a terminal. Make a file with write".into());
        }
        let all = s.members();
        if shell_reads(&all, s.foreground()) {
            if sent.key.is_some_and(|k| edits_line(k.0)) {
                return Err("not sent: in a shell this key can put in a line that kestrel has not seen. Type the whole command".into());
            }
            if readings.iter().any(|r| recalls_history(r)) {
                return Err("not sent: ! and ^ can stand for earlier commands in a shell. Type the whole command; for a text with a ! make a file with write".into());
            }
        }
        // as with `bash`: whoever becomes root names the program for it in the command
        if s.root && sent.text.contains('\n') && has_shell(&all) && !root::names_root(&whole) {
            return Err("not sent: this shell can become root, so every command in it must name sudo itself. For work without root open another terminal or use bash".into());
        }
    }
    // typed ahead, it can still reach the shell behind the program that runs now
    let recalls = readings.iter().any(|r| recalls_history(r)) && has_shell(&s.members());
    let ends_line = sent.text.contains('\n') || sent.key.is_some_and(|k| k.0 == "ctrl-d");
    let sends = readings.iter().any(|r| network_rules::sends_out(r) || (i.code || !shell_reads(&s.members(), s.foreground())) && network_rules::input_sends_out(r));
    Ok(Typing {
        sends_out: sends && !interrupts,
        was_out: i.out && !interrupts,
        unseen: (i.typed.unseen || recalls) && ends_line,
        whole,
        readings: if interrupts { Vec::new() } else { readings },
        terminal: Some(format!("{}: {}", s.id, s.command)),
    })
}

/// What is new in a terminal, for Qwen.
fn report(s: &Session) -> String {
    let (news, lost) = s.screen().news();
    let mut at = news.len().saturating_sub(SHOW);
    while !news.is_char_boundary(at) {
        at += 1;
    }
    let mut out = String::new();
    if at + lost > 0 {
        out.push_str(&format!("[... {} bytes before this left out; let a command write to a file if you need all of it ...]\n", at + lost));
    }
    out.push_str(if news.trim().is_empty() { "(no new output)" } else { news[at..].trim_end_matches('\n') });
    if root::needed(&news, true) {
        out.push_str(NO_ROOT);
    }
    let state = match s.end() {
        Some(e) => {
            let how = e.code.map_or("by a signal".into(), |c| format!("with exit code {}", c));
            format!("has ended {}{}", how, e.note.map_or(String::new(), |n| format!("; {}", n)))
        }
        None if s.screen().asks() => "is open".into(),
        None => "is open and something still runs in it; pty_read with wait shows what comes".into(),
    };
    format!("{}\n[terminal {} {}]", out, s.id, sanitize::clean(&state))
}
