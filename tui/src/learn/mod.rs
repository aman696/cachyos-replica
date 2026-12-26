//! `/learn`: short rules for Qwen that come from what went wrong here (after Self-Harness, arXiv 2606.09498). A rule that a
//! model writes for itself and nobody tests mostly makes things worse. So one is kept only if tests of the user pass more
//! often with it, and only with the user's yes.
//!
//! - `failures.rs`: what went wrong, noticed by `turn/notice.rs` and the screen, and how it is grouped
//! - `cases.rs`: the user's tests: a question, copies of files, and a command that checks the result
//! - `rules.rs`: which text can be a rule, and the file with the kept ones
//! - `cycle.rs`: `/learn try`; one run of a test is in `turn/trial.rs`
//!
//! All of it is in `learn/` of kestrel's data folder. Qwen has no tool for it, is asked about like the folder of skills, and
//! `skills::Watch` puts back what it changed all the same.

pub mod cases;
pub mod cycle;
pub mod failures;
pub mod rules;
#[cfg(all(test, unix))]
mod tests;

pub use failures::{Failure, Kind};

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Below kestrel's data folder.
pub const FOLDER: &str = "learn";

pub fn folder(data: &Path) -> PathBuf {
    data.join(FOLDER)
}

/// KESTREL_LEARN=off: nothing is noticed, and no rule goes into a chat.
pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::turn::is_on(std::env::var("KESTREL_LEARN").ok().as_deref()))
}

/// Today in UTC.
fn day() -> String {
    crate::harness::now_iso_utc().chars().take(10).collect()
}

/// `/learn …`: what follows it.
pub fn command(text: &str) -> Option<&str> {
    let rest = text.trim().strip_prefix('/')?;
    let (cmd, arg) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    cmd.eq_ignore_ascii_case("learn").then_some(arg.trim())
}
