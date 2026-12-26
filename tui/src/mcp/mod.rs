//! Tools from MCP servers (Model Context Protocol): local programs that speak newline-delimited JSON-RPC over stdin and
//! stdout. Servers come from `mcp.toml` in kestrel's data folder; `computer-use-linux` (the desktop's windows) is built
//! in. No network transports. What a server sends is untrusted: sizes are capped and all text is cleaned.

mod config;
mod desktop;
#[cfg(test)]
mod fake_server;
mod screen;
mod server;
mod tools;

use crate::engine::ToolCall;
use crate::json::{self, Val};
use config::{config_path, parse_config, Spec};
use server::{Fail, Server};
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use crate::vision::ScreenOcr;
use desktop::Fault;
pub use desktop::focus::{begin_turn, browser_addrs, ensure_browser_fullscreen, fullscreen_new_browsers, is_browser, launches_browser, raise_kestrel};
pub use desktop::pointer::there as pointer_there;
pub use desktop::{fence, is_unchanged, BRIEF, CLICK_OCR, HINT, RAW_CAP, READ_OCR, SEE, WAIT_CHANGE};
use tools::{clip, obj, result_text, text};

const PRESET: &str = "computer-use-linux";
/// From the README of github.com/agent-sh/computer-use-linux; not tried here with the real program.
const PRESET_ARGS: [&str; 1] = ["mcp"];
pub const PRESET_READS: [&str; 7] = ["list_windows", "focused_window", "get_app_state", "wait_for", READ_OCR, WAIT_CHANGE, SEE];
pub const PRESET_ACTS: [&str; 8] = ["activate_window", "click", CLICK_OCR, "set_value", "perform_action", "type_text", "press_key", "scroll"];
const INDICATOR: &str = "KESTREL_GUI_INDICATOR";
/// Screenshots of the program are not offered to the model, and always off. (`click_ocr` asks it for a tiny one, only for
/// the size of a window as the program counts it.)
const SHOT_ON: &str = "include_screenshot";

/// May this tool change something? Only the preset's reading tools may not; configured servers cannot take their
/// names (see `add_tools`).
pub fn is_mutating(tool_name: &str) -> bool {
    !PRESET_READS.contains(&tool_name)
}

/// A tool of the built-in server for the desktop's windows.
pub fn is_desktop_tool(tool_name: &str) -> bool {
    PRESET_READS.contains(&tool_name) || PRESET_ACTS.contains(&tool_name)
}

#[derive(Clone, Copy)]
struct Limits {
    start: Duration,
    call: Duration,
}

const LIMITS: Limits = Limits { start: Duration::from_secs(10), call: Duration::from_secs(60) };

struct Tool {
    /// As offered to the model, and as the server calls it.
    name: String,
    remote: String,
    server: usize,
    def: Val,
}

pub struct Mcp {
    servers: Vec<Server>,
    tools: Vec<Tool>,
    limits: Limits,
    desk: desktop::Desk,
}

impl Mcp {
    /// Start the servers of the config file and, with `computer_use`, the built-in one. Also returns what went wrong, for
    /// the user; the servers that work are kept.
    pub fn start(computer_use: bool, cancel: &AtomicBool) -> (Mcp, Vec<String>) {
        let mut problems = Vec::new();
        let mut specs = Vec::new();
        if computer_use {
            match on_path(PRESET) {
                Some(p) => specs.push(preset(p.display().to_string())),
                None => problems.push(format!("{} is not installed (not found on PATH): no tools for the desktop's windows", PRESET)),
            }
        }
        if let Some(p) = config_path() {
            match std::fs::read_to_string(&p) {
                Ok(text) => match parse_config(&text) {
                    Ok(v) => specs.extend(v),
                    Err(e) => problems.push(format!("{}: {}; none of its servers was started", p.display(), e)),
                },
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => problems.push(format!("{}: {}", p.display(), e)),
            }
        }
        // looked up once: the tools must stay the same as long as kestrel runs, or the engine reads the whole chat again
        static SCREEN: OnceLock<Option<ScreenOcr>> = OnceLock::new();
        let screen = SCREEN.get_or_init(ScreenOcr::find).clone();
        let (mcp, more) = Mcp::with_screen(specs, LIMITS, screen, cancel);
        problems.extend(more);
        (mcp, problems)
    }

