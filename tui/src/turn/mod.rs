//! One conversation turn: route, optionally research (scout VM + gate), then stream the answer.
//! Everything the UI needs is reported as `TurnEvent`s over a channel.

mod blockade;
mod chat;
mod consent;
mod context;
mod edits;
mod first_look;
mod gate;
mod own_check;
mod goal;
mod gui;
mod guard;
mod hooks;
mod laptop;
mod look;
mod notice;
mod old_output;
mod plan;
mod prompt;
mod research;
mod restricted;
mod see;
mod skills;
mod steps;
mod sure;
mod terminal;
mod trial;
#[cfg(test)]
mod testutil;
mod verify;

pub(crate) use consent::confirmed;
pub(crate) use edits::wanted as is_on;
pub use context::{compact_limit, compact_now, dropped, handoff_now};
pub use gui::stop_mcp;
pub use hooks::trust_cli;
pub use laptop::UNFINISHED;
pub(crate) use plan::is_terminal;
pub(crate) use research::footprint;
pub use see::{see_now, See};
pub use trial::{trial, Trial};
pub use sure::COMMAND as SURE;
pub use verify::STAGE as CHECK_STAGE;
#[cfg(test)]
pub use research::answer_inline;

use crate::engine::Model;
use crate::harness::{RouteDecision, Turn};
use crate::memory::Memory;
use crate::think::Think;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Mutex, MutexGuard};

/// The line below an answer whose code kestrel checks by itself.
pub const OWN_CHECK: &str = "code changed: kestrel runs the project's check";

/// What a turn in laptop mode may use. Scheduled tasks run with nobody watching, so they never get Full.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToolScope {
    #[default]
    Full,
    /// Web, and reading files.
    Readonly,
    Web,
    None,
}

/// What a chat held beside the turns in its history. An empty history alone does not make a new chat: the first question
/// may have been edited, and what was read before that can still act, for example through a downloaded file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Past {
    /// Nothing.
    #[default]
    New,
    /// Turns that ran here and were cut off.
    Cut,
    /// It was resumed, so nobody knows.
    Resumed,
}

#[derive(Clone, Default)]
pub struct Config {
    pub abliterated: bool,
    /// Chat mode: straight to Qwen with web tools (search/open/find), no router, no VM.
    pub chat: bool,
    pub restart: bool,
    pub strict_confirm: bool,
    pub dry_route: bool,
    pub plain: bool,
    pub use_minicheck: bool,
    pub check_engine: bool,
    /// Only print the models.
    pub list_models: bool,
    pub profile: Option<String>,
    pub force_net: Option<String>,
    pub prompt: Vec<String>,
    pub port: u16,
    /// The model that runs. Its id, limit and flag for requests are in `model`, `compact_at` and `abliterated`, because
    /// options can change them.
    pub engine: Model,
    /// After a failed switch: `engine` does not run any more, and nothing else does.
    pub no_model: bool,
    /// `model` in API requests.
    pub model: String,
    pub repo_root: PathBuf,
    /// Use `mem()`: only laptop mode may read or write it.
    pub memory: Option<Memory>,
    /// Tokens that start compacting; 0 = compact::COMPACT_AT.
    pub compact_at: usize,
    /// --compact-at; 0 = not given.
    pub asked_compact_at: usize,
    pub think: Think,
    /// project::context, read once per chat: a changed prompt start would make the engine read everything again.
    /// Used in laptop mode only.
    pub project: String,
    /// The skills and packs of the present chat. Use `own_skills()`.
    pub skills: crate::skills::InChat,
    /// Laptop mode only: offer the GUI tools of `computer-use-linux` (mcp.rs).
    pub computer_use: bool,
    /// Is it on in laptop mode? `computer_use` follows the mode, this stays.
    pub gui_in_chat: bool,
    /// Start Qwen with the launcher's low-RAM profile.
    pub low_ram: bool,
    /// --keep: how long the model stays loaded after the last kestrel; Some(None): off. None: as settings.toml says.
    pub keep: Option<Option<std::time::Duration>>,
    /// --tools; laptop mode only.
    pub tools: ToolScope,
    /// Where file tools start, for a scheduled task with its own folder; None: the present folder.
    pub cwd: Option<PathBuf>,
    /// Of the present chat; `App` keeps it right.
    pub past: Past,
    /// `kestrel gui`: a page in the browser instead of the screen.
    pub gui: bool,
    /// Print the address of the page only.
    pub no_open: bool,
    /// `/goal`: the goal of the present chat, also a paused one. While it is active every turn is one of its rounds.
    pub goal: Option<crate::goal::Shared>,
    /// This turn is a `/sure`, and that is its time. Only `sure::turn` sets it.
    pub sure: Option<sure::Clock>,
    /// Use `terminals()`. `App` puts them here; a run without the user's own chat has none.
    pub terminals: Option<crate::agent::Terminals>,
    /// This turn is a run of a test of `/learn try`.
    pub trial: Option<Trial>,
}

