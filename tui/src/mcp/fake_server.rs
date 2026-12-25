//! For the tests: two small MCP servers in Python, and short ways to start them and call their tools.

use super::config::Spec;
use super::tools::obj;
use super::{preset, Limits, Mcp};
use crate::engine::ToolCall;
use crate::json::{self, Val};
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
        if n == "echo":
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

/// Behaves like computer-use-linux with a calculator, window 7. `set` changes how, and `log` returns the calls that act or
/// read, each as "tool key=value ...". `fields` adds that many named fields, `opens` lets the next action open windows,
/// and `inert` lets actions change nothing. `notext`: fields take no text directly; `takes_focus`: they can get the focus;
/// `paint`: pairs of files; the next action moves each first one to the second, `behind` seconds later. `nomouse`: no clicks by position.
/// `form`: a list, a slider, a number, a date and a time, which say "set" and stay as they are, like those of Firefox.
/// `clip`: the folder of the clipboard that ctrl+v pastes from, after `slow` seconds. Element numbers move with every reading and are only good with its snapshot_id.
const DESK: &str = r#"
import sys, json, time, threading, os
F = {}; log = []; typed = shown = prev = ""; acted = 0; pending = 0; snap = 0; nodes = {}; noticed = False; vals = {}; wins = []
form = {"at": "", "open": False, "City": "Berlin", "Volume": 10, "Count": "1"}; PARTS = ["Month", "Day", "Year", "Hours", "Minutes", "AM/PM"]; form.update({p: "--" for p in PARTS}); CITIES = ["Berlin", "Delhi", "Kassel", "Kassi"]
def out(o): sys.stdout.write(json.dumps(o) + "\n"); sys.stdout.flush()
TOOLS = ["list_windows", "focused_window", "get_app_state", "activate_window", "click", "set_value", "perform_action", "type_text", "press_key", "scroll"]
def tree():
    # late: an action shows only in the second reading after it
    global shown, pending, snap, nodes
    if pending > 0:
        pending -= 1
    else: shown = prev if time.time() - acted < F.get("behind", 0) else typed
    snap += 1; base = 10 * snap; web = F.get("web")
    t = [{"index": 0, "role": "window", "name": "Calc"},
         {"index": 1, "role": F.get("role", "text box"), "states": ["editable"] + ["focused"] * F.get("focused", 0), "text": {"content": shown}, "actions": ["activate"] if web else ["clipboard.copy"]}]
    t += [{"index": base + j, "role": "button", "name": b, "actions": ["click"], "states": ["sensitive"]} for j, b in enumerate(["1", "2", "3", "4", "dead"] + F.get("extra", []))]
    t.append({"index": base + 9, "role": "canvas", "name": "plot", "actions": ["clickAncestor"] if web else []})
    if F.get("appear", 0) > 0:
        F["appear"] -= 1
        if F["appear"] == 0: F["ready"] = 1
    if F.get("ready"): t.append({"index": base + 8, "role": "label", "name": "Page ready"})
    t += [{"index": base + 20 + j, "role": "text box", "name": "Field %d" % j, "states": ["editable", "sensitive"] + ["focused"] * (F.get("at") == "Field %d" % j), "text": {"content": vals.get("Field %d" % j, "")}, "actions": ["activate"]} for j in range(F.get("fields", 0))]
    if F.get("form"):
        num = lambda v: {"current": float(v), "minimum": 0.0, "maximum": 100.0, "minimum_increment": None if F.get("nostep") else 1.0}
        t += [{"index": base + 40, "role": "combo box", "name": "City", "actions": ["open"]}, {"index": base + 41, "role": "slider", "name": "Volume", "actions": ["clickAncestor"], "value": num(form["Volume"])},
              {"index": base + 42, "role": "spin button", "name": "Count", "states": ["editable"], "actions": ["activate"], "text": {"content": form["Count"]}},
              {"index": base + 43, "role": "date editor", "name": "Date", "states": ["editable"], "text": {"content": "\ufffc/\ufffc/\ufffc"}},
              {"index": base + 44, "role": "panel", "name": "Time", "states": ["editable"], "text": {"content": "\ufffc:\ufffc \ufffc"}}]
        t += [{"index": base + 60 + j, "parent_index": base + (43 if j < 3 else 44), "role": "spin button" if j < 5 else "entry", "name": p if "german" not in F else "Teil %d" % j, "states": ["editable"] * (j == 5), "text": {"content": form[p]}} for j, p in enumerate(PARTS)]
        if form["open"]: t += [{"index": base + 50 + j, "role": "menu item", "name": c, "actions": ["click"]} for j, c in enumerate(CITIES)]
    if F.get("huge"): t.append({"index": base + 7, "role": "label", "name": "big", "description": "\u00e9" * 100000})
    nodes = {e["index"]: e["name"] if "name" in e else "field" for e in t}
    return t
