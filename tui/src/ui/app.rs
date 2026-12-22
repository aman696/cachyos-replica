//! kestrel UI state: transcript blocks, input line, scroll, confirm prompt. Pure (no terminal I/O).

use crate::harness::Turn;
use crate::markdown::Theme;
use crate::turn::{Config, StageState, TurnEvent};
use crate::undo::Snapshot;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::sync::mpsc::Sender;
use std::time::Instant;

pub const MAX_BLOCKS: usize = 200;
pub const MAX_THINKING: usize = 64 * 1024;
/// Turns that `/undo` can take back.
const MAX_UNDO: usize = 10;
/// A question may appear while the user types: a "y" counts only after this long without another key.
const CONFIRM_PAUSE: std::time::Duration = std::time::Duration::from_millis(700);

#[derive(Debug)]
pub enum Block {
    User(String),
    Stage { id: &'static str, label: String, state: StageState },
    Log(String),
    Activity(String),
    Thinking { text: String, started: Instant, secs: Option<f64> },
    Answer(String),
    Diff(String),
    Error(String),
    Meta(String),
}

#[derive(Debug, PartialEq)]
pub enum Action {
    None,
    Submit(String),
    Cancel,
    Quit,
    OpenLast,
    Compact,
    Confirm(bool),
}

pub struct App {
    pub cfg: Config,
    pub theme: Theme,
    pub blocks: Vec<Block>,
    pub history: Vec<Turn>,
    pub input: String,
    pub cursor: usize,
    pub input_hist: Vec<String>,
    pub hidx: Option<usize>,
    /// None = follow the bottom; Some(top line) = user scrolled.
    pub top: Option<usize>,
    pub view_h: usize,
    /// Last top line that shows the bottom (set by the view each frame).
    pub max_top: usize,
    pub busy: bool,
    pub busy_t0: Instant,
    pub confirm: Option<(String, Sender<bool>)>,
    /// When the question appeared, or the last key it ignored.
    confirm_t0: Instant,
    pub show_thinking: bool,
    pub last_usage: Option<(u64, u64, f64)>,
    pub engine_ok: bool,
    pub quit: bool,
    pub last_route: String,
    turn_start: usize,
    current_prompt: String,
    /// What the last turns changed, newest last.
    undo: Vec<Snapshot>,
    /// The names behind the numbers of the last `/resume` list.
    listed: Vec<String>,
}

const NO_CHANGES: &str = "No file changes to show or undo in this chat.";

fn cwd() -> std::path::PathBuf {
    std::env::current_dir().unwrap_or_default()
}

impl App {
    pub fn new(cfg: Config) -> Self {
        Self {
            cfg,
            theme: Theme::from_env(),
            blocks: Vec::new(),
            history: Vec::new(),
            input: String::new(),
            cursor: 0,
            input_hist: Vec::new(),
            hidx: None,
            top: None,
            view_h: 10,
            max_top: 0,
            busy: false,
            busy_t0: Instant::now(),
            confirm: None,
            confirm_t0: Instant::now(),
            show_thinking: false,
            last_usage: None,
            engine_ok: true,
            quit: false,
            last_route: "auto".into(),
            turn_start: 0,
            current_prompt: String::new(),
            undo: Vec::new(),
            listed: Vec::new(),
        }
    }
    fn push(&mut self, b: Block) {
        self.blocks.push(b);
        if self.blocks.len() > MAX_BLOCKS {
            let n = self.blocks.len() - MAX_BLOCKS;
            self.blocks.drain(0..n);
            self.turn_start = self.turn_start.saturating_sub(n);
        }
    }

    /// Esc/quit/signal while busy: answer a pending approval with "no" (unblocks the worker) and show feedback.
    pub fn begin_stop(&mut self) {
        if let Some((_, tx)) = self.confirm.take() {
            let _ = tx.send(false);
        }
        let start = self.turn_start.min(self.blocks.len());
        let mut scout = false;
        for b in &mut self.blocks[start..] {
            if let Block::Stage { id, label, state: StageState::Running } = b {
                if !label.ends_with("stopping…") {
                    label.push_str(" — stopping…");
                }
                scout |= *id == "scout";
            }
        }
        if scout {
            self.meta("Stopping the scout VM (cleanup can take up to ~40 s)…");
        }
    }

    fn end_running_stages(&mut self, to: StageState) {
        let start = self.turn_start.min(self.blocks.len());
        for b in &mut self.blocks[start..] {
            if let Block::Stage { state, .. } = b {
                if *state == StageState::Running {
                    *state = to;
                }
            }
        }
    }

    pub fn meta(&mut self, text: impl Into<String>) {
        self.push(Block::Meta(text.into()));
    }

    fn close_thinking(&mut self) {
        if let Some(Block::Thinking { started, secs, .. }) = self.blocks.last_mut() {
            if secs.is_none() {
                *secs = Some(started.elapsed().as_secs_f64());
            }
        }
    }

    /// Record a submitted prompt and mark the app busy (the caller spawns the worker).
    pub fn start_turn(&mut self, prompt: &str) {
        self.push(Block::User(prompt.to_string()));
        self.turn_start = self.blocks.len();
        self.current_prompt = prompt.to_string();
        self.busy = true;
        self.busy_t0 = Instant::now();
        self.top = None;
    }

