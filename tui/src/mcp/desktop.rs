//! The tools of `computer-use-linux` as Qwen gets them: few parameters, and elements by name instead of by number. Right
//! before an action the window is read again and the name is looked up in that reading; the program itself refuses the
//! action if the reading is no longer the newest. Afterwards Qwen is told what changed in the window.

use super::screen::{changes, items, listing, pick, Item};
use super::tools::{clip, obj, result_text, text};
use super::{Mcp, SHOT_ON};
use crate::json::{self, Val};
use crate::sanitize;
use std::collections::BTreeMap;
use std::path::{Component, Path};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// Time for a window to show the effect of an action.
const SETTLE: Duration = Duration::from_millis(250);
/// Elements of a window that are read; web pages have thousands.
const NODES: f64 = 6000.0;
const FILE_CAP: u64 = 4 * 1024 * 1024;

/// What is kept from the last calls.
#[derive(Default)]
pub(super) struct Desk {
    /// Window id -> program and title.
    windows: BTreeMap<u64, (String, String)>,
    /// The last window that was read, and what was in it.
    last: Option<(u64, Vec<Item>)>,
    /// All text the last call read from the screen, as it came.
    pub(super) raw: String,
}

struct Reading {
    items: Vec<Item>,
    snapshot: Val,
}

/// Description and parameters of a tool, or None for one that kestrel does not know.
pub(super) fn definition(tool: &str) -> Option<(&'static str, Val)> {
    const WINDOW: (&str, &str, &str) = ("window_id", "integer", "Id of the window, from list_windows.");
    const TARGET: (&str, &str, &str) =
        ("target", "string", "The element's name exactly as get_app_state shows it, for example 3 or button \"3\", or text box #2 if it has no name.");
    const NTH: (&str, &str, &str) = ("nth", "integer", "Only if several elements have this name: which one, from 1.");
    let (about, needed, optional): (_, Vec<_>, Vec<_>) = match tool {
        "list_windows" => ("List the open windows with their ids.", vec![], vec![]),
        "focused_window" => ("Tell which window has the keyboard.", vec![], vec![]),
        "get_app_state" => (
            "Read a window: its buttons, fields and text, one per line. Use the names in it as target.",
            vec![WINDOW],
            vec![("find", "string", "Only lines that contain this text; for large windows.")],
        ),
        "activate_window" => ("Bring a window to the front.", vec![WINDOW], vec![]),
        "click" => ("Click a button or another element by its name. The result says what was clicked and what changed.", vec![WINDOW, TARGET], vec![NTH]),
        "set_value" => ("Replace the whole content of a text field, or set a slider.", vec![WINDOW, TARGET, ("value", "string", "The new content.")], vec![NTH]),
        "perform_action" => (
            "Run another action of an element, if click does not fit.",
            vec![WINDOW, TARGET],
            vec![("action", "string", "Name of the action; without it, the element's first one."), NTH],
        ),
        "type_text" => ("Type text with the keyboard into the field that has the focus in this window.", vec![WINDOW, ("text", "string", "The text.")], vec![]),
        "press_key" => ("Press a key or a combination in this window.", vec![WINDOW, ("key", "string", "For example Return, Escape, ctrl+t.")], vec![]),
        _ => return None,
    };
    let required = needed.iter().map(|p| text(p.0)).collect();
    let props = needed.iter().chain(&optional).map(|(k, t, d)| (k.to_string(), obj([("type", text(t)), ("description", text(d))]))).collect();
    Some((about, obj([("type", text("object")), ("properties", Val::Obj(props)), ("required", Val::Arr(required))])))
}

impl Mcp {
    /// All text that the last call read from the screen, also what was left out of its result.
    pub fn screen_text(&self) -> &str {
        &self.desk.raw
    }

    /// Program and title of the window a call is about, if known.
    pub fn window_of(&self, args: &str) -> Option<String> {
        self.known_window(args).map(|(app, title)| format!("{} \"{}\"", app, title))
    }

    /// The program alone.
    pub fn app_of(&self, args: &str) -> Option<&str> {
        self.known_window(args).map(|w| w.0.as_str())
    }