def act(new):
    global typed, pending, prev, acted
    wins.extend({"window_id": i, "app_id": a, "pid": i, "title": t} for i, a, t in F.pop("opens", []))
    if "paint" in F: threading.Timer(F.get("wet", 0), lambda pairs: [os.replace(*p) for p in pairs], [F.pop("paint")]).start()
    if F.get("inert"): return
    prev = typed; typed = new; acted = time.time(); pending = F.get("late", 0)
def run(n, a):
    global noticed
    here = 9 if F.get("gone") else 7
    if n == "list_windows" and F.get("nolist"): return {"ok": False, "message": "no list"}
    if n == "list_windows": return {"windows": wins + [{"window_id": here, "app_id": F.get("app", "org.calc"), "pid": 5, "title": "Calc"}, {"window_id": 8, "app_id": "zen", "pid": 6, "title": "News"}]}
    if n == "focused_window": return {"window_id": here}
    no = lambda m, **k: dict({"ok": False, "message": m}, **k)
    if a.get("window_id") != here and n == "get_app_state" and F.get("real"):
        return {"accessibility_error": None, "accessibility_tree": [], "accessibility_tree_partial": False, "accessibility_tree_raw_count": 0, "accessibility_tree_truncated": False, "snapshot_id": "sx", "tree_scoped": True, "window_context": None, "window_error": "No window matched window_id 7. Re-run list_windows and pass a current window_id."}
    if a.get("window_id") != here: return no("No window matched window_id %s. Re-run list_windows and pass a current window_id." % a.get("window_id"))
    if n == "get_app_state" and F.get("blind"): return {"accessibility_tree": [], "accessibility_error": "no tree" if F["blind"] == "error" else None, "snapshot_id": "b", "window_context": {"app_id": "org.calc", "pid": 5, "title": "Calc"}}
    if n == "get_app_state": return {"accessibility_tree": tree(), "snapshot_id": "s%d" % snap, "window_context": {"app_id": F.get("app", "org.calc"), "pid": 5, "title": "Calc"}}
    if n == "screenshot": return dict({"coordinate_width": 900, "coordinate_height": 600, "cropped_to_window": True, "width": 32}, **F.get("shot", {}))
    if n == "click" and "x" in a:
        if F.get("nomouse"): return no("Input was not sent: /dev/uinput: Permission denied")
        act(typed + "@%g,%g" % (a["x"], a["y"])); return {"ok": True, "message": "done"}
    el = None
    if "element_index" in a:
        if a.get("snapshot_id") != "s%d" % snap: return no(n + ' was not sent: snapshot_id "x" is not the cached snapshot: a later get_app_state replaced it')
        el = nodes[a["element_index"]]
    if a.get("delivery") == "background" and F.get("notice") and not noticed:
        noticed = True; return no("Not sent: background delivery is not available here.", background={"retry_to_continue": True, "delivered": False})
    if F.get("fail") == n: return no(F["why"])
    if F.get("nokey") and n == "press_key" and "delivery" in a: return no("Nothing was sent: no background route reaches the element")
    r = {"ok": True, "message": "done"}
    if F.get("closes"): F["gone"] = 1
    if F.get("notext") and n == "type_text" and "delivery" in a: return no("type_text was not sent: the element does not expose AT-SPI EditableText")
    if F.get("takes_focus") and n == "perform_action" and a["action"] == "activate": F["focused"] = int(el == "field"); F["at"] = el
    if F.get("form") and a.get("key") == "Escape": form["open"] = False; return r
    if F.get("form") and (el in form or el in CITIES or (el is None and form["at"])):
        if n == "set_value": r["message"] = "AT-SPI numeric value set to %s." % a["value"]; return r
        if n == "perform_action" and el == "City": form["open"] = "noentries" not in F
        elif n == "perform_action": form["City"] = el; form["open"] = False
        if n == "press_key":
            if el: form["at"] = el
            k = a["key"]
            if form["at"] == "Volume": form["Volume"] = max(0, min(100, form["Volume"] + {"Right": 1, "Left": -1, "Page_Up": 10, "Page_Down": -10}[k] * (0 if F.get("stuck") else 1)))
            elif form["at"] == "Count": form["Count"] = form["Count"] if F.get("stuck") else ""
            elif not F.get("stuck"): form[form["at"]] = (form[form["at"]] if not el else "") + k if k not in ("a", "A", "p", "P") else k.upper() + "M"
        if n == "type_text":
            if not F.get("stuck") and form["at"] != "AM/PM": form[form["at"]] += a["text"]
        return r
    if str(el).startswith("Field") and n in ("set_value", "type_text"):
        vals[el] = a.get("value", vals.get(el, "") + a.get("text", "")); r["message"] = F.get("says", "done"); r["verified"] = "unverified" not in F
    elif n == "perform_action":
        if el == "dead": return no("AT-SPI action 0 (click) returned false.")
        if a["action"] == "click": act(typed + el)
    elif n == "click":
        if el == "dead" or el == "field": return no("Input was not sent because the remote desktop portal could not start")
        act(typed + el)
    elif n == "type_text": act(typed + a["text"])
    elif n == "press_key" and a["key"] == "ctrl+v" and "clip" in F:
        # like a real program: it asks for the clipboard when it gets to the key
        def paste():
            try: got = open(F["clip"] + "/data").read()
            except OSError: return
            if str(F.get("at")).startswith("Field"): vals[F["at"]] = got
            else: act(typed + got)
        threading.Timer(F.get("slow", 0), paste).start()
    elif n == "press_key": act(typed + "<" + a["key"] + ">")
    elif n == "scroll": act(typed + "<wheel %s %d>" % (a["direction"], a["pages"]))
    elif n == "set_value":
        act(a["value"]); r["verified"] = "unverified" not in F
        if F.get("unverified") == "bad": r["ok"] = False; r["message"] = "The value may have changed"
    if a.get("include_tree") and r["ok"] and not F.get("notree"):
        r["accessibility_tree"] = tree(); r["snapshot_id"] = "s%d" % snap; r["tree_scoped"] = True
        if F.get("trunc"): r["accessibility_tree"] = []; r["accessibility_tree_truncated"] = True
        if F.get("badspill"): r["accessibility_tree"] = []; r["accessibility_tree_spill"] = {"path": "/etc/passwd"}
    return r
