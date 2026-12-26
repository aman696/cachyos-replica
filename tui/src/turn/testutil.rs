//! For the tests of all parts of a turn: replies of a fake engine, whole turns, and a fake computer-use server.

use super::{execute_turn, Config, TurnEvent};
use crate::engine::testutil::{mock_server_log, sse_delta};
use crate::harness::Turn;
use crate::{engine, json};
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;

pub(super) const SUMMARY: &str = "Goal: build the rover. Exact details: the motor pin is 17.";
pub(super) const DIRECT: &str = r#"{"route":"direct","profile":"plain","query":"","needs_research":"none","reason":""}"#;

pub(super) fn tc_sse(id: &str, name: &str, args: &str) -> String {
    format!(
        "data: {{\"choices\":[{{\"delta\":{{\"tool_calls\":[{{\"index\":0,\"id\":\"{}\",\"type\":\"function\",\"function\":{{\"name\":\"{}\",\"arguments\":{}}}}}]}}}}]}}\n\n",
        id, name, json::escape_str(args)
    )
}

pub(super) fn done(text: &str, prompt_tokens: u64) -> Vec<(String, u64)> {
    let usage = format!("data: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":{},\"completion_tokens\":5}}}}\n\n", prompt_tokens);
    vec![(sse_delta(None, Some(text)), 0), (usage, 0), ("data: [DONE]\n\n".into(), 0)]
}

pub(super) fn tool(name: &str, args: &str, prompt_tokens: u64) -> Vec<(String, u64)> {
    let mut v = done("", prompt_tokens);
    v[0] = (tc_sse("c1", name, args), 0);
    v
}

/// One message with several calls.
pub(super) fn tools(calls: &[(&str, &str)]) -> Vec<(String, u64)> {
    let one = |(i, (name, args)): (usize, &(&str, &str))| (tc_sse(&format!("c{}", i), name, args).replace("\"index\":0", &format!("\"index\":{}", i)), 0);
    calls.iter().enumerate().map(one).chain([("data: [DONE]\n\n".into(), 0)]).collect()
}

pub(super) fn call(name: &str, args: &str) -> engine::ToolCall {
    engine::ToolCall { id: "c".into(), name: name.into(), arguments: args.into() }
}

pub(super) fn long_history(n: usize) -> Vec<Turn> {
    (0..n).map(|i| Turn { user: format!("q{}", i), assistant: "a".repeat(4000) }).collect()
}

pub(super) fn past(prompts: &[&str]) -> Vec<Turn> {
    prompts.iter().map(|p| Turn { user: p.to_string(), assistant: "ok".into() }).collect()
}

pub(super) fn mem_cfg(tag: &str, port: u16) -> Config {
    let d = std::env::temp_dir().join(format!("kestrel-turnmem-{}-{}", tag, std::process::id()));
    let _ = fs::remove_dir_all(&d);
    Config { port, model: "m".into(), chat: true, memory: Some(crate::memory::Memory::open(d)), ..Default::default() }
}

pub(super) fn gui_cfg(port: u16) -> Config {
    Config { port, model: "m".into(), chat: true, computer_use: true, ..Default::default() }
}

pub(super) fn events(cfg: &Config, prompt: &str, h: &[Turn]) -> Vec<TurnEvent> {
    let (tx, rx) = mpsc::channel();
    execute_turn(cfg, prompt, h, &AtomicBool::new(false), &tx);
    drop(tx);
    rx.into_iter().collect()
}

/// Like `events`; `answer` replies to questions (None: press Esc instead). Also returns the questions.
pub(super) fn talk(cfg: &Config, prompt: &str, h: &[Turn], answer: Option<bool>) -> (Vec<TurnEvent>, Vec<String>) {
    let cancel = AtomicBool::new(false);
    let (tx, rx) = mpsc::channel();
    let (mut evs, mut asked, mut open) = (Vec::new(), Vec::new(), Vec::new());
    std::thread::scope(|sc| {
        sc.spawn(|| {
            execute_turn(cfg, prompt, h, &cancel, &tx);
            drop(tx);
        });
        for e in rx {
            if let TurnEvent::Confirm(q, reply) = e {
                asked.push(q);
                match answer {
                    Some(yes) => reply.send(yes).unwrap(),
                    None => cancel.store(true, Ordering::SeqCst),
                }
                open.push(reply);
            } else {
                evs.push(e);
            }
        }
    });
    (evs, asked)
}

