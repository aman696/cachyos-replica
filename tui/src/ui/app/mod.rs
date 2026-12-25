//! kestrel UI state: transcript blocks, input line, scroll, confirm prompt. Pure (no terminal I/O).
//!
//! Here: the state and what turn events do to it. `keys.rs` keyboard, `edit.rs` cursor, `paste.rs` pasted text, `dropped.rs` files dropped on the terminal,
//! `commands.rs` slash commands, `saved.rs` the slash commands for file changes, chats, notes and dossiers, `model.rs`
//! the one that switches the model, `picker.rs` the list of files for `@path`, `queue.rs` messages that wait for Qwen, `rules.rs`
//! what a command needs of the mode, `footprint.rs` the check of what the public can find about the user, `page.rs` what only the page of `kestrel gui` does, `rewind.rs` asking an earlier question
//! again, `skills.rs` skills and packs, `voice.rs` speaking instead of typing, `goal.rs` the rounds of `/goal`, `sure.rs` the start of `/sure`, `learn.rs` rules from failures.

mod commands;
mod dropped;
mod edit;
mod footprint;
mod goal;
mod keys;
mod learn;
pub use keys::is_command;
#[cfg(test)]
pub use keys::WHEEL_LINES;
pub use schedule::RESULT;
mod model;
mod page;
mod paste;
mod picker;
mod queue;
mod rewind;
pub(crate) mod rules;
pub(crate) mod saved;
pub(crate) mod schedule;
mod see;
pub(crate) mod skills;
mod sure;
mod terminals;
mod voice;

use crate::engine::{self, Model};
use crate::clipboard::Clipboard;
use crate::handoff::Draft;
use crate::harness::Turn;
use crate::markdown::Theme;
use crate::turn::{compact_limit, Config, Past, StageState, TurnEvent};
use crate::undo::Snapshot;
use std::sync::mpsc::Sender;
use std::time::Instant;

pub const MAX_BLOCKS: usize = 200;
pub const MAX_THINKING: usize = 64 * 1024;
/// Turns that `/undo` can take back.
const MAX_UNDO: usize = 10;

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
    /// `/handoff` in a long chat: Qwen has to write a summary first.
    Handoff(Box<Draft>),
    /// `/see`: an image first goes to the vision model.
    See(Box<crate::turn::See>),
    Switch(Box<Model>),
    Footprint(Box<crate::footprint::Ask>),
    /// `/learn try`: the name of a test, the number of a failure, or nothing.
    Learn(String),
    /// `/schedule run`: the name of a task that exists.
    RunTask(String),
    /// The next round of the goal.
    Round,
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
    /// What was being written when the history was opened.
    draft: String,
    /// The column that Up and Down try to keep, good only while the cursor is at this place.
    column: (usize, usize),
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
    /// First line shown of a question that is too long for the screen.
    pub confirm_scroll: usize,
    pub show_thinking: bool,
    /// Tokens of the last request and of its reply, and the seconds of writing. None: not counted since the chat changed.
    pub last_usage: Option<(u64, u64, f64)>,
    /// Tokens of the first request of the present turn: what the tools bring after it is not kept for the next question.
    first_prompt: Option<u64>,
    /// How often the older part of this chat became a summary.
    pub compacted: usize,
    pub engine_ok: bool,
    pub quit: bool,
    pub last_route: String,
    turn_start: usize,
    current_prompt: String,
    /// The pages of the last answer of a VM mode, only in memory, until the next question.
    vm_pages: Vec<crate::turn::Page>,
    /// What the last turns changed, newest last.
    undo: Vec<Snapshot>,
    /// The newest of them is from the last turn, and still there.
    fresh_changes: bool,
    /// The names behind the numbers of the last `/resume` list.
    listed: Vec<String>,
    /// The same for `/footprint list`.
    footprints: Vec<String>,
    /// Sent while Qwen was working, the oldest first: `queue.rs`.
    queue: Vec<queue::Queued>,
    queue_id: u64,
    /// Why Enter did not take the line while Qwen works. No block: that would cut the running answer in two.
    pub notice: Option<String>,
    /// The model that is being started (`busy` is set, too).
    pub switching: Option<String>,
    /// `switching` is the first model of this kestrel: messages wait for it, and commands that need no model work.
    pub starting: bool,
    pub clipboard: Clipboard,
    pub picker: picker::Picker,
    /// What a step changed; its line comes after it.
    step_diff: Option<String>,
    /// The page of `kestrel gui` shows this chat, not the terminal.
    gui: bool,
    max_blocks: usize,
    /// Counts the questions in `confirm`.
    confirm_id: u64,
    /// Goes up with every new chat, also a resumed one.
    chat_no: u64,
    /// Where in `blocks` each stretch of laptop mode (true) or VM mode begins; a new chat begins one, too.
    zones: Vec<(usize, bool)>,
    /// The questions of this chat that are on the screen and in the history, the oldest first: `rewind.rs`.
    asked: Vec<rewind::Asked>,
    asked_id: u64,
    /// The oldest turns of a resumed chat, which did not fit.
    left_out: usize,
    voice: voice::Voice,
    /// The list of steps above the input line is open.
    pub goal_open: bool,
    /// The goal as it was written into the chat file last.
    goal_saved: String,
    /// The same for the packs.
    packs_saved: String,
    /// engine::find_model; tests have their own.
    find: fn(&str) -> Result<Model, String>,
}

