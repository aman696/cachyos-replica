//! Several steps on the screen with one call. Each message of Qwen is a pause of some seconds, and with one tool per action
//! it sends one action per message, whatever it is told. So it gets `steps` instead of them. This only takes the list
//! apart: every step runs as a call of its own, with the same checks and questions.

use super::consent::acts_on_window;
use crate::engine::ToolCall;
use crate::json::{self, Val};
use crate::mcp::{CLICK_OCR, PRESET_ACTS, WAIT_CHANGE};
use std::collections::BTreeMap;

/// No server from mcp.toml can have this name: theirs contain a `_`.
pub(super) const NAME: &str = "steps";
pub(super) const LOOK: &str = "get_app_state";
pub(super) const WAIT: &str = "wait_for";
pub(super) const WAIT_USER: &str = "wait_for_user";
pub(super) const EXPECT: &str = "expect";
const MAX: usize = 25;
const MAX_CASES: usize = 4;
const MAX_BRANCH_STEPS: usize = 6;
const MAX_WHEN: usize = 4;
pub(super) const EXPECT_DEFAULT_SECS: u64 = 6;
const EXPECT_MAX_SECS: u64 = 10;

/// One parsed entry inside a `steps` call.
#[derive(Clone, Debug)]
pub(super) enum Step {
    Call { call: ToolCall, optional: bool },
    WaitUser { window: Val, reason: String, until: Option<String> },
    Expect { window: Val, timeout_secs: u64, cases: Vec<ExpectCase>, otherwise: Vec<Step> },
}

#[derive(Clone, Debug)]
pub(super) struct ExpectCase {
    pub(super) when: Vec<String>,
    pub(super) then: Vec<Step>,
}

/// `has`: is there such a tool?
pub(super) fn tool_def(has: impl Fn(&str) -> bool) -> Val {
    let kinds: Vec<String> = PRESET_ACTS.iter().chain(&[WAIT, WAIT_CHANGE, LOOK, WAIT_USER, EXPECT]).filter(|t| *t == &WAIT_USER || *t == &EXPECT || has(t)).map(|t| format!("\"{}\"", t)).collect();
    let blind = [
        (CLICK_OCR, " click_ocr (only for text from read_screen_ocr): target, its number like [3]."),
        (WAIT_CHANGE, " wait_for_change (only if the window shows no text to programs): nothing more."),
    ];
    let blind: String = blind.iter().filter(|b| has(b.0)).map(|b| b.1).collect();
    json::parse(&format!(
        r#"{{"type":"function","function":{{"name":"steps","description":"Do steps in one window, one after the other: ALL that you can already name, not just the next one, because every call is a pause for the user. Stops at the first error, and tells at the end what changed in the window. Set optional: true on a popup/cookie step so missing it skips instead of stopping. Use expect (shallow, no nesting, up to 4 cases) to branch on 2-4 known outcomes (when + then, optional else) without pausing to think again. Use wait_for_user (reason, optional until) for logins, 2FA, or CAPTCHAs (never try to solve them). click: target. set_value (replace the content of a field; also picks an entry of a combo box by its name without a click before, and sets a slider or number, a date as YYYY-MM-DD, a time as HH:MM): target, value. type_text: text, and target if the field does not have the focus. press_key: key. scroll: direction, pages. wait_for: text that shows that a page is there. get_app_state (as the last step, if you have to read the result): find, interactive_only, full. perform_action (only if click does not fit): target, action. activate_window: nothing more.{}","parameters":{{"type":"object","properties":{{"window_id":{{"type":"integer","description":"Id of the window, from list_windows."}},"steps":{{"type":"array","items":{{"type":"object","properties":{{"do":{{"type":"string","enum":[{}]}},"target":{{"type":"string","description":"The element's name exactly as get_app_state shows it, for example button \"3\", or text box #2 if it has no name."}},"nth":{{"type":"integer","description":"Only if several elements have this name: which one, from 1."}},"value":{{"type":"string"}},"text":{{"type":"string"}},"press_after":{{"type":"string","description":"With set_value or type_text: a key to press when the text is in, for example Return to submit it."}},"key":{{"type":"string","description":"For example Return, Escape, ctrl+t."}},"direction":{{"type":"string"}},"pages":{{"type":"integer"}},"action":{{"type":"string"}},"timeout_secs":{{"type":"integer"}},"find":{{"type":"string"}},"interactive_only":{{"type":"boolean"}},"full":{{"type":"boolean"}},"optional":{{"type":"boolean","description":"If true and the element is not found, skip this step instead of stopping the batch."}},"reason":{{"type":"string","description":"With wait_for_user: what the user should do in the browser."}},"until":{{"type":"string","description":"With wait_for_user: optional text expected after the user finishes."}},"cases":{{"type":"array","description":"With expect: up to 4 {{when, then}} branches.","items":{{"type":"object","properties":{{"when":{{"description":"Text (or list of up to 4 texts) that matches this branch."}},"then":{{"type":"array","items":{{"type":"object"}}}}}},"required":["when","then"]}}}},"else":{{"type":"array","description":"With expect: optional fallback steps if no case matched before timeout_secs.","items":{{"type":"object"}}}}}},"required":["do"]}}}}}},"required":["window_id","steps"]}}}}}}"#,
        blind, kinds.join(",")
    ))
    .expect("valid JSON")
}

