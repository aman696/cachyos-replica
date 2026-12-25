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
const MAX: usize = 25;

/// `has`: is there such a tool?
pub(super) fn tool_def(has: impl Fn(&str) -> bool) -> Val {
    let kinds: Vec<String> = PRESET_ACTS.iter().chain(&[WAIT, WAIT_CHANGE, LOOK]).filter(|t| has(t)).map(|t| format!("\"{}\"", t)).collect();
    let blind = [
        (CLICK_OCR, " click_ocr (only for text from read_screen_ocr): target, its number like [3]."),
        (WAIT_CHANGE, " wait_for_change (only if the window shows no text to programs): nothing more."),
    ];
    let blind: String = blind.iter().filter(|b| has(b.0)).map(|b| b.1).collect();
    json::parse(&format!(
        r#"{{"type":"function","function":{{"name":"steps","description":"Do steps in one window, one after the other: ALL that you can already name, not just the next one, because every call is a pause for the user. Stops at the first error, and tells at the end what changed in the window. click: target. set_value (replace the content of a field; also picks an entry of a combo box by its name without a click before, and sets a slider or number, a date as YYYY-MM-DD, a time as HH:MM): target, value. type_text: text, and target if the field does not have the focus. press_key: key. scroll: direction, pages. wait_for: text that shows that a page is there. get_app_state (as the last step, if you have to read the result): find, interactive_only, full. perform_action (only if click does not fit): target, action. activate_window: nothing more.{}","parameters":{{"type":"object","properties":{{"window_id":{{"type":"integer","description":"Id of the window, from list_windows."}},"steps":{{"type":"array","items":{{"type":"object","properties":{{"do":{{"type":"string","enum":[{}]}},"target":{{"type":"string","description":"The element's name exactly as get_app_state shows it, for example button \"3\", or text box #2 if it has no name."}},"nth":{{"type":"integer","description":"Only if several elements have this name: which one, from 1."}},"value":{{"type":"string"}},"text":{{"type":"string"}},"press_after":{{"type":"string","description":"With set_value or type_text: a key to press when the text is in, for example Return to submit it."}},"key":{{"type":"string","description":"For example Return, Escape, ctrl+t."}},"direction":{{"type":"string"}},"pages":{{"type":"integer"}},"action":{{"type":"string"}},"timeout_secs":{{"type":"integer"}},"find":{{"type":"string"}},"interactive_only":{{"type":"boolean"}},"full":{{"type":"boolean"}}}},"required":["do"]}}}}}},"required":["window_id","steps"]}}}}}}"#,
        blind, kinds.join(",")
    ))
    .expect("valid JSON")
}

/// The single calls. Err is for Qwen; then nothing was done.
pub(super) fn apart(c: &ToolCall) -> Result<Vec<ToolCall>, String> {
    let wrong = |why: String| format!("Error: {}; nothing was done.", why);
    let args = json::parse(&c.arguments).map_err(|_| wrong("the call is not valid JSON or arrived incomplete".into()))?;
    let window = args.get("window_id").ok_or_else(|| wrong("window_id is missing".into()))?;
    // Qwen sometimes sends a list as text
    let list = args.get("steps").and_then(|s| s.as_str().map_or_else(|| Some(s.clone()), |t| json::parse(t).ok()));
    let list = list.as_ref().and_then(Val::as_arr).filter(|l| !l.is_empty()).ok_or_else(|| wrong("steps must be a list with at least one step".into()))?;
    if list.len() > MAX {
        return Err(wrong(format!("these are {} steps, and at most {} go into one call", list.len(), MAX)));
    }
    let one = |(i, step): (usize, &Val)| {
        let Val::Obj(step) = step else { return Err(wrong(format!("step {} is not an object", i + 1))) };
        let name = step.get("do").and_then(Val::as_str).unwrap_or("");
        if !acts_on_window(name) && ![WAIT, WAIT_CHANGE, LOOK].contains(&name) {
            return Err(wrong(format!("step {} has no known \"do\"", i + 1)));
        }
        // all parameters stand side by side in the description, so Qwen fills in some that do not belong here with nothing
        let empty = |k: &str, v: &Val| matches!(v, Val::Null) || (v.as_str() == Some("") && !matches!(k, "value" | "text"));
        let mut own: BTreeMap<String, Val> = step.iter().filter(|(k, v)| *k != "do" && !empty(k, v)).map(|(k, v)| (k.clone(), v.clone())).collect();
        for (tool, right, mixed_up) in [("set_value", "value", "text"), ("type_text", "text", "value")] {
            if name == tool && !own.contains_key(right) {
                if let Some(v) = own.remove(mixed_up) {
                    own.insert(right.into(), v);
                }
            }
        }
        own.insert("window_id".into(), window.clone());
        Ok(ToolCall { id: c.id.clone(), name: name.into(), arguments: Val::Obj(own).to_json() })
    };
    list.iter().enumerate().map(one).collect()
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
}