impl App {
    pub fn new(mut cfg: Config) -> Self {
        cfg.terminals = Some(Default::default());
        Self {
            zones: vec![(0, cfg.chat)],
            cfg,
            theme: Theme::from_env(),
            vm_pages: Vec::new(),
            blocks: Vec::new(),
            history: Vec::new(),
            input: String::new(),
            cursor: 0,
            input_hist: Vec::new(),
            hidx: None,
            draft: String::new(),
            column: (0, 0),
            top: None,
            view_h: 10,
            max_top: 0,
            busy: false,
            busy_t0: Instant::now(),
            confirm: None,
            confirm_t0: Instant::now(),
            confirm_scroll: 0,
            show_thinking: false,
            last_usage: None,
            first_prompt: None,
            compacted: 0,
            engine_ok: true,
            quit: false,
            last_route: "auto".into(),
            turn_start: 0,
            current_prompt: String::new(),
            undo: Vec::new(),
            fresh_changes: false,
            listed: Vec::new(),
            footprints: Vec::new(),
            queue: Vec::new(),
            queue_id: 0,
            notice: None,
            switching: None,
            starting: false,
            clipboard: Clipboard::default(),
            picker: Default::default(),
            step_diff: None,
            gui: false,
            max_blocks: MAX_BLOCKS,
            confirm_id: 0,
            chat_no: 0,
            asked: Vec::new(),
            asked_id: 0,
            left_out: 0,
            voice: Default::default(),
            goal_open: false,
            goal_saved: "null".into(),
            packs_saved: "[]".into(),
            find: engine::find_model,
        }
        .with_skills_banner()
        .with_settings_note()
        .with_schedule_banner()
    }
    /// Else a feature would be off without a word.
    fn with_settings_note(mut self) -> Self {
        if let Some(e) = crate::settings::problem() {
            self.push(Block::Error(crate::sanitize::clean(&e)));
        }
        self
    }

    /// With the models of model::testutil.
    #[cfg(test)]
    pub fn for_tests(cfg: Config) -> Self {
        Self { find: crate::model::testutil::find, ..Self::new(cfg) }
    }
    fn push(&mut self, b: Block) {
        self.blocks.push(b);
        if self.blocks.len() > self.max_blocks {
            let n = self.blocks.len() - self.max_blocks + if self.gui { page::DROP } else { 0 };
            self.blocks.drain(0..n);
            self.turn_start = self.turn_start.saturating_sub(n);
            self.zones.iter_mut().for_each(|z| z.0 = z.0.saturating_sub(n));
            self.drop_asked(n);
        }
    }

