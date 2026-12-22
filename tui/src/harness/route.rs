//! The router: asks Qwen where a message goes (direct, web, dark, code) and reads its JSON, or follows `--net`.

use super::{format_history, now_iso_utc, Chat, Turn};
use crate::json;

const ROUTER_SYSTEM: &str = "You are the routing controller for a local AI harness.\n\
Decide how to handle the user's message. Reply with ONE JSON object and nothing else:\n\
{\"route\": \"direct\"|\"web\"|\"dark\"|\"code\", \"profile\": \"plain\"|\"short\"|\"deep\", \"query\": \"<short search query if web/dark>\", \"needs_research\": \"none\"|\"web\"|\"dark\", \"reason\": \"<one short sentence>\"}\n\n\
Rules:\n\
- \"direct\": general knowledge, math, explanation, brainstorming, rewriting, local concepts needing no live search.\n\
- \"web\": needs fresh/recent info, current releases, docs, news, or surface-web verification.\n\
- \"dark\": mentions .onion, Tor, dark web/darknet, not on surface web, whistleblower/SecureDrop directories, censored/blocked resources, or leak-site research.\n\
- \"code\": writing, debugging, or refactoring code/scripts/configs (set needs_research to \"web\" or \"dark\" only if external docs/info are needed first).\n\
- profile: \"plain\" (simple web lookup), \"short\" (normal lookup), \"deep\" (thorough multi-source research).\n\
Never answer the user's question here; only output the routing JSON.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouteDecision {
    pub route: String,
    pub profile: String,
    pub query: String,
    pub needs_research: String,
    pub reason: String,
}

/// The route that `--net` fixes, without asking Qwen.
fn forced_route(prompt: &str, force_net: Option<&str>, profile_override: Option<&str>) -> Option<RouteDecision> {
    if force_net == Some("tor") {
        return Some(RouteDecision {
            route: "dark".into(),
            profile: profile_override.unwrap_or("short").into(),
            query: prompt.chars().take(200).collect(),
            needs_research: "none".into(),
            reason: "forced --force-net tor".into(),
        });
    }
    if force_net == Some("internet") {
        return Some(RouteDecision {
            route: "web".into(),
            profile: profile_override.unwrap_or("short").into(),
            query: prompt.chars().take(200).collect(),
            needs_research: "none".into(),
            reason: "forced --force-net internet".into(),
        });
    }
    if force_net == Some("none") {
        return Some(RouteDecision {
            route: "direct".into(),
            profile: "plain".into(),
            query: String::new(),
            needs_research: "none".into(),
            reason: "forced --force-net none".into(),
        });
    }
    None
}

fn router_messages(prompt: &str, history: &[Turn]) -> Vec<(String, String)> {
    let hist_txt = format_history(history);
    let user_msg = if hist_txt.is_empty() {
        prompt.to_string()
    } else {
        format!(
            "Recent conversation:\n{}\n\nLatest user message:\n{}",
            hist_txt, prompt
        )
    };
    let today = now_iso_utc();
    let date_str = today.get(..10).unwrap_or("unknown");
    let sys_prompt = format!("{}\nToday (UTC): {}.", ROUTER_SYSTEM, date_str);
    vec![
        ("system".into(), sys_prompt),
        ("user".into(), user_msg),
    ]
}

/// Reads the reply of the router; anything missing or unknown falls back to a safe value.
fn parse_decision(raw: &str, prompt: &str, profile_override: Option<&str>) -> RouteDecision {
    let obj = json::parse_first_object(raw);
    let mut route = obj
        .as_ref()
        .and_then(|v| v.get_str("route"))
        .unwrap_or("direct")
        .trim()
        .to_ascii_lowercase();
    if !matches!(route.as_str(), "direct" | "web" | "dark" | "code") {
        route = "direct".into();
    }
    let mut profile = profile_override
        .map(str::to_string)
        .or_else(|| {
            obj.as_ref()
                .and_then(|v| v.get_str("profile"))
                .map(|s| s.trim().to_ascii_lowercase())
        })
        .unwrap_or_else(|| "short".into());
    if !matches!(profile.as_str(), "plain" | "short" | "deep") {
        profile = "short".into();
    }
    if route == "dark" && profile == "plain" {
        profile = "short".into(); // plain has 0 onion queries
    }
    let mut needs_research = obj
        .as_ref()
        .and_then(|v| v.get_str("needs_research"))
        .unwrap_or("none")
        .trim()
        .to_ascii_lowercase();
    if !matches!(needs_research.as_str(), "none" | "web" | "dark") {
        needs_research = "none".into();
    }
    let mut query: String = obj
        .as_ref()
        .and_then(|v| v.get_str("query"))
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(200)
        .collect();
    if matches!(route.as_str(), "web" | "dark") && query.is_empty() {
        query = prompt
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(200)
            .collect();
    }
    let reason: String = obj
        .as_ref()
        .and_then(|v| v.get_str("reason"))
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(160)
        .collect();
    RouteDecision {
        route,
        profile,
        query,
        needs_research,
        reason,
    }
}

pub fn route_prompt(
    prompt: &str,
    force_net: Option<&str>,
    profile_override: Option<&str>,
    history: &[Turn],
    chat: &mut Chat,
) -> Result<RouteDecision, String> {
    if let Some(d) = forced_route(prompt, force_net, profile_override) {
        return Ok(d);
    }
    let msgs = router_messages(prompt, history);
    let raw = chat(&msgs, 220, 0.0, "off")?;
    Ok(parse_decision(&raw, prompt, profile_override))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn router_dark_upgrades_plain_to_short() {
        let mut fake = |_m: &[(String, String)], _mt: u64, _t: f64, _e: &str| {
            Ok(r#"{"route":"dark","profile":"plain","query":"securedrop","reason":"onion"}"#.into())
        };
        let dec = route_prompt("find securedrop", None, None, &[], &mut fake).unwrap();
        assert_eq!(dec.route, "dark");
        assert_eq!(dec.profile, "short");
        assert_eq!(dec.query, "securedrop");
    }

    #[test]
    fn router_bad_json_falls_back_direct() {
        let mut fake = |_m: &[(String, String)], _mt: u64, _t: f64, _e: &str| Ok("garbage".into());
        let dec = route_prompt("hello", None, None, &[], &mut fake).unwrap();
        assert_eq!(dec.route, "direct");
    }

    #[test]
    fn router_injects_utc_date_and_force_net() {
        let mut seen_sys = String::new();
        let mut fake = |m: &[(String, String)], _mt: u64, _t: f64, _e: &str| {
            seen_sys = m[0].1.clone();
            Ok(r#"{"route":"web","profile":"plain","query":"linux kernel","needs_research":"web","reason":"fresh"}"#.into())
        };
        let dec = route_prompt("latest kernel", None, None, &[], &mut fake).unwrap();
        let forced = route_prompt("q", Some("tor"), Some("deep"), &[], &mut fake).unwrap();
        assert_eq!(dec.route, "web");
        assert!(seen_sys.contains("Today (UTC): "));
        assert_eq!(forced.route, "dark");
        assert_eq!(forced.profile, "deep");
    }
}