    pub fn apply(&mut self, ev: TurnEvent) {
        match ev {
            TurnEvent::Stage { id, label, state } => {
                self.close_thinking();
                let start = self.turn_start.min(self.blocks.len());
                let found = self.blocks[start..].iter_mut().find_map(|b| match b {
                    Block::Stage { id: bid, label: bl, state: bs } if *bid == id => Some((bl, bs)),
                    _ => None,
                });
                match found {
                    Some((bl, bs)) => {
                        *bl = label;
                        *bs = state;
                    }
                    None => self.push(Block::Stage { id, label, state }),
                }
            }
            TurnEvent::Log(l) => {
                if let Some(Block::Log(prev)) = self.blocks.last_mut() {
                    *prev = l;
                } else {
                    self.push(Block::Log(l));
                }
            }
            TurnEvent::Activity(a) => {
                self.close_thinking();
                self.push(Block::Activity(a));
            }
            TurnEvent::Thinking(t) => match self.blocks.last_mut() {
                Some(Block::Thinking { text, secs: None, .. }) => {
                    if text.len() < MAX_THINKING {
                        text.push_str(&t);
                    }
                }
                _ => self.push(Block::Thinking { text: t, started: Instant::now(), secs: None }),
            },
            TurnEvent::Token(t) => {
                self.close_thinking();
                if let Some(Block::Answer(a)) = self.blocks.last_mut() {
                    a.push_str(&t);
                } else {
                    self.push(Block::Answer(t));
                }
            }
            TurnEvent::Usage { prompt_tokens, completion_tokens, secs } => {
                self.last_usage = Some((prompt_tokens, completion_tokens, secs));
            }
            TurnEvent::Confirm(summary, reply) => {
                self.confirm = Some((summary, reply));
                self.confirm_t0 = Instant::now();
            }
            TurnEvent::Finished { route, answer } => {
                self.close_thinking();
                self.end_running_stages(StageState::Done);
                self.busy = false;
                let has_answer = self.blocks[self.turn_start.min(self.blocks.len())..].iter().any(|b| matches!(b, Block::Answer(_)));
                if !has_answer && !answer.is_empty() {
                    self.push(Block::Answer(answer.clone()));
                }
                self.last_route = route.route.clone();
                self.history.push(Turn { user: std::mem::take(&mut self.current_prompt), assistant: answer });
            }
            TurnEvent::Compacted { turns, summary } => {
                crate::compact::apply(&mut self.history, turns, &summary);
                self.meta(format!("Context was getting full: {} earlier turns are now a summary. {}", turns, if self.cfg.chat { "The whole chat stays saved; /memory shows where." } else { "Nothing is written to disk." }));
            }
            TurnEvent::Files(s) => {
                self.undo.push(s);
                if self.undo.len() > MAX_UNDO {
                    self.undo.remove(0);
                }
            }
            TurnEvent::Retract => {
                if matches!(self.blocks.last(), Some(Block::Answer(_))) {
                    self.blocks.pop();
                }
            }
            TurnEvent::Idle => {
                self.end_running_stages(StageState::Done);
                self.busy = false;
            }
            TurnEvent::Error(e) => {
                self.close_thinking();
                self.end_running_stages(if e == "stopped" { StageState::Stopped } else { StageState::Failed });
                self.busy = false;
                self.confirm = None;
                self.push(Block::Error(if e == "stopped" { "Stopped.".into() } else { e }));
            }
        }
    }

    fn run_slash(&mut self, cmd: &str, arg: &str) {
        match cmd.to_ascii_lowercase().as_str() {
            "quit" | "exit" | "q" => self.quit = true,
            "help" => self.meta(
                "Two modes, for both models:\n  laptop (chat)   full access to this laptop, web and deep research; never the dark web\n  VM (auto, direct, web, dark)   dark web (and web) research in a throwaway VM; no laptop access, nothing saved to memory\nCommands:\n  /mode chat|auto|direct|web|dark   switch mode; dark only from a VM mode\n  /profile auto|plain|short|deep   how deep research goes, in both modes\n  /think auto|off|low|normal|high   how much Qwen thinks; auto picks by question (laptop mode)\n  /compact  summarise the older part of this chat now\n  /open     open the last result again (laptop mode)\n  /diff     what the last turn changed in files (laptop mode)\n  /undo     take back the file changes of the last turn, up to 10 turns; not those of shell commands (laptop mode)\n  /resume   list saved chats; /resume NUMBER goes on with one (laptop mode)\n  /memory   saved notes; /memory show NAME, /memory forget NAME (laptop mode)\n  /dossier  kept answers with their sources; /dossier save NAME keeps the last answer, /dossier show NAME (laptop mode)\n  /clear    start a new chat (saved memory stays)\n  /status   flags & free RAM\n  /quit     exit (stops Qwen if started here)\nStart options: --computer-use (Qwen may use desktop windows; laptop mode only) · --low-ram (start Qwen with less RAM)\nKeys: Enter send · Alt-Enter newline · Esc stop · Ctrl-T thinking · PgUp/PgDn scroll · Up/Down history · Ctrl-D quit",
            ),
            "open" => self.push(Block::Error("/open works in laptop mode only (/mode chat).".into())),
            "compact" => self.meta("This chat is too short to compact."),
            "memory" => self.memory(arg),
            "diff" | "undo" | "resume" | "dossier" if !self.cfg.chat => self.push(Block::Error(format!("/{} works in laptop mode only (/mode chat).", cmd))),
            "diff" => match self.undo.last().map(|s| s.diff(&cwd())) {
                None => self.meta(NO_CHANGES),
                Some(d) if d.is_empty() => self.meta("The files are as they were before the last change."),
                Some(d) => self.push(Block::Diff(d)),
            },
            "undo" => self.undo(arg),
            "resume" => self.resume(arg),
            "dossier" => self.dossier(arg),
            "clear" => {
                self.new_chat();
                self.blocks.clear();
                self.turn_start = 0;
                self.top = None;
                self.meta("Started a new chat. Saved notes and old chats are kept (/memory).");
            }
            "mode" => {
                if arg == "chat" {
                    // Text from VM research must not reach a model that can run commands here.
                    let fresh = !self.cfg.chat && !self.history.is_empty();
                    let was_chat = std::mem::replace(&mut self.cfg.chat, true);
                    self.cfg.force_net = None;
                    if !was_chat {
                        self.new_chat();
                    }
                    let note = if fresh { ". New chat: research from the VM does not come along" } else { "" };
                    self.meta(format!("Mode set to: chat (full access to this laptop, web, no dark web){}", note));
                    return;
                }
                if self.cfg.computer_use && matches!(arg, "auto" | "direct" | "dark") {
                    return self.push(Block::Error("Computer use works in laptop mode only, so this session stays there. For the VM modes, restart kestrel without --computer-use.".into()));
                }
                if arg == "dark" && self.cfg.chat {
                    self.push(Block::Error("The dark web never runs in laptop mode, only in the VM. Leave laptop mode first: /mode auto, then /mode dark.".into()));
                    return;
                }
                if arg == "web" && self.cfg.chat {
                    self.meta("Laptop mode already searches the web; /profile deep makes it thorough.");
                    return;
                }
                let v = match arg {
                    "auto" => Some(None),
                    "direct" => Some(Some("none")),
                    "web" => Some(Some("internet")),
                    "dark" => Some(Some("tor")),
                    _ => None,
                };
                match v {
                    Some(n) => {
                        // What was read on the laptop must not end up in a search query or in the VM.
                        let was_chat = std::mem::replace(&mut self.cfg.chat, false);
                        let note = if was_chat && !self.history.is_empty() { ". New chat: what was said in laptop mode does not come along" } else { "" };
                        if was_chat {
                            self.new_chat();
                        }
                        self.cfg.force_net = n.map(str::to_string);
                        self.meta(format!("Mode set to: {}{}", arg, note));
                    }
                    None => self.push(Block::Error("Usage: /mode chat|auto|direct|web|dark".into())),
                }
            }
            "profile" => match arg {
                "auto" | "" => {
                    self.cfg.profile = None;
                    self.meta("Profile set to: auto");
                }
                "plain" | "short" | "deep" => {
                    self.cfg.profile = Some(arg.into());
                    self.meta(format!("Profile set to: {}", arg));
                }
                _ => self.push(Block::Error("Usage: /profile auto|plain|short|deep".into())),
            },
            "think" => {
                if let Some(t) = crate::think::Think::parse(arg) {
                    self.cfg.think = t;
                } else if !arg.is_empty() {
                    return self.push(Block::Error("Usage: /think auto|off|low|normal|high".into()));
                }
                let t = self.cfg.think;
                let vm = if self.cfg.chat { "" } else { ". Used in laptop mode only; VM modes have their own setting" };
                let what = match t {
                    crate::think::Think::Auto => "off, low, normal or high, picked for each question".to_string(),
                    crate::think::Think::Off => "no thinking".to_string(),
                    t => format!("up to {} tokens per reply", t.budget()),
                };
                self.meta(format!("Thinking: {} ({}){}", t.name(), what, vm));
            }
            "status" => {
                let mut s = format!(
                    "model={} | mode={} | profile={} | think={} | minicheck={} | turns={} | MemAvailable={} MiB",
                    self.model_label(),
                    self.mode_label(),
                    self.cfg.profile.as_deref().unwrap_or("auto"),
                    self.cfg.think.name(),
                    if self.cfg.use_minicheck { "on" } else { "off" },
                    self.history.len(),
                    mem_available_mib()
                );
                for (on, name) in [(self.cfg.computer_use, "computer-use"), (self.cfg.low_ram, "low-ram")] {
                    if on {
                        s.push_str(&format!(" | {}=on", name));
                    }
                }
                self.meta(s);
            }
            other => self.push(Block::Error(format!("Unknown command \"/{}\". Try /help.", other))),
        }
    }