/// Runs the test `name` of turn::`module` again in a process of its own, with other environment variables and with statics
/// that no other test touches. Returns its folder there, and None in the first process.
pub(super) fn isolated(module: &str, name: &str) -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("KESTREL_TEST_DIR") {
        return Some(d.into());
    }
    let d = std::env::temp_dir().join(format!("kestrel-iso-{}-{}", name, std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(d.join("bin")).unwrap();
    fs::create_dir_all(d.join("data/kestrel")).unwrap();
    // a computer-use-linux that is really installed must not be started by a test
    let old = std::env::var_os("PATH").unwrap();
    let rest = std::env::split_paths(&old).filter(|p| !p.join("computer-use-linux").exists());
    let path = std::env::join_paths(std::iter::once(d.join("bin")).chain(rest)).unwrap();
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([&format!("turn::{}::tests::{}", module, name), "--exact", "--nocapture"])
        .env("KESTREL_TEST_DIR", &d)
        .env("PATH", path)
        .env("XDG_DATA_HOME", d.join("data"))
        .env("CACHY_RESEARCH_JOBS", d.join("jobs"))
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout) + String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success() && text.contains("1 passed"), "{}", text);
    let _ = fs::remove_dir_all(d);
    None
}

pub(super) fn script(path: &std::path::Path, text: &str) {
    fs::write(path, text).unwrap();
    #[cfg(unix)]
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// Stands in for computer-use-linux and, with another argument, for a server from mcp.toml. get_app_state shows the
/// file `screen`; the windows are 7 (org.files) and those in the file `windows` ({"8": "zen"}). `log` gets a line per
/// start, call and end; both ways to press a button are "click" there.
pub(super) const FAKE_GUI: &str = r##"#!/usr/bin/env python3
import sys, json, os
D = os.environ["KESTREL_TEST_DIR"]; GUI = sys.argv[1] == "mcp"
def log(s): open(D + "/log", "a").write(s + "\n")
def windows():
    more = json.load(open(D + "/windows")) if os.path.exists(D + "/windows") else {}
    return [{"window_id": int(i), "app_id": a, "title": "App"} for i, a in {"7": "org.files", **more}.items()]
log("start " + sys.argv[1])
for line in sys.stdin:
    m = json.loads(line); k = m["method"]; p = m.get("params", {})
    if "id" not in m: continue
    if k == "initialize": r = {"protocolVersion": p["protocolVersion"], "capabilities": {}}
    elif k == "tools/list": r = {"tools": [{"name": n, "inputSchema": {"type": "object"}} for n in (["list_windows", "get_app_state", "click", "type_text"] if GUI else ["add"])]}
    else:
        n = p["name"].replace("perform_action", "click"); log(n)
        if n == "click" and os.path.exists(D + "/opens"): os.rename(D + "/opens", D + "/windows")
        w = [w for w in windows() if w["window_id"] == p["arguments"].get("window_id")]
        tree = [{"index": 1, "role": "label", "name": open(D + "/screen").read()}, {"index": 2, "role": "button", "name": "Go", "actions": ["click"]}] if GUI else []
        state = json.dumps({"snapshot_id": "s", "window_context": w[0] if w else None, "accessibility_tree": tree})
        r = {"content": [{"type": "text", "text": state if n == "get_app_state" else json.dumps({"windows": windows()}) if n == "list_windows" else json.dumps({"ok": bool(w) or not GUI, "message": n + " done"})}]}
    print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": r}), flush=True)
log("end " + sys.argv[1])
"##;

/// Runs in `isolated`: the calls of one turn in a new chat; returns the questions, all requests and the clicks so far.
pub(super) fn desktop_turn(d: &std::path::Path, replies: Vec<Vec<(String, u64)>>, answer: bool) -> (Vec<String>, String, usize) {
    let (port, reqs) = mock_server_log(replies.into_iter().chain([done("a", 0)]).collect());
    let (_, asked) = talk(&gui_cfg(port), "one", &[], Some(answer));
    let reqs = reqs.lock().unwrap().last().cloned().unwrap_or_default();
    (asked, reqs, fs::read_to_string(d.join("log")).unwrap().matches("click\n").count())
}
