//! For the tests: a small MCP server in Python, and short ways to start it and call its tools.

use super::config::Spec;
use super::{Limits, Mcp};
use crate::engine::ToolCall;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

pub(super) static NO: AtomicBool = AtomicBool::new(false);

/// A small server. Its tools are named after what they do; `ids` returns what it was told about cancelled calls.
const FAKE: &str = r#"
import sys, json, os, time, subprocess, signal
MODE = sys.argv[1]
if MODE == "die": sys.exit(3)
if MODE == "mute": time.sleep(60)
def out(o): sys.stdout.write(json.dumps(o) + "\n"); sys.stdout.flush()
def tool(n, **p): return {"name": n, "description": "does \x1b]0;x\x07" + n, "inputSchema": {"type": "object", "properties": p}}
S = {"type": "string"}
names = ["echo", "fail", "slow", "big", "long", "quit", "image", "log", "child", "bad.name", "refuse"]
if MODE == "preset": names = ["list_windows", "click", "screenshot", "run_shell", "bash", "type_text"]
pages = [[tool(n, text=S) for n in names[:4]], [tool(n, text=S) for n in names[4:]]]
if MODE == "preset": pages[1].append(tool("get_app_state", include_screenshot={"type": "boolean"}, screenshot_file_path=S, title=S))
seen = []
# a window with buttons whose numbers move after every click
typed = ""; snap = 0
def state():
    global snap; snap += 1; base = 10 * len(typed)
    tree = [{"index": 0, "role": "window", "name": "Calc"}, {"index": 1, "role": "text box", "states": ["editable"], "text": {"content": typed}}]
    tree += [{"index": base + 2 + j, "role": "button", "name": b, "actions": ["click"], "states": ["sensitive"]} for j, b in enumerate(["1", "2", "3", "4", "dead"])]
    return json.dumps({"accessibility_tree": tree, "snapshot_id": "s%d" % snap, "window_context": {"app_id": "org.calc", "title": "Calc"}})
sys.stderr.write("noise " * 50000)
print("this is not JSON", flush=True)
for line in sys.stdin:
    m = json.loads(line); k = m.get("method"); i = m.get("id"); p = m.get("params", {})
    def res(t, **more): out({"jsonrpc": "2.0", "id": i, "result": dict({"content": [{"type": "text", "text": t}]}, **more)})
    if i is None or k is None: seen.append(m); continue
    if k == "initialize":
        out({"jsonrpc": "2.0", "id": i, "result": {"protocolVersion": "1999" if MODE == "old" else p["protocolVersion"], "capabilities": {"tools": {}}}})
    elif k == "tools/list":
        if "cursor" in p: out({"jsonrpc": "2.0", "id": i, "result": {"tools": pages[1]}})
        else: out({"jsonrpc": "2.0", "id": i, "result": {"tools": pages[0], "nextCursor": "two"}})
    elif k == "tools/call":
        n = p["name"]; a = p["arguments"]
        if MODE == "preset" and n == "get_app_state": res(state())
        elif MODE == "preset" and n == "type_text": typed += a["text"]; res(json.dumps({"ok": True}))
        elif MODE == "preset" and n == "click":
            j = a["element_index"] - 10 * len(typed) - 2
            if a["snapshot_id"] != "s%d" % snap or j == 4: res(json.dumps({"ok": False, "message": "Input was not sent"}))
            else: typed += "1234"[j]; res(json.dumps({"ok": True}))
        elif n == "echo":
            out({"jsonrpc": "2.0", "method": "notifications/message", "params": {}})
            out({"jsonrpc": "2.0", "id": i + 1000, "result": {"content": [{"type": "text", "text": "not yours"}]}})
            out({"jsonrpc": "2.0", "id": "s1", "method": "ping"})
            out({"jsonrpc": "2.0", "id": 7, "method": "sampling/createMessage", "params": {}})
            res("echo \x1b[2J" + a.get("text", ""))
        elif n == "fail": res("it broke", isError=True)
        elif n == "refuse": out({"jsonrpc": "2.0", "id": i, "error": {"code": -32602, "message": "bad\x1b[2J params"}})
        elif n == "slow": time.sleep(0.6); res("late answer")
        elif n == "big": sys.stdout.write("x" * (5 << 20) + "\n"); sys.stdout.flush()
        elif n == "long": res("é" * 40000)
        elif n == "quit": sys.exit(4)
        elif n == "image": out({"jsonrpc": "2.0", "id": i, "result": {"content": [{"type": "image", "data": "QUJD", "mimeType": "image/png"}, {"type": "text", "text": "caption"}]}})
        elif n == "log": res(json.dumps(seen))
        elif n == "child":
            signal.signal(signal.SIGTERM, signal.SIG_IGN)
            c = subprocess.Popen(["sleep", "300"], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL); res("%d %d" % (os.getpid(), c.pid))
        else: res(n + " " + json.dumps(a, sort_keys=True))
if MODE == "stubborn": time.sleep(300)
"#;

pub(super) fn spec(mode: &str) -> Spec {
    Spec { name: "fake".into(), command: "python3".into(), args: ["-c", FAKE, mode].map(String::from).to_vec(), ..Spec::default() }
}
/// Longer limits than the tests need: the CI may be slow. `call` is for the timeout test.
pub(super) fn start(specs: Vec<Spec>, call: Duration) -> (Mcp, Vec<String>) {
    Mcp::with_specs(specs, Limits { start: Duration::from_secs(20), call }, &NO)
}
pub(super) fn fake(mode: &str) -> Mcp {
    let (m, p) = start(vec![spec(mode)], Duration::from_secs(20));
    assert!(p.is_empty(), "{:?}", p);
    m
}
pub(super) fn call(m: &mut Mcp, name: &str, args: &str) -> (String, String) {
    m.run(&ToolCall { id: "c".into(), name: name.into(), arguments: args.into() }, &NO)
}
pub(super) fn names(m: &Mcp) -> Vec<String> {
    m.tool_defs().iter().map(|d| d.get("function").unwrap().get_str("name").unwrap().to_string()).collect()
}