    #[cfg(test)]
    fn with_specs(specs: Vec<Spec>, limits: Limits, cancel: &AtomicBool) -> (Mcp, Vec<String>) {
        Mcp::with_screen(specs, limits, None, cancel)
    }

    /// `screen`: what pictures of windows need; without it those tools are not offered.
    fn with_screen(specs: Vec<Spec>, limits: Limits, screen: Option<ScreenOcr>, cancel: &AtomicBool) -> (Mcp, Vec<String>) {
        let mut mcp = Mcp { servers: Vec::new(), tools: Vec::new(), limits, desk: desktop::Desk::new(screen) };
        let mut problems = Vec::new();
        // all at once: a slow server does not hold up the others
        let started: Vec<_> = std::thread::scope(|sc| {
            let jobs: Vec<_> = specs.iter().map(|s| sc.spawn(move || Server::start(s, limits.start, cancel))).collect();
            jobs.into_iter().map(|j| j.join().unwrap_or_else(|_| Err("internal error".into()))).collect()
        });
        let mut size = 0;
        for (spec, res) in specs.iter().zip(started) {
            let found = match res {
                Ok((server, list)) => {
                    mcp.servers.push(server);
                    mcp.add_tools(spec, &list, &mut size)
                }
                Err(e) => vec![e],
            };
            problems.extend(found.into_iter().map(|p| format!("MCP server {}: {}", spec.name, p)));
        }
        (mcp, problems)
    }

    pub fn tool_defs(&self) -> Vec<Val> {
        self.tools.iter().map(|t| t.def.clone()).collect()
    }

    pub fn is_tool(&self, name: &str) -> bool {
        self.tools.iter().any(|t| t.name == name)
    }

    /// Run one tool call: returns (activity line for the UI, result text for the model). `more`: the next call of the same
    /// message acts on the same window, so the result need not say yet what changed; the last one, or one that fails,
    /// reports for all.
    pub fn run_step(&mut self, call: &ToolCall, more: bool, cancel: &AtomicBool) -> (String, String) {
        // (`brief` and mostly `full` are kestrel's own words, not Qwen's)
        let args = clip(&call.arguments.replace("\"brief\":true,", "").replace("\"full\":true,", ""), 80);
        let label = format!("⚙ {} {}", clip(&call.name, 64), if args == "{}" { "" } else { &args }).trim_end().to_string();
        match self.call(call, more, cancel) {
            Ok(out) => (label, out),
            Err(e) => (format!("{} ✗", label), format!("Error: {}", e)),
        }
    }

    fn call(&mut self, call: &ToolCall, more: bool, cancel: &AtomicBool) -> Result<String, String> {
        let tool = self.tools.iter().find(|t| t.name == call.name).ok_or("unknown tool")?;
        let (server, remote) = (tool.server, tool.remote.clone());
        self.desk.new_call();
        let given = if call.arguments.trim().is_empty() { "{}" } else { &call.arguments };
        let Ok(Val::Obj(args)) = json::parse(given) else {
            return Err("the arguments must be one JSON object".into());
        };
        if self.servers[server].preset {
            return self.desktop_call(server, &remote, &args, more, cancel);
        }
        let res = self.request(server, &remote, Val::Obj(args), cancel).map_err(Fault::text)?;
        let out = result_text(&res);
        if res.get("isError").and_then(Val::as_bool) == Some(true) { Err(out) } else { Ok(out) }
    }

