//! Qwen router, dossier loader, and synthesis orchestrator.
//! Invokes `bin/cachy-research` only when a quarantined web/dark search VM is actually needed.
//!
//! `route.rs` router, `research.rs` runs `cachy-research`, `dossier.rs` reads what passed the gate, `answer.rs` writes the
//! answer. Here: what they share (chat history, date).

mod answer;
mod dossier;
mod research;
mod route;

pub use answer::synthesize_answer;
pub use dossier::{format_gate_summary, load_dossier_notes, load_page_texts, load_unread, Note, PageText};
pub use research::{delete_job, run_cachy_research, run_footprint, run_research_subcmd, slug, stop_search_vm};
pub use route::{route_prompt, RouteDecision};

pub const MAX_HISTORY_TURNS: usize = 6;

#[derive(Clone, Debug)]
pub struct Turn {
    pub user: String,
    pub assistant: String,
}

/// Asks Qwen: messages, most tokens, temperature, effort.
pub type Chat<'a> = dyn FnMut(&[(String, String)], u64, f64, &str) -> Result<String, String> + 'a;

/// The last turns, shortened to `user` and `assistant` characters. The summary of a compacted chat always comes along,
/// whole.
pub fn recent(history: &[Turn], user: usize, assistant: usize) -> Vec<(String, String)> {
    let start = history.len().saturating_sub(MAX_HISTORY_TURNS);
    let is_summary = |h: &Turn| h.user == crate::compact::MARK;
    history
        .iter()
        .enumerate()
        .filter(|(i, h)| *i >= start || (*i == 0 && is_summary(h)))
        .map(|(_, h)| {
            let (u, a) = crate::compact::said(h);
            (u.chars().take(if is_summary(h) { 12_000 } else { user }).collect(), a.chars().take(assistant).collect())
        })
        .collect()
}

pub fn format_history(history: &[Turn]) -> String {
    if history.is_empty() {
        return String::new();
    }
    recent(history, 400, 600)
        .iter()
        .map(|(u, a)| {
            format!("User: {}\nAssistant: {}", u, a)
        })
        .collect::<Vec<_>>()
        .join("\n---\n")
}

pub fn now_iso_utc() -> String {
    iso_utc(std::time::SystemTime::now())
}

pub fn iso_utc(t: std::time::SystemTime) -> String {
    let secs = t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        y,
        m,
        d,
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}