impl Config {
    /// The memory, in laptop mode only: nothing from VM research is kept on disk by kestrel.
    pub fn mem(&self) -> Option<&Memory> {
        self.memory.as_ref().filter(|_| self.chat)
    }

    /// The terminals that Qwen may open: in laptop mode with all tools only, never beside the VM or the dark web.
    pub fn terminals(&self) -> Option<&crate::agent::Terminals> {
        self.terminals.as_ref().filter(|_| self.chat && self.tools == ToolScope::Full && self.force_net.is_none() && !self.plain)
    }

    /// Project notes are text from files, so a run that may not read files does not get them either.
    pub fn wants_project(&self) -> bool {
        self.chat && matches!(self.tools, ToolScope::Full | ToolScope::Readonly)
    }

    /// Where skills and packs are, if this session may use them: in laptop mode with all tools only. A run that nobody
    /// watches never has all tools.
    pub fn skills_data(&self) -> Option<&std::path::Path> {
        self.mem().filter(|_| self.tools == ToolScope::Full && self.force_net.is_none()).map(|m| m.folder())
    }

    pub fn own_skills(&self) -> Option<&crate::skills::InChat> {
        self.skills_data().map(|_| &self.skills)
    }

    /// Where failures, tests and rules of `/learn` are, if this session has them: also not in plain mode, where a program
    /// can be the one that asks.
    pub fn learn_data(&self) -> Option<&std::path::Path> {
        self.skills_data().filter(|_| !self.plain && crate::learn::on())
    }

    /// The folder whose own files Qwen must not change.
    fn guarded_data(&self) -> Option<&std::path::Path> {
        self.trial.as_ref().map(|t| t.data.as_path()).or(self.skills_data())
    }

    /// The rules of `/learn` as they are now, for a chat that begins.
    pub fn load_rules(&mut self) {
        self.skills.rules = self.learn_data().map(crate::learn::rules::for_chat).unwrap_or_default();
    }

    /// The project notes, and the skills that are on, as they are now. For a new chat: it has no packs yet.
    pub fn load_project(&mut self) {
        self.skills = self.skills_data().map(crate::skills::InChat::new).unwrap_or_default();
        self.load_rules();
        self.project = if self.wants_project() { crate::project::context(&std::env::current_dir().unwrap_or_default()) } else { String::new() };
    }

    /// Where the file tools start.
    pub(crate) fn work_dir(&self) -> PathBuf {
        self.cwd.clone().or_else(|| std::env::current_dir().ok()).unwrap_or_else(|| "/".into())
    }
}

pub const NO_DARK: &str = "the dark web never runs in laptop mode, only in the VM";
const NO_MODEL: &str = "no model is running. /model NAME starts one, /model lists them";
const NO_GUI: &str = "computer use works in laptop mode only, never with the VM or the dark web; turn it off first";

const NO_GOAL: &str = "a goal runs in laptop mode with all tools only, never with the VM or the dark web";
const NO_SURE: &str = "/sure runs in laptop mode with all tools only, where you can answer its questions; never with the VM, the dark web or in plain mode";
const NO_SCOPE: &str = "limited tools (--tools) are for laptop mode only, never with the VM or the dark web";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StageState {
    Running,
    Done,
    Failed,
    Stopped,
}

/// Address and text of a page, the quotes that the notes took from it, and its title (may be empty). Untrusted text.
pub type Page = (String, String, Vec<String>, String);