    /// Empty history, a new chat file, and the notes and the project as they are now.
    fn new_chat(&mut self) {
        self.history.clear();
        self.undo.clear();
        if let Some(m) = &mut self.cfg.memory {
            m.new_chat();
        }
        self.cfg.project = if self.cfg.chat { crate::project::context(&cwd()) } else { String::new() };
    }

    fn undo(&mut self, arg: &str) {
        if !matches!(arg, "" | "force") {
            return self.push(Block::Error("Usage: /undo, /undo force".into()));
        }
        let Some(s) = self.undo.last() else { return self.meta(NO_CHANGES) };
        match s.undo(&cwd(), arg == "force") {
            Ok(files) => {
                self.undo.pop();
                let files = files.join(", ");
                // or Qwen would go on as if its changes were still there
                if let Some(t) = self.history.last_mut() {
                    t.assistant.push_str(&format!("\n\n[Afterwards the user undid file changes with /undo: {}]", files));
                }
                self.meta(format!("Undone: {}. Files changed by shell commands are not covered. {} more turns can be undone.", files, self.undo.len()));
            }
            Err(e) => self.push(Block::Error(e)),
        }
    }

    fn resume(&mut self, arg: &str) {
        let Some(m) = &mut self.cfg.memory else { return self.push(Block::Error("There is no memory folder to resume from.".into())) };
        if arg.is_empty() {
            let chats = m.chats();
            self.listed = chats.iter().map(|c| c.name.clone()).collect();
            let list: String = chats
                .iter()
                .enumerate()
                .map(|(i, c)| format!("{}  {}  {} turns  {}\n", i + 1, c.time, c.turns, c.first.chars().take(80).collect::<String>()))
                .collect();
            return self.meta(if list.is_empty() { "No saved chats yet.".into() } else { format!("Saved chats (UTC), newest first:\n{}Go on with one: /resume NUMBER", list) });
        }
        if self.listed.is_empty() {
            self.listed = m.chats().into_iter().map(|c| c.name).collect();
        }
        let name = match arg.parse::<usize>() {
            Ok(n) => n.checked_sub(1).and_then(|i| self.listed.get(i)).cloned().unwrap_or(arg.to_string()),
            Err(_) => arg.to_string(),
        };
        match m.resume(&name) {
            Ok((turns, left_out)) => {
                let last = turns.last().cloned();
                self.undo.clear();
                self.listed.clear();
                self.blocks.clear();
                self.turn_start = 0;
                self.top = None;
                self.cfg.project = crate::project::context(&cwd());
                let old = if left_out > 0 { format!(" The {} oldest turns are left out; Qwen can look them up.", left_out) } else { String::new() };
                self.meta(format!("Resumed the chat {} with {} turns.{} It ended with:", name, turns.len(), old));
                self.history = turns;
                if let Some(t) = last {
                    self.push(Block::User(t.user));
                    self.push(Block::Answer(t.assistant));
                }
            }
            Err(e) => self.push(Block::Error(e)),
        }
    }

    fn memory(&mut self, arg: &str) {
        let Some(m) = self.cfg.mem() else {
            return self.push(Block::Error("Memory works in laptop mode only (/mode chat); VM modes save nothing.".into()));
        };
        let res = match arg.split_once(' ').unwrap_or((arg, "")) {
            ("", _) => {
                let notes = Some(m.list()).filter(|l| !l.is_empty()).unwrap_or("No notes yet.\n".into());
                Ok(format!("{}Files (notes and all chats): {}", notes, m.folder().display()))
            }
            ("show", n) => m.show(n),
            ("forget", n) => m.forget(n),
            _ => Err("Usage: /memory, /memory show NAME, /memory forget NAME".into()),
        };
        match res {
            Ok(t) => self.meta(t),
            Err(e) => self.push(Block::Error(e)),
        }
    }

