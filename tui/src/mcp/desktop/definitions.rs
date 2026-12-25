//! The desktop tools as Qwen gets them: short descriptions, few parameters.

use super::super::tools::{obj, text};
use crate::json::Val;
use std::collections::BTreeMap;

/// One parameter: name, JSON type, description.
type Param = (&'static str, &'static str, &'static str);

const WINDOW: Param = ("window_id", "integer", "Id of the window, from list_windows.");
const TARGET: Param = ("target", "string", "The element's name exactly as get_app_state shows it, for example 3 or button \"3\", or text box #2 if it has no name.");
const NTH: Param = ("nth", "integer", "Only if several elements have this name: which one, from 1.");
const THEN: Param = ("press_after", "string", "A key to press when the text is in, for example Return to submit it.");

/// Description and parameters of a tool, or None for one that kestrel does not know.
pub(in crate::mcp) fn definition(tool: &str) -> Option<(&'static str, Val)> {
    let (about, needed, optional): (_, Vec<Param>, Vec<Param>) = match tool {
        "list_windows" => ("List the open windows with their ids.", vec![], vec![]),
        "focused_window" => ("Tell which window has the keyboard.", vec![], vec![]),
        "get_app_state" => (
            "Read a window: its buttons, fields and text, one per line. Use the names in it as target. Read again, it gives only what changed.",
            vec![WINDOW],
            vec![
                ("find", "string", "Only lines that contain this text; for large windows."),
                ("interactive_only", "boolean", "true: only what can be clicked or filled in."),
                ("offset", "integer", "Skip this many lines, to go on in a long list."),
                ("full", "boolean", "true: all of it again, not only what changed."),
            ],
        ),
        "wait_for" => (
            "Wait until a window shows a text, for example after a page was opened. Returns the lines with it.",
            vec![WINDOW, ("text", "string", "The text to wait for.")],
            vec![("timeout_secs", "integer", "At most this many seconds: 1 to 10, 5 if left out.")],
        ),
        "read_screen_ocr" => (
            "Read a window from a picture of it. Slow, can misread: only for a window whose text get_app_state cannot read. The window must be visible.",
            vec![WINDOW],
            vec![],
        ),
        "wait_for_change" => (
            "Wait until a window looks different and has come to rest, for one whose text get_app_state cannot read. Else use wait_for.",
            vec![WINDOW],
            vec![("timeout_secs", "integer", "At most this many seconds: 1 to 10, 5 if left out.")],
        ),
        "see_window" => (
            "Ask a small vision model about a picture of a window: icons without names, a schematic, a waveform, a drawing. Slow (30 s), can be wrong, and cannot say where something is or which element it is: only if neither get_app_state nor read_screen_ocr tells. The window must be visible.",
            vec![WINDOW, ("question", "string", "What you want to know, as exactly as you can.")],
            vec![("crop", "array", "Only this part, enlarged: [x1, y1, x2, y2] as fractions from 0.0 to 1.0 of width and height, from the top left.")],
        ),
        "click_ocr" => (
            "Click a piece of text that read_screen_ocr found.",
            vec![WINDOW, ("target", "string", "Its number, for example [3], or its exact text in quotes.")],
            vec![NTH],
        ),
        "activate_window" => ("Bring a window to the front.", vec![WINDOW], vec![]),
        "click" => ("Click a button or another element by its name. The result says what was clicked and what changed.", vec![WINDOW, TARGET], vec![NTH]),
        "set_value" => (
            "Replace the whole content of a field. Also picks an entry of a combo box by its name (no click before), and sets a slider or number, a date (YYYY-MM-DD) or a time (HH:MM).",
            vec![WINDOW, TARGET, ("value", "string", "The new content.")],
            vec![NTH, THEN],
        ),
        "perform_action" => (
            "Run another action of an element, if click does not fit.",
            vec![WINDOW, TARGET],
            vec![("action", "string", "Name of the action; without it, the one that stands for a click."), NTH],
        ),
        "type_text" => (
            "Type text into a field of this window: into target, or without it where the focus is.",
            vec![WINDOW, ("text", "string", "The text.")],
            vec![TARGET, NTH, THEN],
        ),
        "press_key" => ("Press a key or a combination in this window.", vec![WINDOW, ("key", "string", "For example Return, Escape, ctrl+t.")], vec![]),
        "scroll" => (
            "Scroll a window, or one element in it.",
            vec![WINDOW, ("direction", "string", "up, down, left or right.")],
            vec![("pages", "integer", "How far: 1 to 10, 1 if left out."), TARGET, NTH],
        ),
        _ => return None,
    };
    let required = needed.iter().map(|p| text(p.0)).collect();
    let props = needed.iter().chain(&optional).map(|(k, t, d)| {
        let mut p = BTreeMap::from([("type".to_string(), text(t)), ("description".to_string(), text(d))]);
        p.extend((*t == "array").then(|| ("items".to_string(), obj([("type", text("number"))]))));
        (k.to_string(), Val::Obj(p))
    }).collect();
    Some((about, obj([("type", text("object")), ("properties", Val::Obj(props)), ("required", Val::Arr(required))])))
}

/// Does the tool have this parameter?
pub(super) fn takes(tool: &str, param: &str) -> bool {
    definition(tool).is_some_and(|d| d.1.get("properties").and_then(|p| p.get(param)).is_some())
}

/// Must it be given?
pub(super) fn needs(tool: &str, param: &str) -> bool {
    definition(tool).is_some_and(|d| d.1.get("required").and_then(Val::as_arr).is_some_and(|r| r.iter().any(|x| x.as_str() == Some(param))))
}