#[derive(Debug)]
pub enum TurnEvent {
    Stage { id: &'static str, label: String, state: StageState },
    Log(String),
    /// How far the first model of this kestrel is (`ui/work.rs`).
    Loading(String),
    /// A web tool step in chat mode, e.g. `⌕ search "x"`.
    Activity(String),
    Thinking(String),
    Token(String),
    Usage { prompt_tokens: u64, completion_tokens: u64, secs: f64 },
    Confirm(String, Sender<bool>),
    /// The first `turns` earlier turns were replaced by `summary`.
    Compacted { turns: usize, summary: String },
    /// Old tool output was left out of the chat to make room: so many results, about so many tokens.
    Dropped { results: usize, tokens: usize },
    /// The text just written is wrong and comes again.
    Retract,
    /// A remark of kestrel for the user, not for Qwen.
    Note(String),
    /// Work without an answer (`/compact`, `/handoff`) is over.
    Idle,
    /// The prompt with the files that it names, or with what `/see` saw, for the history.
    Attached(String),
    /// What the research VM has read, after the gate and the user's yes. Only for the panel of `kestrel gui`.
    Pages(Vec<Page>),
    /// What the step reported next has changed in a file.
    Diff(String),
    /// What the laptop tools changed in this turn, for `/diff` and `/undo`.
    Files(crate::undo::Snapshot),
    /// The turn ends without an answer, but steps were done: this goes into the chat, so that Qwen knows of them. An
    /// `Error` follows.
    Unfinished(Turn),
    Finished { route: RouteDecision, answer: String },
    Error(String),
}

/// Run one turn and report everything over `tx`; always ends with `Finished` or `Error`.
pub fn execute_turn(cfg: &Config, prompt: &str, history: &[Turn], cancel: &AtomicBool, tx: &Sender<TurnEvent>) {
    // The mode decides what a turn may touch, not the model: laptop tools without the dark web, or the VM without the laptop.
    let limited = cfg.tools != ToolScope::Full;
    let res = if limited && (!cfg.chat || cfg.force_net.is_some()) {
        Err(NO_SCOPE.into())
    } else if cfg.chat && cfg.force_net.as_deref() == Some("tor") {
        Err(NO_DARK.into())
    // with limited tools it stays off, whatever cfg says
    } else if cfg.computer_use && !limited && !gui::gui_allowed(cfg) {
        Err(NO_GUI.into())
    } else if (limited || !cfg.chat || cfg.plain) && goal::round(cfg).is_some() {
        Err(NO_GOAL.into())
    } else if (limited || !cfg.chat || cfg.plain || goal::round(cfg).is_some()) && sure::is(prompt) {
        Err(NO_SURE.into())
    } else if cfg.no_model {
        Err(NO_MODEL.into())
    } else if sure::is(prompt) {
        sure::turn(cfg, prompt, history, cancel, tx)
    } else if cfg.chat {
        laptop::laptop_turn(cfg, prompt, history, cancel, tx)
    } else {
        crate::agent::lsp::stop(); // it reads the laptop
        research::run(cfg, prompt, history, cancel, tx)
    };
    match res {
        Ok((route, answer)) => {
            let _ = tx.send(TurnEvent::Finished { route, answer });
        }
        Err(e) if e == "stopped" || cancel.load(Ordering::SeqCst) => {
            let _ = tx.send(TurnEvent::Error("stopped".into()));
        }
        Err(e) => {
            let _ = tx.send(TurnEvent::Error(e));
        }
    }
}

fn stage(tx: &Sender<TurnEvent>, id: &'static str, label: impl Into<String>, state: StageState) {
    let _ = tx.send(TurnEvent::Stage { id, label: label.into(), state });
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn deep(cfg: &Config) -> bool {
    cfg.profile.as_deref() == Some("deep")
}

#[cfg(test)]
mod tests {
    use super::testutil::events;
    use super::*;

    #[test]
    fn laptop_mode_with_tor_never_starts() {
        let cfg = Config { chat: true, force_net: Some("tor".into()), port: 1, ..Default::default() };
        let evs = events(&cfg, "q", &[]);
        assert!(matches!(&evs[..], [TurnEvent::Error(e)] if e.contains("dark web")), "{:?}", evs);
    }

    #[test]
    fn without_a_model_every_turn_says_so() {
        for chat in [false, true] {
            let cfg = Config { chat, no_model: true, port: 1, ..Default::default() };
            let evs = events(&cfg, "q", &[]);
            assert!(matches!(&evs[..], [TurnEvent::Error(e)] if e.contains("/model NAME")), "{:?}", evs);
            let (tx, rx) = std::sync::mpsc::channel();
            compact_now(&cfg, &testutil::long_history(5), &AtomicBool::new(false), &tx);
            drop(tx);
            let evs: Vec<TurnEvent> = rx.into_iter().collect();
            assert!(matches!(&evs[..], [TurnEvent::Error(e)] if e.contains("/model NAME")), "{:?}", evs);
        }
    }
}