    /// The blocks that come now belong to a new chat.
    fn begin_chat(&mut self) {
        if let Some(t) = &self.cfg.terminals {
            t.close_all();
        }
        self.chat_no += 1;
        crate::agent::forget_crops();
        self.asked.clear();
        self.left_out = 0;
        self.leave_goal();
        self.goal_saved = "null".into();
        self.packs_saved = "[]".into();
        (self.last_usage, self.first_prompt) = (None, None);
        self.compacted = 0; // a resumed chat has its turns again, not the summary
        self.cfg.past = Past::New;
        self.zones.retain(|z| z.0 < self.blocks.len());
        self.zones.push((self.blocks.len(), self.cfg.chat));
    }

    /// Tokens in use and those that start compacting, counted as `turn/chat.rs` does; between two questions about what the
    /// next one starts with. None in the VM modes: what the research reads fills the context there, and it is not kept.
    pub fn context(&self) -> Option<(u64, u64)> {
        let (last, reply, _) = self.last_usage.filter(|u| self.cfg.chat && u.0 > 0)?;
        let prompt = if self.busy { last } else { self.first_prompt.unwrap_or(last) };
        Some((prompt + reply, compact_limit(&self.cfg) as u64))
    }

    /// For the terminal and `/status`: what is left before compacting, and how often that has happened.
    pub fn context_label(&self) -> String {
        let left = self.context().map(|(used, limit)| format!("{}% left", limit.saturating_sub(used) * 100 / limit.max(1)));
        let times = (self.compacted > 0).then(|| format!("compacted {}×", self.compacted));
        [left, times].into_iter().flatten().collect::<Vec<_>>().join(", ")
    }

    /// An empty screen, for a new or resumed chat.
    fn clear_blocks(&mut self) {
        self.blocks.clear();
        self.turn_start = 0;
        self.top = None;
        self.zones = vec![(0, self.cfg.chat)];
    }

