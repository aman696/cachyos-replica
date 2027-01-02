//! Detects human-only web gates (CAPTCHA / anti-bot / 2FA verification) so computer use stops acting immediately,
//! hands control back to the user in the visible browser window, and checks that the gate actually cleared on resume.
//! Kestrel never attempts to click, solve, or bypass any gate.

use crate::sanitize;

/// Known anti-bot / CAPTCHA / 2FA gate phrases. Intentionally specific (multi-word or brand-specific) so ordinary
/// articles, code editors, or search snippets mentioning "captcha" or "security" do not trigger false pauses.
const ANTI_BOT: [&str; 13] = [
    "verify you are human",
    "verify that you are human",
    "are you a robot",
    "i'm not a robot",
    "im not a robot",
    "recaptcha",
    "hcaptcha",
    "cloudflare turnstile",
    "cf-turnstile",
    "checking your browser before accessing",
    "complete the captcha",
    "enter the characters you see",
    "slide to verify",
];

const TWO_FACTOR: [&str; 6] = [
    "two-factor authentication",
    "two-step verification",
    "enter verification code",
    "enter the verification code",
    "enter the 6-digit code",
    "one-time password",
];

/// Returns a short human-readable reason when screen text shows a human-only gate.
pub(super) fn detect(text: &str) -> Option<&'static str> {
    let low = sanitize::clean(text).to_lowercase();
    if ANTI_BOT.iter().any(|p| low.contains(p)) {
        return Some("CAPTCHA / anti-bot check");
    }
    if TWO_FACTOR.iter().any(|p| low.contains(p)) {
        return Some("two-factor / verification code");
    }
    None
}

/// Prompt shown via `TurnEvent::Confirm` when pausing for the user to complete a gate directly in the browser.
pub(super) fn handoff_prompt(reason: &str, window: Option<&str>, until: Option<&str>) -> String {
    let where_txt = window.filter(|w| !w.trim().is_empty()).map_or(String::from("the browser window"), |w| format!("\"{}\"", sanitize::clean(w)));
    let next_txt = until.filter(|u| !u.trim().is_empty()).map_or(String::new(), |u| format!(" (waiting for \"{}\")", sanitize::clean(u)));
    format!(
        "Action paused: {} detected in {}{}.\nComplete it yourself in the browser, then click Allow once (or say \"done\" / \"yes\") to resume. Deny stops this task.",
        reason, where_txt, next_txt
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_human_gates_without_false_positives() {
        assert_eq!(detect("Please verify you are human to continue"), Some("CAPTCHA / anti-bot check"));
        assert_eq!(detect("frame \"reCAPTCHA\""), Some("CAPTCHA / anti-bot check"));
        assert_eq!(detect("I'm not a robot checkbox"), Some("CAPTCHA / anti-bot check"));
        assert_eq!(detect("Enter the verification code sent to your phone"), Some("two-factor / verification code"));
        assert_eq!(detect("Two-factor authentication required"), Some("two-factor / verification code"));
        assert_eq!(detect("Normal search results page with articles"), None);
        assert_eq!(detect("Documentation about captcha design"), None);
    }

    #[test]
    fn formats_clear_handoff_prompt() {
        let p = handoff_prompt("CAPTCHA / anti-bot check", Some("Example - Zen"), Some("Dashboard"));
        assert!(p.starts_with("Action paused:") && p.contains("CAPTCHA") && p.contains("Dashboard") && p.contains("\"done\""));
    }
}