    /// Laptop mode only (run_slash checks it, and so does `mem()`). Its chat never holds VM research: `/mode chat` starts a new one.
    fn dossier(&mut self, arg: &str) {
        let Some(m) = self.cfg.mem() else { return self.push(Block::Error("There is no memory folder for dossiers.".into())) };
        let (cmd, name) = arg.split_once(char::is_whitespace).map_or((arg, ""), |(c, n)| (c, n.trim()));
        let res = match (cmd, name) {
            ("" | "list", "") => Ok(Some(m.dossiers()).filter(|l| !l.is_empty()).unwrap_or("No dossiers yet. Keep the last answer with /dossier save NAME".into())),
            ("show", n) if !n.is_empty() => m.show_dossier(n),
            ("save", n) if !n.is_empty() => match self.history.last().filter(|t| t.user != crate::compact::MARK && !t.assistant.trim().is_empty()) {
                Some(t) => {
                    let body = format!("## Question\n\n{}\n\n## Answer\n\n{}", t.user.trim(), t.assistant.trim());
                    let q: String = t.user.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(80).collect();
                    m.save_dossier(n, &body, &answer_sources(&t.assistant)).map(|r| format!("{} It holds the answer to: {}", r, q))
                }
                None => Err("There is no answer to save in this chat. Ask something first; after /compact, old answers are only a summary.".into()),
            },
            _ => Err("Usage: /dossier, /dossier save NAME, /dossier show NAME".into()),
        };
        match res {
            Ok(t) => self.meta(t),
            Err(e) => self.push(Block::Error(e)),
        }
    }

    /// `/compact`: busy without a question.
    pub fn start_compact(&mut self) {
        self.turn_start = self.blocks.len();
        self.busy = true;
        self.busy_t0 = Instant::now();
        self.top = None;
    }

    pub fn mode_label(&self) -> &'static str {
        if self.cfg.chat {
            return "chat";
        }
        match self.cfg.force_net.as_deref() {
            Some("none") => "direct",
            Some("internet") => "web",
            Some("tor") => "dark",
            _ => "auto",
        }
    }

    pub fn model_label(&self) -> String {
        let base = if self.cfg.model.is_empty() { "qwen4" } else { self.cfg.model.as_str() };
        if self.cfg.abliterated { format!("{} (abliterated)", base) } else { base.to_string() }
    }

    fn set_input(&mut self, s: String) {
        self.cursor = s.len();
        self.input = s;
    }

    pub fn on_key(&mut self, key: KeyEvent) -> Action {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT) || key.modifiers.contains(KeyModifiers::SHIFT);
        if self.confirm.is_some() {
            let yes = match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') if self.confirm_t0.elapsed() >= CONFIRM_PAUSE => true,
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc | KeyCode::Enter => false,
                KeyCode::Char('c') if ctrl => false,
                _ => {
                    self.confirm_t0 = Instant::now();
                    return Action::None;
                }
            };
            if let Some((_, tx)) = self.confirm.take() {
                let _ = tx.send(yes);
            }
            return Action::Confirm(yes);
        }
        match key.code {
            KeyCode::Char('c') if ctrl => return if self.busy { Action::Cancel } else { Action::Quit },
            KeyCode::Char('d') if ctrl => {
                if !self.busy && self.input.is_empty() {
                    return Action::Quit;
                }
            }
            KeyCode::Char('t') if ctrl => self.show_thinking = !self.show_thinking,
            KeyCode::Char('u') if ctrl => self.set_input(String::new()),
            KeyCode::Esc => {
                if self.busy {
                    return Action::Cancel;
                }
                self.set_input(String::new());
            }
            KeyCode::Enter if alt => {
                self.input.insert(self.cursor, '\n');
                self.cursor += 1;
            }
            KeyCode::Enter => {
                let text = self.input.trim().to_string();
                if text.is_empty() || self.busy {
                    return Action::None;
                }
                self.input_hist.push(text.clone());
                if self.input_hist.len() > 100 {
                    self.input_hist.remove(0);
                }
                self.hidx = None;
                self.set_input(String::new());
                if let Some(rest) = text.strip_prefix('/') {
                    let (cmd, arg) = rest.split_once(' ').unwrap_or((rest, ""));
                    if cmd.eq_ignore_ascii_case("open") && self.cfg.chat {
                        return Action::OpenLast;
                    }
                    if cmd.eq_ignore_ascii_case("compact") && self.history.len() > crate::compact::KEEP_TURNS {
                        return Action::Compact;
                    }
                    self.run_slash(cmd, arg.trim());
                    return if self.quit { Action::Quit } else { Action::None };
                }
                return Action::Submit(text);
            }
            KeyCode::PageUp => {
                let page = self.view_h.saturating_sub(2).max(1);
                let cur = self.top.unwrap_or(self.max_top);
                self.top = Some(cur.saturating_sub(page));
            }
            KeyCode::PageDown => {
                let page = self.view_h.saturating_sub(2).max(1);
                if let Some(t) = self.top {
                    self.top = Some(t.saturating_add(page)); // view clamps; reaching bottom resumes follow
                }
            }
            KeyCode::Up if !self.input.contains('\n') => {
                if self.input_hist.is_empty() {
                    return Action::None;
                }
                let i = match self.hidx {
                    None => self.input_hist.len() - 1,
                    Some(i) => i.saturating_sub(1),
                };
                self.hidx = Some(i);
                self.set_input(self.input_hist[i].clone());
            }
            KeyCode::Down if !self.input.contains('\n') => match self.hidx {
                Some(i) if i + 1 < self.input_hist.len() => {
                    self.hidx = Some(i + 1);
                    self.set_input(self.input_hist[i + 1].clone());
                }
                Some(_) => {
                    self.hidx = None;
                    self.set_input(String::new());
                }
                None => {}
            },
            KeyCode::Left => self.cursor = prev_boundary(&self.input, self.cursor),
            KeyCode::Right => self.cursor = next_boundary(&self.input, self.cursor),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.input.len(),
            KeyCode::Backspace => {
                if self.cursor > 0 {
                    let p = prev_boundary(&self.input, self.cursor);
                    self.input.replace_range(p..self.cursor, "");
                    self.cursor = p;
                }
            }
            KeyCode::Delete => {
                if self.cursor < self.input.len() {
                    let n = next_boundary(&self.input, self.cursor);
                    self.input.replace_range(self.cursor..n, "");
                }
            }
            KeyCode::Char(c) if !ctrl => {
                self.input.insert(self.cursor, c);
                self.cursor += c.len_utf8();
            }
            _ => {}
        }
        Action::None
    }
}