    /// Esc/quit/signal while busy: answer a pending approval with "no" (unblocks the worker) and show feedback.
    pub fn begin_stop(&mut self) {
        self.give_back();
        if let Some(mut g) = self.goal() {
            g.pause("You stopped it."); // now: the round can still end well before the stop reaches it
        }
        if self.switching.is_some() {
            return self.cancel_switch();
        }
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

    /// The answer at the end, also when the lines about its checks stand below it.
    fn last_answer(&self) -> Option<usize> {
        let i = self.blocks.iter().rposition(|b| matches!(b, Block::Answer(_))).filter(|&i| i >= self.turn_start)?;
        match &self.blocks[i + 1..] {
            [] | [Block::Stage { id: crate::turn::CHECK_STAGE, .. }] => Some(i),
            [Block::Activity(a), ..] if a == crate::turn::OWN_CHECK => Some(i),
            _ => None,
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
        self.note_asked();
        self.join_goal(prompt);
        self.begin_turn(prompt);
    }

    fn begin_turn(&mut self, prompt: &str) {
        self.vm_pages.clear();
        self.fresh_changes = false;
        self.notice = None;
        self.turn_start = self.blocks.len();
        self.current_prompt = prompt.to_string();
        self.busy = true;
        self.busy_t0 = Instant::now();
        self.top = None;
        if let (Some(u), Some(first)) = (&mut self.last_usage, self.first_prompt.take()) {
            u.0 = first;
        }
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
            TurnEvent::Loading(how) => self.first_stage(&how),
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
                if let Some(d) = self.step_diff.take() {
                    self.push(Block::Diff(d));
                }
            }
            TurnEvent::Diff(d) => self.step_diff = Some(d),
            TurnEvent::Attached(p) => self.current_prompt = p,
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
                match self.last_answer().map(|i| &mut self.blocks[i]) {
                    Some(Block::Answer(a)) => a.push_str(&t),
                    _ => self.push(Block::Answer(t)),
                }
            }
            TurnEvent::Usage { prompt_tokens, completion_tokens, secs } => {
                self.last_usage = Some((prompt_tokens, completion_tokens, secs));
                self.first_prompt = self.first_prompt.or(Some(prompt_tokens).filter(|p| *p > 0));
            }
            TurnEvent::Confirm(summary, reply) => {
                self.confirm = Some((summary, reply));
                self.confirm_id += 1;
                self.confirm_t0 = Instant::now();
                self.confirm_scroll = 0;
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
                self.save_packs();
                self.goal_turn_over(Ok(()));
            }
            TurnEvent::Compacted { turns, summary } => {
                self.compact_asked(turns);
                crate::compact::apply(&mut self.history, turns, &summary);
                self.packs_after_cut();
                self.compacted += 1;
                (self.last_usage, self.first_prompt) = (None, None); // the next request counts the shorter chat
                self.meta(format!("Context was getting full: {} earlier turns are now a summary. {}", turns, if self.cfg.chat { "The whole chat stays saved; /memory shows where." } else { "Nothing is written to disk." }));
            }
            TurnEvent::Dropped { results, tokens } => {
                self.close_thinking();
                if let Some(u) = &mut self.last_usage {
                    u.0 = u.0.saturating_sub(tokens as u64); // the next request counts it
                }
                self.meta(crate::turn::dropped(results, tokens));
            }
            TurnEvent::Unfinished(t) => self.history.push(t),
            TurnEvent::Files(s) => {
                self.undo.push(s);
                self.fresh_changes = true;
                if self.undo.len() > MAX_UNDO {
                    self.undo.remove(0);
                }
            }
            TurnEvent::Retract => {
                if let Some(i) = self.last_answer() {
                    self.blocks.remove(i);
                }
            }
            TurnEvent::Note(t) => self.meta(t),
            TurnEvent::Pages(p) => self.vm_pages.extend(p), // and Round::pages
            TurnEvent::Idle => {
                let start = self.turn_start.min(self.blocks.len());
                if self.blocks[start..].iter().any(|b| matches!(b, Block::Stage { state: StageState::Failed, .. })) {
                    self.give_back(); // such as a summary that Qwen could not write
                }
                let stopped = self.blocks[start..].iter().any(|b| matches!(b, Block::Stage { state: StageState::Stopped, .. }));
                self.end_running_stages(if stopped { StageState::Stopped } else { StageState::Done });
                self.busy = false;
                self.rules_changed(); // `/learn try` can have kept one
            }
            TurnEvent::Error(e) => {
                self.close_thinking();
                self.end_running_stages(if e == "stopped" { StageState::Stopped } else { StageState::Failed });
                self.busy = false;
                self.confirm = None;
                self.give_back();
                // a turn that did nothing is not in the history, and packs that came with it are not either
                self.current_prompt.clear();
                self.packs_after_cut();
                self.save_packs();
                self.push(Block::Error(if e == "stopped" { "Stopped.".into() } else { e.clone() }));
                self.goal_turn_over(Err(&e));
            }
        }
    }

    /// `/compact`, `/handoff` and `/model NAME`: busy without a question.
    pub fn start_job(&mut self) {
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
        let name = &self.cfg.engine.name;
        match self.cfg.abliterated && !name.contains("abliterated") {
            _ if self.starting => format!("loading {}", name),
            _ if self.cfg.no_model => "no model".into(),
            true => format!("{} (abliterated)", name),
            false => name.clone(),
        }
    }
}