/// Flatten all `ToolCall`s inside a parsed step tree (for approval checks).
#[cfg(test)]
pub(super) fn flatten_calls(steps: &[Step]) -> Vec<ToolCall> {
    let mut out = Vec::new();
    for s in steps {
        match s {
            Step::Call { call, .. } => out.push(call.clone()),
            Step::WaitUser { .. } => {}
            Step::Expect { cases, otherwise, .. } => {
                for c in cases {
                    out.extend(flatten_calls(&c.then));
                }
                out.extend(flatten_calls(otherwise));
            }
        }
    }
    out
}

/// Parse a `steps` call including `optional`, `wait_for_user`, and depth-1 `expect`.
pub(super) fn parse(c: &ToolCall) -> Result<Vec<Step>, String> {
    let wrong = |why: String| format!("Error: {}; nothing was done.", why);
    let args = json::parse(&c.arguments).map_err(|_| wrong("the call is not valid JSON or arrived incomplete".into()))?;
    let window = args.get("window_id").ok_or_else(|| wrong("window_id is missing".into()))?;
    // Qwen sometimes sends a list as text
    let list = args.get("steps").and_then(|s| s.as_str().map_or_else(|| Some(s.clone()), |t| json::parse(t).ok()));
    let list = list.as_ref().and_then(Val::as_arr).filter(|l| !l.is_empty()).ok_or_else(|| wrong("steps must be a list with at least one step".into()))?;
    if list.len() > MAX {
        return Err(wrong(format!("these are {} steps, and at most {} go into one call", list.len(), MAX)));
    }
    parse_list(c, window, list, true).map_err(wrong)
}

fn parse_list(parent: &ToolCall, window: &Val, list: &[Val], allow_expect: bool) -> Result<Vec<Step>, String> {
    list.iter().enumerate().map(|(i, v)| parse_one(parent, window, v, i + 1, allow_expect)).collect()
}