for line in sys.stdin:
    m = json.loads(line); k = m["method"]; p = m.get("params", {})
    if "id" not in m: continue
    if k == "initialize": r = {"protocolVersion": p["protocolVersion"], "capabilities": {"tools": {}}}
    elif k == "tools/list": r = {"tools": [{"name": n} for n in TOOLS]}
    else:
        n = p["name"]; a = p["arguments"]
        if n == "set": F.update(a); snap += F.pop("bump", 0); v = {}
        elif n == "log": v = log[:]; log.clear()
        elif n == "form": v = ["%s=%s" % (k, form[k]) for k in ["City", "Volume", "Count"] + PARTS]
        else:
            skip = ("window_id", "snapshot_id", "include_screenshot", "max_nodes", "tree_detail")
            shown_args = ["%s=%s" % (k, nodes.get(v) if k == "element_index" else v) for k, v in sorted(a.items()) if k not in skip]
            log.append(" ".join([n] + shown_args + ([] if a.get("tree_detail") in (None, "compact") else ["WRONG DETAIL"])))
            v = run(n, a)
            if F.get("hang") == n: time.sleep(1.2)
        r = {"content": [{"type": "text", "text": json.dumps(v)}], "isError": isinstance(v, dict) and v.get("ok") is False}
    out({"jsonrpc": "2.0", "id": m["id"], "result": r})
"#;

/// The desktop server; `limit`: for one call.
pub(super) fn desk(limit: Duration) -> Mcp {
    desk_with(limit, None)
}
/// The same; `screen`: with read_screen_ocr.
pub(super) fn desk_with(limit: Duration, screen: Option<crate::vision::ScreenOcr>) -> Mcp {
    let s = Spec { command: "python3".into(), args: ["-c", DESK].map(String::from).to_vec(), ..preset(String::new()) };
    let (m, p) = Mcp::with_screen(vec![s], Limits { start: Duration::from_secs(20), call: limit }, screen, &NO);
    assert!(p.is_empty(), "{:?}", p);
    m
}
fn ask(m: &mut Mcp, tool: &str, args: Val) -> Val {
    let r = m.request(0, tool, args, &NO).map_err(|e| e.text()).unwrap();
    json::parse(r.get("content").and_then(Val::as_arr).unwrap()[0].get_str("text").unwrap()).unwrap()
}
/// Change how the desktop server behaves.
pub(super) fn set(m: &mut Mcp, how: &str) {
    ask(m, "set", json::parse(how).unwrap());
}
/// What the desktop server was asked since the last time.
pub(super) fn log(m: &mut Mcp) -> Vec<String> {
    ask(m, "log", obj([])).as_arr().unwrap().iter().map(|l| l.as_str().unwrap().to_string()).collect()
}
/// The fields of `form`.
pub(super) fn form(m: &mut Mcp) -> Vec<String> {
    ask(m, "form", obj([])).as_arr().unwrap().iter().map(|l| l.as_str().unwrap().to_string()).collect()
}
/// One call; `more`: another one on the same window follows.
pub(super) fn step(m: &mut Mcp, name: &str, args: &str, more: bool) -> String {
    m.run_step(&ToolCall { id: "c".into(), name: name.into(), arguments: args.into() }, more, &NO).1
}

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
    m.run_step(&ToolCall { id: "c".into(), name: name.into(), arguments: args.into() }, false, &NO)
}
pub(super) fn names(m: &Mcp) -> Vec<String> {
    m.tool_defs().iter().map(|d| d.get("function").unwrap().get_str("name").unwrap().to_string()).collect()
}