    /// One call to a server, with its own name for the tool.
    fn request(&mut self, server: usize, remote: &str, args: Val, cancel: &AtomicBool) -> Result<Val, Fault> {
        let server = &mut self.servers[server];
        let acts = !server.preset || is_mutating(remote);
        let params = obj([("name", text(remote)), ("arguments", args)]);
        server.request("tools/call", params, Instant::now() + self.limits.call, cancel).map_err(|e| match e {
            // the server may have done it all the same
            Fail::Stopped if acts => Fault::Silent("stopped by user; the action may still have happened".into()),
            Fail::Timeout if acts => Fault::Silent(format!("no answer within {} s; the action may still have happened", self.limits.call.as_secs())),
            Fail::Stopped => Fault::Silent("stopped by user".into()),
            Fail::Timeout => Fault::Silent(format!("no answer within {} s", self.limits.call.as_secs())),
            Fail::Other(e) => Fault::Program(e),
        })
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        // all get the sign to end first, so that the waits overlap
        self.servers.iter_mut().for_each(|s| s.input = None);
    }
}

/// Is the built-in server's program there?
pub fn gui_installed() -> bool {
    on_path(PRESET).is_some()
}

fn preset(command: String) -> Spec {
    let tools = PRESET_READS.iter().chain(&PRESET_ACTS).map(|t| t.to_string()).collect();
    Spec { name: PRESET.into(), command, args: PRESET_ARGS.map(String::from).to_vec(), env: indicator(std::env::var(INDICATOR).ok().as_deref()), tools: Some(tools), preset: true }
}

/// The program marks each action on the screen, which takes time. KESTREL_GUI_INDICATOR=0 turns that off, only for it.
fn indicator(wish: Option<&str>) -> Vec<(String, String)> {
    let off = wish.is_some_and(|w| w.trim() == "0");
    off.then(|| ("COMPUTER_USE_LINUX_INDICATOR".to_string(), "0".to_string())).into_iter().collect()
}

/// Only absolute folders of PATH count: never a program from the working directory.
fn on_path(prog: &str) -> Option<PathBuf> {
    on_path_in(&std::env::var_os("PATH")?, prog)
}

pub(crate) fn on_path_in(path: &std::ffi::OsStr, prog: &str) -> Option<PathBuf> {
    let runs = |p: &Path| p.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
    std::env::split_paths(path).filter(|d| d.is_absolute()).map(|d| d.join(prog)).find(|p| runs(p))
}

#[cfg(test)]
mod tests {
    use super::fake_server::{call, fake, names, spec, start};
    use super::*;

    #[test]
    fn lists_all_pages_with_prefix() {
        let m = fake("ok");
        let want = ["echo", "fail", "slow", "big", "long", "quit", "image", "log", "child", "bad_name", "refuse"].map(|n| format!("fake_{}", n));
        assert_eq!(names(&m), want);
        assert!(m.is_tool("fake_echo") && !m.is_tool("echo"));
        let d = &m.tool_defs()[0];
        assert_eq!(d.get_str("type"), Some("function"));
        let f = d.get("function").unwrap();
        assert_eq!(f.get_str("description"), Some("does echo"));
        assert!(f.get("parameters").unwrap().get("properties").unwrap().get("text").is_some());
    }