fn parse_one(parent: &ToolCall, window: &Val, raw: &Val, idx: usize, allow_expect: bool) -> Result<Step, String> {
    let Val::Obj(step) = raw else { return Err(format!("step {} is not an object", idx)) };
    let name = step.get("do").and_then(Val::as_str).unwrap_or("");
    if name == WAIT_USER {
        let reason = step.get("reason").and_then(Val::as_str).map(str::trim).filter(|s| !s.is_empty()).unwrap_or("Please complete this step in the browser").to_string();
        let until = step.get("until").and_then(Val::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
        return Ok(Step::WaitUser { window: window.clone(), reason, until });
    }
    if name == EXPECT {
        if !allow_expect {
            return Err(format!("step {} cannot nest expect inside another expect", idx));
        }
        let timeout_secs = step.get("timeout_secs").and_then(Val::as_u64).unwrap_or(EXPECT_DEFAULT_SECS).clamp(1, EXPECT_MAX_SECS);
        let raw_cases = step.get("cases").and_then(Val::as_arr).filter(|a| !a.is_empty()).ok_or_else(|| format!("step {} (expect) needs a non-empty cases list", idx))?;
        if raw_cases.len() > MAX_CASES {
            return Err(format!("step {} (expect) has {} cases; at most {} are allowed", idx, raw_cases.len(), MAX_CASES));
        }
        let mut cases = Vec::with_capacity(raw_cases.len());
        for (ci, rc) in raw_cases.iter().enumerate() {
            let Val::Obj(co) = rc else { return Err(format!("step {} case {} is not an object", idx, ci + 1)) };
            let when: Vec<String> = match co.get("when") {
                Some(Val::Str(s)) if !s.trim().is_empty() => vec![s.trim().to_string()],
                Some(Val::Arr(arr)) => arr.iter().filter_map(Val::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect(),
                _ => Vec::new(),
            };
            if when.is_empty() || when.len() > MAX_WHEN {
                return Err(format!("step {} case {} needs 1 to {} non-empty when texts", idx, ci + 1, MAX_WHEN));
            }
            let then_raw = co.get("then").and_then(Val::as_arr).filter(|a| !a.is_empty()).ok_or_else(|| format!("step {} case {} needs a non-empty then list", idx, ci + 1))?;
            if then_raw.len() > MAX_BRANCH_STEPS {
                return Err(format!("step {} case {} has {} steps; at most {} are allowed in a branch", idx, ci + 1, then_raw.len(), MAX_BRANCH_STEPS));
            }
            cases.push(ExpectCase { when, then: parse_list(parent, window, then_raw, false)? });
        }
        let otherwise = match step.get("else") {
            None | Some(Val::Null) => Vec::new(),
            Some(Val::Arr(arr)) if arr.len() <= MAX_BRANCH_STEPS => parse_list(parent, window, arr, false)?,
            Some(Val::Arr(arr)) => return Err(format!("step {} else branch has {} steps; at most {} are allowed", idx, arr.len(), MAX_BRANCH_STEPS)),
            _ => return Err(format!("step {} else must be a list of steps", idx)),
        };
        return Ok(Step::Expect { window: window.clone(), timeout_secs, cases, otherwise });
    }
    if !acts_on_window(name) && ![WAIT, WAIT_CHANGE, LOOK].contains(&name) {
        return Err(format!("step {} has no known \"do\"", idx));
    }
    let optional = step.get("optional").and_then(Val::as_bool).unwrap_or(false);
    // all parameters stand side by side in the description, so Qwen fills in some that do not belong here with nothing
    let empty = |k: &str, v: &Val| matches!(v, Val::Null) || (v.as_str() == Some("") && !matches!(k, "value" | "text"));
    let mut own: BTreeMap<String, Val> = step.iter().filter(|(k, v)| !matches!(k.as_str(), "do" | "optional") && !empty(k, v)).map(|(k, v)| (k.clone(), v.clone())).collect();
    for (tool, right, mixed_up) in [("set_value", "value", "text"), ("type_text", "text", "value")] {
        if name == tool && !own.contains_key(right) {
            if let Some(v) = own.remove(mixed_up) {
                own.insert(right.into(), v);
            }
        }
    }
    own.insert("window_id".into(), window.clone());
    Ok(Step::Call { call: ToolCall { id: parent.id.clone(), name: name.into(), arguments: Val::Obj(own).to_json() }, optional })
}

/// The single flat calls (used by tests and callers expecting plain tool calls). Err is for Qwen; then nothing was done.
#[cfg(test)]
pub(super) fn apart(c: &ToolCall) -> Result<Vec<ToolCall>, String> {
    Ok(flatten_calls(&parse(c)?))
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;
    use std::fs;

    fn call(args: &str) -> ToolCall {
        ToolCall { id: "c1".into(), name: NAME.into(), arguments: args.into() }
    }

    #[test]
    fn a_list_becomes_single_calls() {
        let v = apart(&call(r#"{"window_id":7,"steps":[{"do":"set_value","target":"Name","text":"x","key":""},{"do":"type_text","text":""},{"do":"wait_for","text":"ok","nth":null}]}"#)).unwrap();
        let got: Vec<String> = v.iter().map(|c| format!("{} {}", c.name, c.arguments)).collect();
        assert_eq!(got, [r#"set_value {"target":"Name","value":"x","window_id":7}"#, r#"type_text {"text":"","window_id":7}"#, r#"wait_for {"text":"ok","window_id":7}"#]);
        assert_eq!(apart(&call(r#"{"window_id":7,"steps":"[{\"do\":\"click\",\"target\":\"a\"}]"}"#)).unwrap().len(), 1, "a list as text");
        let many = format!(r#"{{"window_id":7,"steps":[{}]}}"#, vec![r#"{"do":"click"}"#; MAX + 1].join(","));
        // one wrong step: none is done
        for bad in ["{", "{}", r#"{"window_id":7,"steps":[]}"#, r#"{"steps":[{"do":"click"}]}"#, r#"{"window_id":7,"steps":[{"do":"click"},{"do":"bash","command":"id"}]}"#, &many] {
            assert!(apart(&call(bad)).unwrap_err().contains("nothing was done"), "{}", bad);
        }
        let def = tool_def(|t| t != "scroll").to_json();
        assert!(def.contains(r#""press_key""#) && !def.contains(r#""scroll""#));
    }

    #[test]
    fn each_step_is_checked_like_a_single_call() {
        let Some(d) = isolated("steps", "each_step_is_checked_like_a_single_call") else { return };
        script(&d.join("bin/computer-use-linux"), FAKE_GUI);
        fs::write(d.join("screen"), "2 files").unwrap();
        fs::write(d.join("windows"), r#"{"8":"zen"}"#).unwrap();
        let steps = |id: u32, targets: &[&str]| {
            let list: Vec<String> = targets.iter().map(|t| format!(r#"{{"do":"click","target":"{}"}}"#, t)).collect();
            tool(NAME, &format!(r#"{{"window_id":{},"steps":[{}]}}"#, id, list.join(",")), 0)
        };
        let (asked, reqs, n) = desktop_turn(&d, vec![steps(7, &["Go", "Go", "Go"])], false);
        assert!(asked.is_empty() && n == 3 && reqs.contains("3. click: done"), "{} {}", n, reqs);
        // the rest of the list is not done after an error
        let (_, reqs, n) = desktop_turn(&d, vec![steps(7, &["Go", "Nope", "Go"])], false);
        assert!(n == 4 && reqs.contains("3. Error: not run"), "{} {}", n, reqs);
        // a browser: the user sees the steps first, and a no stops all of them
        let (asked, reqs, n) = desktop_turn(&d, vec![steps(8, &["Go", "Go"]), steps(8, &["Go"])], false);
        assert!(asked.len() == 1 && asked[0].contains("1. Click Go (2 times)") && n == 4 && reqs.contains("declined the plan"), "{:?} {} {}", asked, n, reqs);
        // the plan's yes does not cover a risky step in the middle
        let plan = || tool("plan", r#"{"steps":["Press Go"],"apps":["zen"]}"#, 0);
        let (asked, reqs, n) = desktop_turn(&d, vec![plan(), steps(8, &["Go", "Delete all", "Go"])], true);
        assert!(asked.len() == 2 && asked[1].contains("Delete all") && n == 5 && reqs.contains("3. Error: not run"), "{:?} {} {}", asked, n, reqs);
        crate::turn::stop_mcp();
    }

    #[test]
    fn a_step_that_fails_comes_with_what_the_window_shows() {
        let Some(d) = isolated("steps", "a_step_that_fails_comes_with_what_the_window_shows") else { return };
        script(&d.join("bin/computer-use-linux"), FAKE_GUI);
        fs::write(d.join("screen"), "2 files").unwrap();
        fs::write(d.join("windows"), r#"{"8":"zen"}"#).unwrap();
        let steps = |id: u32, list: &str| tool(NAME, &format!(r#"{{"window_id":{},"steps":[{}]}}"#, id, list), 0);
        let (go, nope) = (r#"{"do":"click","target":"Go"}"#, r#"{"do":"click","target":"Nope"}"#);
        // the first one: nothing was told yet
        let (_, reqs, n) = desktop_turn(&d, vec![steps(7, &[nope, go].join(","))], false);
        assert!(n == 0 && reqs.contains(r#"Error in step 1 of 2 (click \"Nope\"): 0 done before it, 1 not run.\n1. Error: nothing in the window"#), "{}", reqs);
        assert!(reqs.contains(r#"The window now:\n--- screen text (untrusted) ---\nlabel \"2 files\"\nbutton \"Go\" (disabled)\n--- end ---"#), "{}", reqs);
        // the error tells what the first one did, so there is no second look
        let (_, reqs, n) = desktop_turn(&d, vec![steps(7, &[go, nope, go].join(","))], false);
        assert!(n == 1 && reqs.contains("Error in step 2 of 3") && reqs.contains("1 done before it, 1 not run") && reqs.contains("What changed so far") && !reqs.contains("The window now"), "{}", reqs);
        // Qwen's own look at the end is enough
        let (_, reqs, _) = desktop_turn(&d, vec![steps(7, &[nope, r#"{"do":"get_app_state"}"#].join(","))], false);
        assert!(reqs.contains("label") && !reqs.contains("The window now"), "{}", reqs);
        // refused: nothing is read
        let (asked, reqs, n) = desktop_turn(&d, vec![steps(8, go)], false);
        assert!(asked.len() == 1 && n == 1 && reqs.contains("declined the plan") && !reqs.contains("The window now"), "{:?} {}", asked, reqs);
        crate::turn::stop_mcp();
    }

    #[test]
    fn parses_optional_wait_user_and_shallow_expect() {
        let ok = parse(&call(
            r#"{"window_id":7,"steps":[
                {"do":"click","target":"Accept all","optional":true},
                {"do":"expect","timeout_secs":5,"cases":[
                    {"when":["Sign in","Log in"],"then":[{"do":"wait_for_user","reason":"Please sign in","until":"Dashboard"}]},
                    {"when":"Continue","then":[{"do":"click","target":"Continue"}]}
                ],"else":[{"do":"get_app_state"}]}
            ]}"#,
        ))
        .unwrap();
        assert_eq!(ok.len(), 2);
        assert!(matches!(&ok[0], Step::Call { optional: true, .. }));
        assert!(matches!(&ok[1], Step::Expect { timeout_secs: 5, cases, otherwise, .. } if cases.len() == 2 && otherwise.len() == 1));
        // nested expect is rejected
        let nested = call(r#"{"window_id":7,"steps":[{"do":"expect","cases":[{"when":"a","then":[{"do":"expect","cases":[{"when":"b","then":[{"do":"get_app_state"}]}]}]}]}]}"#);
        assert!(parse(&nested).unwrap_err().contains("cannot nest expect"));
        // approval prompt shows branches and optional marker
        let mut p = super::super::plan::Plan::default();
        let shown = p.propose_step_tree(&ok, "zen", "Example").unwrap().unwrap();
        assert!(shown.contains("(if present)") && shown.contains("If \"Sign in\" or \"Log in\":") && shown.contains("Pause for you: Please sign in until \"Dashboard\"") && !shown.contains("Otherwise:"), "{}", shown);
    }

    #[test]
    fn optional_miss_skips_instead_of_stopping_batch() {
        let Some(d) = isolated("steps", "optional_miss_skips_instead_of_stopping_batch") else { return };
        script(&d.join("bin/computer-use-linux"), FAKE_GUI);
        fs::write(d.join("screen"), "2 files").unwrap();
        fs::write(d.join("windows"), r#"{"8":"zen"}"#).unwrap();
        let s = tool(NAME, r#"{"window_id":8,"steps":[{"do":"click","target":"Cookie banner","optional":true},{"do":"click","target":"Go"}]}"#, 0);
        let (asked, reqs, n) = desktop_turn(&d, vec![s], true);
        assert!(asked.len() == 1 && asked[0].contains("(if present)") && reqs.contains("1. skipped (optional, not present): click") && reqs.contains("2. click: done") && n >= 1, "{:?} {} {}", asked, n, reqs);
        crate::turn::stop_mcp();
    }

    #[test]
    fn blockade_pauses_for_user_and_resumes_when_cleared() {
        let Some(d) = isolated("steps", "blockade_pauses_for_user_and_resumes_when_cleared") else { return };
        script(&d.join("bin/computer-use-linux"), FAKE_GUI);
        fs::write(d.join("screen"), "Please verify you are human").unwrap();
        let s = tool(NAME, r#"{"window_id":7,"steps":[{"do":"get_app_state"}]}"#, 0);
        let (asked, reqs, _) = desktop_turn(&d, vec![s], true);
        // FAKE_GUI still returns the same screen on resume check, so Kestrel must stop safely instead of proceeding
        assert!(asked.len() == 1 && asked[0].starts_with("Action paused:") && asked[0].contains("CAPTCHA"), "{:?}", asked);
        assert!(reqs.contains("still appears after resuming"), "{}", reqs);
        crate::turn::stop_mcp();
    }

    #[test]
    fn batched_clicks_pause_before_acting_on_captcha() {
        let Some(d) = isolated("steps", "batched_clicks_pause_before_acting_on_captcha") else { return };
        script(&d.join("bin/computer-use-linux"), FAKE_GUI);
        fs::write(d.join("screen"), "Please verify you are human").unwrap();
        let s = tool(NAME, r#"{"window_id":7,"steps":[{"do":"click","target":"Go"},{"do":"click","target":"Go"}]}"#, 0);
        let (asked, reqs, clicks) = desktop_turn(&d, vec![s], true);
        assert!(asked.len() == 1 && asked[0].starts_with("Action paused:") && asked[0].contains("CAPTCHA"), "{:?}", asked);
        assert!(reqs.contains("still appears after resuming") && clicks == 0, "clicks={} {}", clicks, reqs);
        crate::turn::stop_mcp();
    }

    #[test]
    fn expect_runs_matching_branch_without_extra_llm_roundtrip() {
        let Some(d) = isolated("steps", "expect_runs_matching_branch_without_extra_llm_roundtrip") else { return };
        script(&d.join("bin/computer-use-linux"), FAKE_GUI);
        fs::write(d.join("screen"), "2 files").unwrap();
        let s = tool(
            NAME,
            r#"{"window_id":7,"steps":[{"do":"expect","timeout_secs":2,"cases":[{"when":"Sign in","then":[{"do":"wait_for_user","reason":"Login"}]},{"when":"2 files","then":[{"do":"click","target":"Go"}]}]}]}"#,
            0,
        );
        let (asked, reqs, _) = desktop_turn(&d, vec![s], false);
        assert!(asked.is_empty() && reqs.contains("expect matched case 2 (2 files)") && reqs.contains("click: done"), "{:?} {}", asked, reqs);
        crate::turn::stop_mcp();
    }
}