/// Shared by the tests of all parts of `App`.
#[cfg(test)]
mod testutil {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    pub fn enter(a: &mut App, t: &str) -> Action {
        a.set_input(t.into());
        a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
    }
    pub fn is_error(a: &App) -> bool {
        matches!(a.blocks.last(), Some(Block::Error(_)))
    }
    pub fn app(abliterated: bool, chat: bool, tag: &str) -> App {
        let d = std::env::temp_dir().join(format!("kestrel-zone-{}-{}-{}", tag, abliterated, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let mut a = App::new(Config { abliterated, chat, memory: Some(crate::memory::Memory::open(d)), ..Default::default() });
        a.history = vec![Turn { user: "q".into(), assistant: "from the dark web".into() }; 3];
        a
    }
    pub fn last(a: &App) -> String {
        format!("{:?}", a.blocks.last().unwrap())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_diff_stands_under_its_step() {
        let mut a = App::new(Config::default());
        a.start_turn("q @f");
        a.apply(TurnEvent::Attached("q @f and its text".into()));
        a.apply(TurnEvent::Diff("+x".into()));
        a.apply(TurnEvent::Activity("✎ edit f".into()));
        a.apply(TurnEvent::Activity("$ ls".into()));
        assert!(matches!(&a.blocks[a.turn_start..], [Block::Activity(_), Block::Diff(d), Block::Activity(_)] if d == "+x"), "{:?}", a.blocks);
        assert!(matches!(&a.blocks[a.turn_start - 1], Block::User(t) if t == "q @f"));
        assert_eq!(a.current_prompt, "q @f and its text", "for the history: what Qwen got stays as it was");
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
        a.apply(TurnEvent::Attached("q with an image".into()));
        assert_eq!(a.current_prompt, "q with an image");
        a.apply(TurnEvent::Unfinished(Turn { user: "q".into(), assistant: "(x)".into() }));
        a.apply(TurnEvent::Error("stopped".into()));
        assert_eq!(a.history.last().unwrap().assistant, "(x)", "Qwen knows of it");
        assert!(!a.blocks.iter().any(|b| matches!(b, Block::Stage { state: StageState::Running, .. })), "{:?}", a.blocks);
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
    fn leaving_out_old_output_shows_in_the_count_and_keeps_the_turns() {
        let mut a = App::new(Config { chat: true, ..Default::default() });
        a.history = vec![Turn { user: "q".into(), assistant: "a".into() }];
        a.start_turn("now");
        a.apply(TurnEvent::Usage { prompt_tokens: 50_000, completion_tokens: 1000, secs: 1.0 });
        a.apply(TurnEvent::Dropped { results: 9, tokens: 26_000 });
        assert_eq!((a.context(), a.compacted, a.history.len()), (Some((25_000, 50_000)), 0, 1));
        assert_eq!(a.context_label(), "50% left");
        let lines: Vec<&String> = a.blocks.iter().filter_map(|b| if let Block::Meta(t) = b { Some(t) } else { None }).collect();
        assert!(lines.len() == 1 && lines[0].contains("9 old tool results left out"), "{:?}", lines);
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
    fn a_checked_answer_is_one_text() {
        let shown = |evs: Vec<TurnEvent>| {
            let mut a = App::new(Config { chat: true, ..Default::default() });
            a.start_turn("q");
            a.apply(TurnEvent::Token("draft".into()));
            a.apply(TurnEvent::Stage { id: crate::turn::CHECK_STAGE, label: "checking answer…".into(), state: StageState::Running });
            evs.into_iter().for_each(|e| a.apply(e));
            a.blocks.iter().filter_map(|b| if let Block::Answer(t) = b { Some(t.clone()) } else { None }).collect::<Vec<_>>()
        };
        assert_eq!(shown(vec![TurnEvent::Retract, TurnEvent::Token("right".into())]), ["right"]);
        assert_eq!(shown(vec![TurnEvent::Token(" and more".into())]), ["draft and more"]);
    }

    #[test]
    fn an_answer_goes_also_after_kestrels_own_check() {
        let answers = |a: &App| a.blocks.iter().filter_map(|b| if let Block::Answer(t) = b { Some(t.clone()) } else { None }).collect::<Vec<_>>();
        let mut a = App::new(Config { chat: true, ..Default::default() });
        a.start_turn("q");
        a.apply(TurnEvent::Token("First I look.".into()));
        a.apply(TurnEvent::Activity("write a.py".into()));
        a.apply(TurnEvent::Token("Done.".into()));
        a.apply(TurnEvent::Activity(crate::turn::OWN_CHECK.into()));
        a.apply(TurnEvent::Activity("$ pytest".into()));
        a.apply(TurnEvent::Retract);
        assert_eq!(answers(&a), ["First I look."]);
        a.apply(TurnEvent::Retract); // nothing was written since
        a.apply(TurnEvent::Token("Fixed.".into()));
        assert_eq!(answers(&a), ["First I look.", "Fixed."]);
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
}