/// The links of the "Sources:" list of an answer, or all its links without such a list. Pages that Qwen did not open
/// (under "Not read" or in the note of cite.rs) are no sources.
fn answer_sources(answer: &str) -> Vec<String> {
    use crate::cite;
    let (text, careful) = answer.split_once(cite::CAREFUL).unwrap_or((answer, ""));
    let unopened = cite::urls(careful);
    let mut pos = 0;
    let mut list = None;
    for line in text.split_inclusive('\n') {
        let head = line.trim_start_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
        if head.strip_prefix("sources").is_some_and(|r| r.trim_start_matches(['*', '_', ' ']).starts_with(':') || r.trim_matches(['*', '_', ' ', '\r', '\n']).is_empty()) {
            list = Some(&text[pos..]);
        }
        pos += line.len();
    }
    let listed = list.map(|l| cite::unread(l, &unopened, "")).unwrap_or_default();
    if listed.is_empty() { cite::unread(text, &unopened, "") } else { listed }
}

fn prev_boundary(s: &str, i: usize) -> usize {
    s[..i].char_indices().next_back().map(|(p, _)| p).unwrap_or(0)
}

fn next_boundary(s: &str, i: usize) -> usize {
    s[i..].chars().next().map(|c| i + c.len_utf8()).unwrap_or(i)
}

