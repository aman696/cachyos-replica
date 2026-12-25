//! How the engine picks each word. Without KESTREL_SAMPLING kestrel sends only a temperature, and Strata fills in the
//! rest from its table for this model (top_p, top_k and, without thinking, a presence penalty of 1.5).

use std::collections::BTreeSet;
use std::sync::{Mutex, MutexGuard, OnceLock};

/// None: not sent, the engine's own value counts.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sampling {
    pub temperature: f64,
    pub top_p: Option<f64>,
    pub top_k: Option<u64>,
    pub min_p: Option<f64>,
}

impl From<f64> for Sampling {
    fn from(temperature: f64) -> Self {
        Sampling { temperature, ..Sampling::default() }
    }
}

/// kestrel's own temperature for a chat.
const CHAT: f64 = 0.6;

/// The values that Qwen4's makers give, with and without thinking.
fn card(thinking: bool) -> Sampling {
    if thinking {
        Sampling { temperature: 1.0, top_p: Some(0.95), top_k: Some(20), min_p: None }
    } else {
        Sampling { temperature: 0.7, top_p: Some(0.8), top_k: Some(20), min_p: Some(0.0) }
    }
}

/// KESTREL_SAMPLING=card: the makers' values. Anything else: only the temperature.
fn wants_card(set: Option<&str>) -> bool {
    set.is_some_and(|v| v.trim().eq_ignore_ascii_case("card"))
}

fn pick(set: Option<&str>, thinking: bool, refused: bool) -> Sampling {
    match wants_card(set) {
        false => CHAT.into(),
        true if refused => card(thinking).temperature.into(),
        true => card(thinking),
    }
}

/// For a request of the chat to the server on `port`.
pub fn chat_sampling(port: u16, thinking: bool) -> Sampling {
    static SET: OnceLock<Option<String>> = OnceLock::new();
    let set = SET.get_or_init(|| std::env::var("KESTREL_SAMPLING").ok());
    pick(set.as_deref(), thinking, refusing().contains(&port))
}

/// Ports whose server refuses one of these fields; they get only the temperature.
static REFUSING: Mutex<BTreeSet<u16>> = Mutex::new(BTreeSet::new());

fn refusing() -> MutexGuard<'static, BTreeSet<u16>> {
    REFUSING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Was `body` refused for one of its sampling fields? Then the server on `port` does not get them again.
pub(super) fn note_refusal(port: u16, body: &str, answer: &str) -> bool {
    let answer = answer.to_ascii_lowercase();
    let about = ["top_p", "top_k", "min_p"].iter().any(|f| answer.contains(f) && body.contains(&format!("\"{}\":", f)));
    about && refusing().insert(port)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_the_switch_only_the_old_temperature() {
        for set in [None, Some(""), Some("off"), Some("x")] {
            for thinking in [true, false] {
                assert_eq!(pick(set, thinking, false), Sampling { temperature: 0.6, top_p: None, top_k: None, min_p: None }, "{:?}", set);
            }
        }
    }

    #[test]
    fn the_makers_values() {
        assert_eq!(pick(Some("card"), true, false), Sampling { temperature: 1.0, top_p: Some(0.95), top_k: Some(20), min_p: None });
        assert_eq!(pick(Some(" Card "), false, false), Sampling { temperature: 0.7, top_p: Some(0.8), top_k: Some(20), min_p: Some(0.0) });
        assert_eq!(pick(Some("card"), true, true), 1.0.into(), "a server that refuses the others still gets the temperature");
    }

    #[test]
    fn a_refusal_counts_only_for_a_field_that_was_sent() {
        assert!(!note_refusal(1, r#"{"top_k":20}"#, "context too long"));
        assert!(!note_refusal(1, r#"{"temperature":1}"#, "min_p: not supported"));
        assert!(note_refusal(1, r#"{"min_p":0}"#, "Min_p: not supported"));
        assert!(!note_refusal(1, r#"{"min_p":0}"#, "min_p: not supported"), "asked again only once");
    }
}
