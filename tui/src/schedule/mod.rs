//! Scheduled tasks: prompts that run by themselves at set times, always read-only. `scripts/kestrel-schedule` runs them
//! from a timer; the screen makes up for missed ones. Both use the same files below `~/.local/share/kestrel`:
//! `schedules.toml` (tasks, written by the user), and in `schedules/`: `state.json`, `inbox.json`, `lock`, `runs/*.md`.
//!
//! - `config.rs`: schedules.toml; `times.rs`: when a task is due, battery; `runs.rs`: state, lock, results; `inbox.rs`: unread results
//! - `tools.rs`: what Qwen can do with schedules in a chat

mod config;
mod inbox;
mod runs;
mod times;
mod tools;

pub use config::{list, load_settings, remove, set_paused};
pub use inbox::{inbox_unread, show_run};
pub use runs::{build_task_prompt, note_new_tasks, record_run, try_lock};
pub use times::{battery_ok, due_tasks, now};
pub use tools::{changes, is_schedule_tool, run, tool_defs};

use crate::turn::ToolScope;
use std::path::{Path, PathBuf};

/// `daily 09:00` and so on.
pub fn when_text(w: &When) -> String {
    config::when_text(w)
}
/// The first scheduled time after `now`; None for a `Once` that is over.
pub fn next_time(w: &When, now: i64) -> Option<i64> {
    times::next_slot(w, now)
}
/// The planned time that a run by hand stands for: the due or missed one, also while it waits after a failure; else now.
pub fn slot_by_hand(root: &Path, task: &Task, now: i64) -> i64 {
    let state = runs::load_state(root);
    let entry = state.get(&task.name).cloned().map(|e| runs::Entry { last_slot: None, ..e });
    times::due_slot(&Task { paused: false, ..task.clone() }, entry.as_ref(), now).unwrap_or(now)
}
/// Local time as `YYYY-MM-DD HH:MM`.
pub fn time_text(t: i64) -> String {
    let (y, mo, d, h, mi, _) = times::local(t);
    format!("{:04}-{:02}-{:02} {:02}:{:02}", y, mo, d, h, mi)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub min_battery: u8,
    pub catch_up_on_start: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { min_battery: 35, catch_up_on_start: true }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notify {
    Always,
    OnChange,
    Never,
}

/// Local time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum When {
    Daily { hour: u8, minute: u8 },
    /// day: 0 = Monday.
    Weekly { day: u8, hour: u8, minute: u8 },
    Interval { hours: u32 },
    Once { year: i32, month: u8, day: u8, hour: u8, minute: u8 },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Task {
    pub name: String,
    pub when: When,
    pub prompt: String,
    /// Never `Full`.
    pub tools: ToolScope,
    /// plain, short or deep.
    pub profile: String,
    pub low_ram: bool,
    pub notify: Notify,
    pub paused: bool,
    /// Folder for the file tools (`readonly` only).
    pub cwd: Option<PathBuf>,
    /// Unix seconds when kestrel added it: earlier times are not "missed". None: written by hand.
    pub created: Option<i64>,
}

/// How a run ended.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Answer(String),
    Failed(String),
    /// WARP is down and the like: counts as a try.
    Deferred(String),
    /// The user wanted Qwen: does not count, and the task may start again at once.
    Yielded,
}

/// What `record_run` did.
#[derive(Clone, Debug, PartialEq)]
pub enum Recorded {
    /// File name in `schedules/runs`.
    Saved(String),
    NoUpdate,
    NotDone,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RunSummary {
    pub file: String,
    pub name: String,
    /// Unix seconds.
    pub time: i64,
}