pub fn mem_available_mib() -> usize {
    std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|t| t.lines().find(|l| l.starts_with("MemAvailable:")).and_then(|l| l.split_whitespace().nth(1)?.parse::<usize>().ok()))
        .map(|kb| kb / 1024)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn app_tokens_append_to_answer() {
        let mut a = App::new(Config::default());
        a.start_turn("q");
        a.apply(TurnEvent::Token("Hel".into()));
        a.apply(TurnEvent::Token("lo".into()));
        assert!(matches!(a.blocks.last(), Some(Block::Answer(t)) if t == "Hello"), "{:?}", a.blocks);
    }

    #[test]
    fn app_thinking_then_answer() {
        let mut a = App::new(Config::default());
        a.start_turn("q");
        a.apply(TurnEvent::Thinking("x".into()));
        a.apply(TurnEvent::Token("A".into()));
        let n = a.blocks.len();
        assert!(matches!(&a.blocks[n - 2], Block::Thinking { text, secs: Some(_), .. } if text == "x"), "{:?}", a.blocks);
        assert!(matches!(&a.blocks[n - 1], Block::Answer(t) if t == "A"));
    }

    #[test]
    fn app_stage_updates_in_place() {
        let mut a = App::new(Config::default());
        a.start_turn("q");
        a.apply(TurnEvent::Stage { id: "scout", label: "Preparing scout VM".into(), state: StageState::Running });
        a.apply(TurnEvent::Stage { id: "scout", label: "Exporting notes".into(), state: StageState::Running });
        a.apply(TurnEvent::Stage { id: "scout", label: "Scout finished".into(), state: StageState::Done });
        let stages: Vec<&Block> = a.blocks.iter().filter(|b| matches!(b, Block::Stage { id: "scout", .. })).collect();
        assert_eq!(stages.len(), 1);
        assert!(matches!(stages[0], Block::Stage { label, state: StageState::Done, .. } if label == "Scout finished"));
    }

    #[test]
    fn keys_esc_cancels_when_busy() {
        let mut a = App::new(Config::default());
        a.start_turn("q");
        assert_eq!(a.on_key(key(KeyCode::Esc)), Action::Cancel);
        let mut b = App::new(Config::default());
        b.input = "draft".into();
        b.cursor = 5;
        assert_eq!(b.on_key(key(KeyCode::Esc)), Action::None);
        assert!(b.input.is_empty());
    }

    #[test]
    fn keys_enter_submits_and_slash_runs_locally() {
        let mut a = App::new(Config::default());
        for c in "hi".chars() {
            a.on_key(key(KeyCode::Char(c)));
        }
        assert_eq!(a.on_key(key(KeyCode::Enter)), Action::Submit("hi".into()));
        let mut b = App::new(Config::default());
        b.input = "/mode dark".into();
        b.cursor = b.input.len();
        assert_eq!(b.on_key(key(KeyCode::Enter)), Action::None);
        assert_eq!(b.cfg.force_net.as_deref(), Some("tor"));
    }

    #[test]
    fn laptop_chat_does_not_go_into_the_vm() {
        for mode in ["auto", "direct", "dark-from-auto"] {
            let mut a = app(false, true, &format!("leave{}", mode));
            a.history.push(Turn { user: "read my notes".into(), assistant: "PRIVATE".into() });
            enter(&mut a, if mode == "direct" { "/mode direct" } else { "/mode auto" });
            assert!(a.history.is_empty() && !a.cfg.chat, "{}", mode);
            // between VM modes the chat goes on
            a.history.push(Turn { user: "q".into(), assistant: "a".into() });
            enter(&mut a, "/mode dark");
            assert_eq!(a.history.len(), 1);
        }
    }

    #[test]
    fn typing_on_does_not_approve() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut a = App::new(Config::default());
        a.start_turn("q");
        a.apply(TurnEvent::Confirm("click Pay".into(), tx));
        for c in "my".chars() {
            assert_eq!(a.on_key(key(KeyCode::Char(c))), Action::None);
        }
        assert!(a.confirm.is_some() && rx.try_recv().is_err());
        a.confirm_t0 = Instant::now() - CONFIRM_PAUSE;
        assert_eq!(a.on_key(key(KeyCode::Char('y'))), Action::Confirm(true));
        assert_eq!(rx.try_recv(), Ok(true));
    }

    #[test]
    fn stop_answers_pending_confirm_no() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut a = App::new(Config::default());
        a.start_turn("q");
        a.apply(TurnEvent::Confirm("summary".into(), tx));
        a.begin_stop();
        assert!(a.confirm.is_none());
        assert_eq!(rx.recv_timeout(std::time::Duration::from_millis(100)), Ok(false));
    }

    #[test]
    fn stop_shows_feedback_on_running_stage() {
        let mut a = App::new(Config::default());
        a.start_turn("q");
        a.apply(TurnEvent::Stage { id: "scout", label: "Scout VM searching".into(), state: StageState::Running });
        a.begin_stop();
        assert!(a.blocks.iter().any(|b| matches!(b, Block::Stage { label, .. } if label.contains("stopping"))), "{:?}", a.blocks);
    }

    #[test]
    fn error_ends_running_stages() {
        let mut a = App::new(Config::default());
        a.start_turn("q");
        a.apply(TurnEvent::Stage { id: "answer", label: "Answering".into(), state: StageState::Running });
        a.apply(TurnEvent::Error("stopped".into()));
        assert!(!a.blocks.iter().any(|b| matches!(b, Block::Stage { state: StageState::Running, .. })), "{:?}", a.blocks);
    }

    #[test]
    fn slash_open_asks_for_the_last_result() {
        let mut a = App::new(Config { chat: true, ..Default::default() });
        a.set_input("/open".into());
        assert_eq!(a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)), Action::OpenLast);
        assert!(!a.blocks.iter().any(|b| matches!(b, Block::Error(_))), "{:?}", a.blocks);
        let mut a = App::new(Config::default()); // VM mode
        a.set_input("/open".into());
        assert_eq!(a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)), Action::None);
        assert!(matches!(a.blocks.last(), Some(Block::Error(_))));
    }

    #[test]
    fn compacting_replaces_old_turns() {
        let turn = |i: usize| Turn { user: format!("q{}", i), assistant: "a".into() };
        let mut a = App::new(Config { chat: true, ..Default::default() });
        a.history = (0..20).map(turn).collect();
        a.start_turn("now");
        a.apply(TurnEvent::Compacted { turns: 18, summary: "SUM".into() });
        let route = crate::harness::RouteDecision { route: "chat".into(), profile: "plain".into(), query: String::new(), needs_research: "none".into(), reason: String::new() };
        a.apply(TurnEvent::Finished { route, answer: "yes".into() });
        let users: Vec<&str> = a.history.iter().map(|t| t.user.as_str()).collect();
        assert_eq!(users[1..], ["q18", "q19", "now"]);
        assert_eq!(a.history[0].assistant, "SUM");
        assert!(a.blocks.iter().any(|b| matches!(b, Block::Meta(t) if t.contains("18 earlier"))), "{:?}", a.blocks);
    }

    #[test]
    fn slash_compact_and_memory() {
        let enter = |a: &mut App, t: &str| {
            a.set_input(t.into());
            a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
        };
        let last = |a: &App| format!("{:?}", a.blocks.last().unwrap());
        let d = std::env::temp_dir().join(format!("kestrel-appmem-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let mut a = App::new(Config { chat: true, memory: Some(crate::memory::Memory::open(d)), ..Default::default() });
        assert_eq!(enter(&mut a, "/compact"), Action::None);
        assert!(last(&a).contains("too short"), "{}", last(&a));
        a.history = vec![Turn { user: "q".into(), assistant: "a".into() }; 5];
        assert_eq!(enter(&mut a, "/compact"), Action::Compact);
        a.cfg.memory.as_ref().unwrap().remember("editor", "Uses helix.").unwrap();
        enter(&mut a, "/memory");
        assert!(last(&a).contains("editor"), "{}", last(&a));
        enter(&mut a, "/memory show editor");
        assert!(last(&a).contains("Uses helix."), "{}", last(&a));
        enter(&mut a, "/memory forget editor");
        assert!(a.cfg.memory.as_ref().unwrap().list().is_empty());
    }

    #[test]
    fn mode_chat_and_auto() {
        let mut a = App::new(Config { chat: true, ..Default::default() });
        assert_eq!(a.mode_label(), "chat");
        a.run_slash("mode", "auto");
        assert_eq!(a.mode_label(), "auto");
        assert!(!a.cfg.chat);
        a.run_slash("mode", "chat");
        assert!(a.cfg.chat && a.cfg.force_net.is_none());
    }

    fn enter(a: &mut App, t: &str) -> Action {
        a.set_input(t.into());
        a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
    }
    fn is_error(a: &App) -> bool {
        matches!(a.blocks.last(), Some(Block::Error(_)))
    }
    fn app(abliterated: bool, chat: bool, tag: &str) -> App {
        let d = std::env::temp_dir().join(format!("kestrel-zone-{}-{}-{}", tag, abliterated, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let mut a = App::new(Config { abliterated, chat, memory: Some(crate::memory::Memory::open(d)), ..Default::default() });
        a.history = vec![Turn { user: "q".into(), assistant: "from the dark web".into() }; 3];
        a
    }

    #[test]
    fn laptop_mode_has_every_command_but_the_dark_web() {
        for abliterated in [false, true] {
            let mut a = app(abliterated, true, "laptop");
            assert_eq!(enter(&mut a, "/open"), Action::OpenLast);
            assert_eq!(enter(&mut a, "/compact"), Action::Compact);
            enter(&mut a, "/memory");
            assert!(!is_error(&a), "{:?}", a.blocks.last());
            enter(&mut a, "/mode dark");
            assert!(is_error(&a) && a.cfg.chat && a.cfg.force_net.is_none(), "{:?}", a.blocks.last());
        }
    }

    #[test]
    fn vm_mode_has_compact_but_nothing_of_the_laptop() {
        for abliterated in [false, true] {
            let mut a = app(abliterated, false, "vm");
            enter(&mut a, "/mode dark");
            assert_eq!(a.mode_label(), "dark");
            assert_eq!(enter(&mut a, "/compact"), Action::Compact);
            for c in ["/open", "/memory", "/memory show x"] {
                assert_eq!(enter(&mut a, c), Action::None);
                assert!(is_error(&a), "{}", c);
            }
        }
    }

    #[test]
    fn research_text_does_not_follow_into_laptop_mode() {
        for abliterated in [false, true] {
            let mut a = app(abliterated, false, "cross");
            enter(&mut a, "/mode chat");
            assert!(a.cfg.chat && a.history.is_empty(), "the VM chat ends here");
            a.history = vec![Turn { user: "q".into(), assistant: "a".into() }];
            enter(&mut a, "/mode chat");
            assert_eq!(a.history.len(), 1, "already on the laptop: nothing is lost");
        }
    }

    fn change(a: &mut App, f: &std::path::Path, text: &str) {
        let mut s = crate::undo::Snapshot::default();
        s.record(f);
        std::fs::write(f, text).unwrap();
        a.apply(TurnEvent::Files(s.finish().unwrap()));
    }
    fn last(a: &App) -> String {
        format!("{:?}", a.blocks.last().unwrap())
    }

    #[test]
    fn diff_and_undo_go_back_turn_by_turn() {
        let mut a = app(false, true, "undo");
        for c in ["/diff", "/undo"] {
            enter(&mut a, c);
            assert!(last(&a).contains("No file changes"), "{}", last(&a));
        }
        let f = std::env::temp_dir().join(format!("kestrel-appundo-{}", std::process::id()));
        std::fs::write(&f, "v0\n").unwrap();
        for i in 1..=12 {
            change(&mut a, &f, &format!("v{}\n", i));
        }
        enter(&mut a, "/diff");
        assert!(last(&a).contains("-v11") && last(&a).contains("+v12"), "{}", last(&a));
        enter(&mut a, "/undo");
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "v11\n");
        assert!(last(&a).contains("kestrel-appundo") && a.history.last().unwrap().assistant.contains("undid"), "Qwen is told");
        std::fs::write(&f, "mine").unwrap();
        enter(&mut a, "/undo");
        assert!(is_error(&a) && std::fs::read_to_string(&f).unwrap() == "mine");
        enter(&mut a, "/undo force");
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "v10\n");
        for _ in 0..20 {
            enter(&mut a, "/undo");
        }
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "v2\n", "ten turns are kept");
        let _ = std::fs::remove_file(&f);
    }

    #[test]
    fn undo_ends_with_the_chat_and_the_mode() {
        let f = std::env::temp_dir().join(format!("kestrel-appundo2-{}", std::process::id()));
        for c in ["/clear", "/mode auto"] {
            let mut a = app(false, true, "undoend");
            change(&mut a, &f, c);
            enter(&mut a, c);
            if !a.cfg.chat {
                for c in ["/undo", "/diff"] {
                    enter(&mut a, c);
                    assert!(is_error(&a), "laptop mode only");
                }
                enter(&mut a, "/mode chat");
            }
            enter(&mut a, "/undo");
            assert!(last(&a).contains("No file changes") && f.exists());
        }
        let _ = std::fs::remove_file(&f);
    }

    #[test]
    fn resume_lists_and_loads_chats() {
        let mut a = app(false, true, "resume");
        enter(&mut a, "/resume");
        assert!(last(&a).contains("No saved chats"));
        for (q, ans) in [("build the rover", "Motor pin 17."), ("next?", "Wheels.")] {
            a.cfg.memory.as_ref().unwrap().save_turn(q, ans, &[]).unwrap();
        }
        enter(&mut a, "/clear");
        enter(&mut a, "/resume");
        assert!(last(&a).contains("1  ") && last(&a).contains("build the rover") && last(&a).contains("2 turns"), "{}", last(&a));
        enter(&mut a, "/resume 7");
        assert!(is_error(&a) && a.history.is_empty());
        enter(&mut a, "/resume 1");
        assert_eq!(a.history.len(), 2);
        assert_eq!(a.history[0].assistant, "Motor pin 17.");
        assert!(a.blocks.iter().any(|b| matches!(b, Block::Answer(t) if t == "Wheels.")), "{:?}", a.blocks);
        enter(&mut a, "/mode auto");
        enter(&mut a, "/resume 1");
        assert!(is_error(&a), "laptop mode only");
    }

    #[test]
    fn dossier_saves_the_last_answer_with_its_sources() {
        let mut a = app(false, true, "dossier");
        a.history.clear();
        enter(&mut a, "/dossier save early");
        assert!(is_error(&a) && last(&a).contains("no answer"), "{}", last(&a));
        enter(&mut a, "/dossier");
        assert!(last(&a).contains("No dossiers yet"), "{}", last(&a));
        let turn = |q: &str, t: &str| Turn { user: q.into(), assistant: t.into() };
        a.history = vec![turn("old question", "old https://old.example/"), turn("Which kernel?", "It is 7.2 [1], see https://inline.example/.\n\nSources:\n1. https://a.example/x\n2. http://b.example/y")];
        enter(&mut a, "/dossier save  Kernel news ");
        assert!(!is_error(&a) && last(&a).contains("kernel-news with 2 sources") && last(&a).contains("Which kernel?"), "{}", last(&a));
        for c in ["/dossier", "/dossier list", "/DOSSIER list"] {
            enter(&mut a, c);
            assert!(last(&a).contains("kernel-news") && !is_error(&a), "{}", last(&a));
        }
        enter(&mut a, "/dossier show kernel news");
        let t = last(&a);
        assert!(t.contains("Which kernel?") && t.contains("It is 7.2 [1]") && t.contains("1. <https://a.example/x>") && !t.contains("old question") && !t.contains("<https://inline"), "{}", t);
        assert_eq!(a.history.len(), 2, "a shown dossier does not reach Qwen");
        for c in ["/dossier show nope", "/dossier show", "/dossier save", "/dossier drop x", "/dossier list x"] {
            enter(&mut a, c);
            assert!(is_error(&a), "{}", c);
        }
        a.history = vec![turn(crate::compact::MARK, "summary")];
        enter(&mut a, "/dossier save summary");
        assert!(is_error(&a), "a summary is not an answer");
    }

    #[test]
    fn dossier_never_takes_vm_research() {
        for abliterated in [false, true] {
            let mut a = app(abliterated, false, "dossiervm");
            for c in ["/dossier", "/dossier list", "/dossier save x", "/dossier show x"] {
                enter(&mut a, c);
                assert!(is_error(&a) && last(&a).contains("/dossier works in laptop mode only"), "{}", last(&a));
            }
            enter(&mut a, "/mode chat");
            enter(&mut a, "/dossier save x");
            assert!(is_error(&a) && a.cfg.memory.as_ref().unwrap().dossiers().is_empty(), "the VM chat did not come along");
        }
    }

    #[test]
    fn answer_sources_leaves_out_unopened_pages() {
        let s = |t: &str| answer_sources(t);
        assert_eq!(s("A https://a.com/1 and (https://b.com/2), again https://a.com/1, mine http://localhost:3000/"), ["https://a.com/1", "https://b.com/2"]);
        assert_eq!(s("See https://a.com/1\n\n**Sources:**\n- https://b.com/2\n\n**Not read:**\n- https://c.com/3"), ["https://b.com/2"]);
        assert_eq!(s("## Sources\n1. https://a.com/1\n"), ["https://a.com/1"]);
        assert_eq!(s("Sources are at https://a.com/1\nmore at https://b.com/2").len(), 2, "not a heading");
        assert_eq!(s("https://a.com/1\n\nSources: none"), ["https://a.com/1"]);
        let t = format!("Sources:\n1. https://a.com/1\n2. https://bad.com/2\n\n{}\n- https://bad.com/2\n", crate::cite::CAREFUL);
        assert_eq!(s(&t), ["https://a.com/1"]);
        assert!(s("no links").is_empty());
    }

    #[test]
    fn computer_use_keeps_the_session_on_the_laptop() {
        for abliterated in [false, true] {
            let mut a = app(abliterated, true, "gui");
            a.cfg.computer_use = true;
            for m in ["auto", "direct", "dark"] {
                enter(&mut a, &format!("/mode {}", m));
                assert!(is_error(&a) && last(&a).contains("restart kestrel without --computer-use"), "{}", last(&a));
                assert!(a.cfg.chat && a.cfg.computer_use && a.cfg.force_net.is_none() && a.history.len() == 3, "{}", m);
            }
            for m in ["web", "chat"] {
                enter(&mut a, &format!("/mode {}", m));
                assert!(!is_error(&a) && a.cfg.chat && a.cfg.force_net.is_none() && a.history.len() == 3, "{}", m);
            }
        }
    }

    #[test]
    fn status_and_help_name_the_new_options() {
        let mut a = app(false, true, "status");
        enter(&mut a, "/status");
        assert!(!last(&a).contains("computer-use") && !last(&a).contains("low-ram"), "{}", last(&a));
        (a.cfg.computer_use, a.cfg.low_ram) = (true, true);
        enter(&mut a, "/status");
        assert!(last(&a).contains(" | computer-use=on | low-ram=on"), "{}", last(&a));
        enter(&mut a, "/help");
        let Some(Block::Meta(h)) = a.blocks.last() else { panic!() };
        for w in ["\n  /dossier ", "\n  /status ", "\nStart options: ", "--computer-use", "--low-ram", "\nKeys: "] {
            assert_eq!(h.matches(w).count(), 1, "{}", w);
        }
    }

    #[test]
    fn a_retracted_answer_disappears() {
        let mut a = App::new(Config { chat: true, ..Default::default() });
        a.start_turn("q");
        a.apply(TurnEvent::Token("First I look.".into()));
        a.apply(TurnEvent::Activity("⌕ search".into()));
        a.apply(TurnEvent::Token("wrong".into()));
        a.apply(TurnEvent::Retract);
        a.apply(TurnEvent::Token("right".into()));
        let t: Vec<&str> = a.blocks.iter().filter_map(|b| if let Block::Answer(t) = b { Some(t.as_str()) } else { None }).collect();
        assert_eq!(t, ["First I look.", "right"]);
        a.apply(TurnEvent::Retract);
        a.apply(TurnEvent::Retract);
        assert!(a.blocks.iter().any(|b| matches!(b, Block::Activity(_))), "only text goes");
    }

    #[test]
    fn slash_think() {
        for abliterated in [false, true] {
            let mut a = app(abliterated, true, "think");
            enter(&mut a, "/think high");
            assert_eq!(a.cfg.think.name(), "high");
            enter(&mut a, "/think");
            assert!(format!("{:?}", a.blocks.last()).contains("high") && !is_error(&a), "says what is set");
            enter(&mut a, "/think auto");
            assert!(format!("{:?}", a.blocks.last()).contains("each question"));
            enter(&mut a, "/think high");
            enter(&mut a, "/think max");
            assert!(is_error(&a) && a.cfg.think.name() == "high");
            let mut a = app(abliterated, false, "thinkvm");
            enter(&mut a, "/think off");
            assert!(format!("{:?}", a.blocks.last()).contains("laptop mode"), "says that the VM does not use it");
        }
    }

    #[test]
    fn deep_research_and_web_stay_in_laptop_mode() {
        for abliterated in [false, true] {
            let mut a = app(abliterated, true, "deep");
            enter(&mut a, "/profile auto");
            assert!(a.cfg.chat);
            enter(&mut a, "/profile deep");
            assert!(a.cfg.chat && a.cfg.profile.as_deref() == Some("deep"));
            enter(&mut a, "/mode web");
            assert!(a.cfg.chat && a.cfg.force_net.is_none() && !is_error(&a), "the normal web needs no VM");
            let mut a = app(abliterated, false, "deepvm");
            enter(&mut a, "/mode web");
            enter(&mut a, "/profile deep");
            assert!(!a.cfg.chat && a.mode_label() == "web", "a VM session stays in the VM");
        }
    }

    #[test]
    fn activity_lines_append() {
        let mut a = App::new(Config::default());
        a.start_turn("q");
        a.apply(TurnEvent::Thinking("t".into()));
        a.apply(TurnEvent::Activity("⌕ search \"a\"".into()));
        a.apply(TurnEvent::Activity("↗ open a.org".into()));
        let n = a.blocks.iter().filter(|b| matches!(b, Block::Activity(_))).count();
        assert_eq!(n, 2);
        assert!(a.blocks.iter().any(|b| matches!(b, Block::Thinking { secs: Some(_), .. })), "thinking closed");
    }

    #[test]
    fn keys_confirm_y_and_default_no() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut a = App::new(Config::default());
        a.start_turn("q");
        a.apply(TurnEvent::Confirm("summary".into(), tx));
        a.confirm_t0 = Instant::now() - CONFIRM_PAUSE;
        assert_eq!(a.on_key(key(KeyCode::Char('y'))), Action::Confirm(true));
        assert!(rx.recv().unwrap());
        assert!(a.confirm.is_none());
    }
}