    /// Ask again which windows there are: the id of a closed window can come back for another program.
    pub fn refresh_windows(&mut self, cancel: &AtomicBool) {
        let Some(server) = self.servers.iter().position(|s| s.preset) else { return };
        if let Ok(res) = self.request(server, "list_windows", obj([]), cancel) {
            self.learn_windows(&raw_text(&res));
        }
    }

    fn known_window(&self, args: &str) -> Option<&(String, String)> {
        let id = json::parse(args).ok()?.get("window_id").and_then(window_id)?;
        self.desk.windows.get(&id)
    }

    pub(super) fn desktop_call(&mut self, server: usize, tool: &str, args: &BTreeMap<String, Val>, cancel: &AtomicBool) -> Result<String, String> {
        if let Some(k) = args.keys().find(|k| definition(tool).is_none_or(|d| d.1.get("properties").and_then(|p| p.get(k)).is_none())) {
            return Err(format!("{} has no parameter {}; nothing was done", tool, clip(k, 40)));
        }
        if matches!(tool, "list_windows" | "focused_window") {
            let res = self.request(server, tool, obj([]), cancel)?;
            let out = result_text(&res);
            self.desk.raw = out.clone();
            self.learn_windows(&raw_text(&res));
            return if failed(&res) { Err(out) } else { Ok(out) };
        }
        let id = args.get("window_id").and_then(window_id).ok_or("window_id is missing: take it from list_windows")?;
        let word = |k: &str| args.get(k).map(|v| v.as_str().map_or_else(|| v.to_json(), str::to_string));
        if tool == "get_app_state" {
            let now = self.read_window(server, id, cancel)?;
            let out = listing(&now.items, &word("find").unwrap_or_default());
            self.desk.last = Some((id, now.items));
            return Ok(out);
        }
        let mut send = BTreeMap::from([("window_id".to_string(), Val::Num(id as f64))]);
        for k in ["value", "action", "text", "key"] {
            match word(k) {
                Some(v) => drop(send.insert(k.into(), Val::Str(v))),
                None if k != "action" && definition(tool).is_some_and(|d| d.1.get("required").and_then(Val::as_arr).is_some_and(|r| r.contains(&text(k)))) => {
                    return Err(format!("{} is missing; nothing was done", k));
                }
                None => {}
            }
        }
        let mut done = format!("{}: done.", tool);
        let mut remote = tool;
        if matches!(tool, "click" | "set_value" | "perform_action") {
            let target = word("target").ok_or("target is missing: the name of the element as get_app_state shows it")?;
            let nth = args.get("nth").filter(|v| !matches!(v, Val::Null)).map(|v| v.as_u64().ok_or("nth must be a whole number from 1")).transpose()?;
            let now = self.read_window(server, id, cancel)?;
            let item = pick(&now.items, &target, nth, tool == "set_value")?;
            done = format!("{}: done on {}.", tool, item.title());
            if tool == "click" && item.editable {
                remote = "perform_action"; // a click into a field would need the mouse; its own action gives it the focus
            }
            send.insert("element_index".into(), Val::Num(item.index as f64));
            send.insert("snapshot_id".into(), now.snapshot);
            self.desk.last = Some((id, now.items));
        }
        let res = self.request(server, remote, Val::Obj(send), cancel)?;
        let raw = raw_text(&res);
        let said = json::parse(&raw).ok();
        if failed(&res) || said.as_ref().and_then(|v| v.get("ok")).and_then(Val::as_bool) == Some(false) {
            return Err(said.and_then(|v| v.get_str("message").map(|m| clip(m, 600))).unwrap_or_else(|| result_text(&res)));
        }
        std::thread::sleep(SETTLE);
        let before = self.desk.last.take().filter(|l| l.0 == id);
        let seen = match self.read_window(server, id, cancel) {
            Ok(now) => {
                let seen = match &before {
                    Some((_, old)) => changes(old, &now.items),
                    None => "Read the window with get_app_state to see the effect.".into(),
                };
                self.desk.last = Some((id, now.items));
                seen
            }
            // for example a click that closed the window
            Err(e) => format!("The window could not be read afterwards ({}).", clip(&e, 200)),
        };
        Ok(format!("{}\n{}", done, seen))
    }