    #[test]
    fn calls_and_errors() {
        let mut m = fake("ok");
        let (label, out) = call(&mut m, "fake_echo", r#"{"text":"hi"}"#);
        assert_eq!((label.as_str(), out.as_str()), (r#"⚙ fake_echo {"text":"hi"}"#, "echo hi"));
        assert_eq!(call(&mut m, "fake_bad_name", ""), ("⚙ fake_bad_name".into(), "bad.name {}".into()));
        let (label, out) = call(&mut m, "fake_fail", "{}");
        assert!(label.ends_with('✗') && out == "Error: it broke", "{} {}", label, out);
        assert_eq!(call(&mut m, "fake_refuse", "{}").1, "Error: the server refused: bad params (code -32602)");
        assert!(call(&mut m, "fake_echo", "[1]").1.contains("one JSON object"));
        assert!(call(&mut m, "echo", "{}").1.contains("unknown tool"));
        assert_eq!(call(&mut m, "fake_image", "{}").1, "[image left out: only text is passed on]\ncaption");
        let long = call(&mut m, "fake_long", "{}").1;
        assert!(long.contains("the first 30000 of 40000 characters") && long.chars().count() < 30_100);
        // the answers to the server's own requests
        let log = json::parse(&call(&mut m, "fake_log", "{}").1).unwrap();
        let by_id = |id: Val| log.as_arr().unwrap().iter().find(|r| r.get("id") == Some(&id)).unwrap().clone();
        assert_eq!(by_id(text("s1")).get("result"), Some(&obj([])));
        assert_eq!(by_id(Val::Num(7.0)).get("error").unwrap().get("code"), Some(&Val::Num(-32601.0)));
        assert_eq!(log.as_arr().unwrap()[0].get_str("method"), Some("notifications/initialized"));
    }

    #[test]
    fn preset_offers_only_its_tools() {
        let s = Spec { command: "python3".into(), args: spec("preset").args, ..preset(String::new()) };
        let (mut m, p) = start(vec![s], Duration::from_secs(20));
        // wait_for is made here from get_app_state, and the server is not blamed for not having it, nor read_screen_ocr
        assert_eq!(names(&m), ["list_windows", "click", "type_text", "get_app_state", "wait_for"]);
        assert!(p.len() == 1 && p[0].contains("no tool focused_window") && !p[0].contains("wait_for") && !p[0].contains(READ_OCR), "{:?}", p);
        assert!(!m.tool_defs()[3].to_json().contains("screenshot"));
        for t in ["screenshot", "run_shell", "bash"] {
            assert!(!m.is_tool(t) && call(&mut m, t, "{}").1.contains("unknown tool"));
        }
        let out = call(&mut m, "get_app_state", r#"{"window_id":7,"include_screenshot":true}"#).1;
        assert!(out.contains("no parameter include_screenshot"), "{}", out);
    }

    #[test]
    fn broken_servers_do_not_stop_the_good_one() {
        let named = |n: &str, s: Spec| Spec { name: n.into(), ..s };
        let missing = Spec { command: "/nonexistent/server".into(), ..Spec::default() };
        let specs = vec![named("none", missing), named("dies", spec("die")), named("old", spec("old")), spec("ok")];
        let (mut m, p) = start(specs, Duration::from_secs(20));
        assert_eq!(p.len(), 3, "{:?}", p);
        assert!(p[0].starts_with("MCP server none: cannot start /nonexistent/server"));
        assert!(p[1].contains("exit status: 3") && p[2].contains("unknown MCP version: 1999"), "{:?}", p);
        assert_eq!(call(&mut m, "fake_echo", r#"{"text":"d"}"#).1, "echo d");
    }

    #[test]
    fn only_the_reading_tools_are_harmless() {
        assert!(PRESET_READS.iter().all(|t| !is_mutating(t)));
        assert!(PRESET_ACTS.iter().all(|t| is_mutating(t)));
        for t in ["", "x", "fake_list_windows", "List_windows", "get_app_state2"] {
            assert!(is_mutating(t), "{}", t);
        }
    }

    #[test]
    fn the_indicator_can_be_turned_off() {
        assert_eq!(indicator(Some("0")), [("COMPUTER_USE_LINUX_INDICATOR".to_string(), "0".to_string())]);
        assert!([None, Some(""), Some("1")].iter().all(|w| indicator(*w).is_empty()));
    }

    #[test]
    fn finds_programs_on_path() {
        assert!(on_path("sh").is_some_and(|p| p.is_absolute()));
        assert_eq!(on_path("no-such-program-kestrel"), None);
    }
}