    fn read_window(&mut self, server: usize, id: u64, cancel: &AtomicBool) -> Result<Reading, String> {
        let args = obj([("window_id", Val::Num(id as f64)), (SHOT_ON, Val::Bool(false)), ("max_nodes", Val::Num(NODES))]);
        let res = self.request(server, "get_app_state", args, cancel)?;
        let raw = raw_text(&res);
        self.desk.raw.push_str(&raw);
        let state = json::parse(&raw).ok().filter(|_| !failed(&res)).ok_or_else(|| result_text(&res))?;
        if let Some(w) = state.get("window_context") {
            self.learn_window(id, w);
        }
        // a large tree is in a file of the program's own folder
        let file = state.get("accessibility_tree_spill").and_then(|s| s.get_str("path")).map(read_spill).transpose()?;
        self.desk.raw.push_str(file.as_deref().unwrap_or(""));
        let file = file.map(|f| json::parse(&f)).transpose()?;
        let tree = file.as_ref().or(state.get("accessibility_tree")).and_then(Val::as_arr).ok_or_else(|| {
            let why = ["accessibility_error", "window_error"].iter().find_map(|k| state.get_str(k)).unwrap_or("it offers no text to programs");
            format!("the window could not be read: {}", clip(why, 300))
        })?;
        Ok(Reading { items: items(tree), snapshot: state.get("snapshot_id").cloned().unwrap_or(Val::Null) })
    }

    fn learn_windows(&mut self, raw: &str) {
        let Ok(v) = json::parse(raw) else { return };
        let Some(all) = v.get("windows").and_then(Val::as_arr) else { return };
        self.desk.windows.clear();
        for w in all {
            if let Some(id) = w.get("window_id").and_then(Val::as_u64) {
                self.learn_window(id, w);
            }
        }
    }

    fn learn_window(&mut self, id: u64, w: &Val) {
        let part = |k: &str| clip(w.get_str(k).unwrap_or(""), 80);
        self.desk.windows.insert(id, (part("app_id"), part("title")));
    }
}

/// Models sometimes send the number as text.
fn window_id(v: &Val) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str()?.trim().parse().ok())
}

fn failed(res: &Val) -> bool {
    res.get("isError").and_then(Val::as_bool) == Some(true)
}

fn raw_text(res: &Val) -> String {
    let parts = res.get("content").and_then(Val::as_arr).unwrap_or(&[]);
    parts.iter().filter_map(|c| c.get_str("text")).collect::<Vec<_>>().join("\n")
}

/// Only a plain file below the program's folder in XDG_RUNTIME_DIR.
fn read_spill(path: &str) -> Result<String, String> {
    let p = Path::new(path);
    let own = std::env::var_os("XDG_RUNTIME_DIR").is_some_and(|d| !d.is_empty() && p.starts_with(Path::new(&d).join("computer-use-linux")));
    let plain = p.components().all(|c| c != Component::ParentDir) && p.symlink_metadata().is_ok_and(|m| m.is_file() && m.len() <= FILE_CAP);
    if !(own && plain) {
        return Err(format!("the window's text is in a file that kestrel does not read: {}", clip(&sanitize::clean(path), 200)));
    }
    std::fs::read_to_string(p).map_err(|e| format!("the window's text could not be read: {}", e))
}

#[cfg(test)]
mod tests {
    use super::super::fake_server::{call, spec, start};
    use super::super::{preset, Spec};
    use super::*;

    fn calc() -> Mcp {
        let s = Spec { command: "python3".into(), args: spec("preset").args, ..preset(String::new()) };
        start(vec![s], Duration::from_secs(20)).0
    }

    #[test]
    fn clicks_go_by_name_although_the_numbers_move() {
        let mut m = calc();
        assert_eq!(call(&mut m, "get_app_state", r#"{"window_id":7}"#).1, "text box #1: \"\"\nbutton \"1\"\nbutton \"2\"\nbutton \"3\"\nbutton \"4\"\nbutton \"dead\"");
        // the fake gives every element another number after each click
        for (i, k) in ["1", "2", "3", "4"].iter().enumerate() {
            let (label, out) = call(&mut m, "click", &format!(r#"{{"window_id":7,"target":"{}"}}"#, k));
            assert!(out.starts_with(&format!("click: done on button \"{}\".", k)) && out.contains(&format!("text box #1: \"{}\"", &"1234"[..=i])), "{}", out);
            assert!(label.contains(&format!("\"target\":\"{}\"", k)) && !out.contains("index"), "{}", label);
        }
        assert_eq!(m.window_of(r#"{"window_id":7}"#), Some("org.calc \"Calc\"".into()));
        assert!(m.screen_text().contains("org.calc") && m.window_of(r#"{"window_id":8}"#).is_none());
        // typing reports its effect too
        assert!(call(&mut m, "type_text", r#"{"window_id":7,"text":"56"}"#).1.contains("text box #1: \"123456\""));
    }

    #[test]
    fn nothing_happens_without_a_clear_target() {
        let mut m = calc();
        for (tool, args, why) in [
            ("click", r#"{"window_id":7,"target":"9"}"#, "nothing in the window is named 9"),
            ("click", r#"{"window_id":7}"#, "target is missing"),
            ("click", r#"{"target":"1"}"#, "window_id is missing"),
            ("click", r#"{"window_id":7,"element_index":3}"#, "no parameter element_index"),
            ("click", r#"{"window_id":7,"target":"1","nth":"x"}"#, "nth must be"),
            ("type_text", r#"{"window_id":7}"#, "text is missing"),
            ("click", r#"{"window_id":7,"target":"dead"}"#, "Input was not sent"),
        ] {
            let out = call(&mut m, tool, args).1;
            assert!(out.starts_with("Error: ") && out.contains(why), "{}", out);
        }
        assert!(call(&mut m, "get_app_state", r#"{"window_id":7}"#).1.starts_with("text box #1: \"\"\n"));
    }

    #[test]
    fn only_the_programs_own_files_are_read() {
        for p in ["/etc/passwd", "/run/user/1000/computer-use-linux/../secret", "computer-use-linux/x", ""] {
            assert!(read_spill(p).is_err(), "{}", p);
        }
    }

    #[test]
    #[ignore = "opens gnome-calculator on the desktop; needs computer-use-linux"]
    fn live_calculator() {
        let mut app = std::process::Command::new("gnome-calculator").spawn().unwrap();
        std::thread::sleep(Duration::from_secs(3));
        let mut m = Mcp::with_specs(vec![preset("computer-use-linux".into())], super::super::LIMITS, &AtomicBool::new(false)).0;
        let list = json::parse(&call(&mut m, "list_windows", "{}").1).unwrap();
        let mine = |w: &&Val| w.get("pid").and_then(Val::as_u64) == Some(app.id() as u64);
        let id = list.get("windows").and_then(Val::as_arr).unwrap().iter().find(mine).unwrap().get("window_id").unwrap().as_u64().unwrap();
        let (mut size, mut ok) = (0, Vec::new());
        for (keys, want) in [("1 2 × 3 4 =", "408"), ("C 5 6 + 7 =", "63"), ("C 9 0 − 1 =", "89")] {
            size = size.max(call(&mut m, "get_app_state", &format!(r#"{{"window_id":{}}}"#, id)).1.len());
            let last = keys.split(' ').map(|k| call(&mut m, "click", &format!(r#"{{"window_id":{},"target":"{}"}}"#, id, k)).1).last().unwrap();
            ok.push((last.contains(&format!(": \"{}\"", want)), last));
        }
        drop(m);
        let _ = app.kill();
        let _ = app.wait();
        println!("window list: {} characters; {:?}", size, ok);
        assert!(ok.iter().all(|x| x.0), "{:?}", ok);
    }

    #[test]
    fn a_reused_window_id_belongs_to_its_new_program() {
        let mut m = calc();
        m.learn_windows(r#"{"windows":[{"window_id":7,"app_id":"org.calc"},{"window_id":8,"app_id":"zen"}]}"#);
        m.learn_windows(r#"{"windows":[{"window_id":7,"app_id":"foot"}]}"#);
        assert_eq!((m.app_of(r#"{"window_id":7}"#), m.app_of(r#"{"window_id":"8"}"#)), (Some("foot"), None));
        m.learn_windows("no list");
        assert_eq!(m.app_of(r#"{"window_id":"7"}"#), Some("foot"));
    }

    #[test]
    fn definitions_are_small() {
        for t in super::super::PRESET_READS.iter().chain(&super::super::PRESET_ACTS) {
            let d = definition(t).unwrap();
            assert!(d.1.to_json().len() < 800 && !d.1.to_json().contains("screenshot"), "{}", t);
        }
        assert!(definition("run_shell").is_none());
    }
}
