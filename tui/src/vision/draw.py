"""Draws a page in a hidden browser: vision/draw.rs runs this in a service without network and without graphics card.
draw.py BROWSER FOLDER, and the order as JSON in FOLDER/order.json: page (an address), width, height, at (seconds), do (keys and clicks), state (JavaScript).
Writes FOLDER/0.png, 1.png, ... and FOLDER/told.json. It has a profile of its own in FOLDER and talks to the browser over Marionette, Firefox's own remote control."""
import base64, json, os, re, signal, socket, subprocess, sys, time

PREFS = {"marionette.port": 2829, "browser.shell.checkDefaultBrowser": False, "browser.startup.page": 0, "browser.startup.homepage_override.mstone": "ignore",
         "datareporting.policy.dataSubmissionEnabled": False, "toolkit.telemetry.enabled": False, "app.update.enabled": False, "browser.sessionstore.resume_from_crash": False,
         "webgl.force-enabled": True, "webgl.forbid-software": False, "webgl.disable-fail-if-major-performance-caveat": True, "media.autoplay.default": 0,
         "devtools.console.stdout.content": True, "browser.dom.window.dump.enabled": True, "javascript.options.showInConsole": True, "zen.welcome-screen.seen": True}
MESA = "/usr/share/glvnd/egl_vendor.d/50_mesa.json"
KEYS = {"arrowleft": "\ue012", "left": "\ue012", "arrowup": "\ue013", "up": "\ue013", "arrowright": "\ue014", "right": "\ue014", "arrowdown": "\ue015", "down": "\ue015",
        "enter": "\ue007", "return": "\ue007", "escape": "\ue00c", "esc": "\ue00c", "tab": "\ue004", "space": " ", "backspace": "\ue003", "delete": "\ue017", "shift": "\ue008", "ctrl": "\ue009"}
# Is text cut off, outside of the picture or on top of other text? Only what a reader would see: visible, with letters of its own.
LOOK = r"""
const W = innerWidth, H = innerHeight, out = {cut: [], outside: [], over: [], wide: 0, high: 0, text: 0};
const root = document.scrollingElement || document.documentElement;
out.wide = Math.max(0, root.scrollWidth - W); out.high = Math.max(0, root.scrollHeight - H);
const say = e => (e.textContent || '').replace(/\s+/g, ' ').trim().slice(0, 40), all = [];
for (const e of document.querySelectorAll('body *, svg text, svg tspan')) {
  if (all.length > 400) break;
  if (![...e.childNodes].some(n => n.nodeType == 3 && n.data.trim()) || /^(script|style|title|desc|option|noscript|textarea)$/i.test(e.tagName)) continue;
  const s = getComputedStyle(e), r = e.getBoundingClientRect();
  if (s.visibility != 'visible' || s.display == 'none' || +s.opacity < .05 || r.width < 1 || r.height < 1) continue;
  let hidden = false; for (let p = e.parentElement; p; p = p.parentElement) if (+getComputedStyle(p).opacity < .05) hidden = true;
  if (hidden) continue;
  out.text++;
  const range = document.createRange(); range.selectNodeContents(e);
  const own = [...range.getClientRects()].filter(b => b.width > 1 && b.height > 1);
  const svg = e.ownerSVGElement; all.push({e, own: svg ? [r] : own, t: say(e)});
  if (/hidden|clip/.test(s.overflowX + s.overflowY) && (e.scrollWidth > e.clientWidth + 3 || e.scrollHeight > e.clientHeight + 3) && e.clientWidth) out.cut.push(say(e));
  const box = svg ? svg.getBoundingClientRect() : {left: 0, top: -1e9, right: W, bottom: 1e9};
  if (r.left < box.left - 3 || r.right > box.right + 3 || r.top < box.top - 3 || r.bottom > box.bottom + 3) out.outside.push(say(e));
}
for (let i = 0; i < all.length && out.over.length < 6; i++) for (let k = i + 1; k < all.length; k++) {
  const a = all[i], b = all[k];
  if (a.e.contains(b.e) || b.e.contains(a.e)) continue;
  const hit = a.own.some(p => b.own.some(q => {
    const x = Math.min(p.right, q.right) - Math.max(p.left, q.left), y = Math.min(p.bottom, q.bottom) - Math.max(p.top, q.top);
    return x > 4 && y > 4 && x * y > .25 * Math.min(p.width * p.height, q.width * q.height);
  }));
  if (hit) { out.over.push([a.t, b.t]); break; }
}
for (const k of ['cut', 'outside']) out[k] = [...new Set(out[k])].slice(0, 6);
return JSON.stringify(out);
"""


class Browser:
    def __init__(self, port):
        end = time.time() + 25
        while True:
            try:
                self.s = socket.create_connection(("127.0.0.1", port), 2)
                break
            except OSError:
                if time.time() > end:
                    raise SystemExit("the hidden browser did not start")
                time.sleep(0.1)
        self.s.settimeout(None)
        self.f, self.n = self.s.makefile("rb"), 0
        self.read()

    def read(self):
        size = b""
        while (c := self.f.read(1)) != b":":
            if not c:
                raise SystemExit("the hidden browser ended")
            size += c
        return json.loads(self.f.read(int(size)))

    def __call__(self, name, **args):
        self.n += 1
        m = json.dumps([0, self.n, name, args]).encode()
        self.s.sendall(str(len(m)).encode() + b":" + m)
        r = self.read()
        if r[2]:
            raise RuntimeError(str(r[2].get("message") or r[2].get("error"))[:300])
        return r[3].get("value") if isinstance(r[3], dict) and "value" in r[3] else r[3]

    def js(self, code, *args):
        return self("WebDriver:ExecuteScript", script=code, args=list(args), sandbox=None)


def act(b, step):
    """"ArrowLeft", "a", or "click SELECTOR"."""
    if step.lower().startswith("click "):
        found = b("WebDriver:FindElement", using="css selector", value=step[6:].strip())
        b("WebDriver:ElementClick", id=list(found.values())[0])
    else:
        key = KEYS.get(step.lower(), step if len(step) == 1 else None)
        if key is None:
            raise RuntimeError("no such key")
        down_up = [{"type": "keyDown", "value": key}, {"type": "pause", "duration": 60}, {"type": "keyUp", "value": key}]
        b("WebDriver:PerformActions", actions=[{"type": "key", "id": "k", "actions": down_up}])
    time.sleep(0.15)


def complaints(log, start):
    """What the page itself reported as an error; the browser's own remarks are left out."""
    out, lines = [], open(log, errors="replace")
    lines.seek(start)
    for l in lines:
        m = re.match(r"JavaScript error: ([^,]*), line (\d+): (.*)", l) or re.match(r"()()console\.error: (.*)", l)
        if m and not re.match(r"(chrome|resource|moz-extension):", m[1]):
            where = f" (line {m[2]} of {os.path.basename(m[1]) or 'the page'})" if m[2] else ""
            out.append(m[3].strip()[:200] + where)
    return list(dict.fromkeys(out))[:6]


def main(prog, folder):
    order = json.load(open(f"{folder}/order.json"))
    profile, log, told = f"{folder}/profile", f"{folder}/log", {"failed": [], "looks": [], "pictures": 0}
    os.makedirs(profile)
    with open(f"{profile}/user.js", "w") as f:
        f.writelines(f"user_pref({json.dumps(k)}, {json.dumps(v)});\n" for k, v in PREFS.items())
    size = f"--window-size={order['width']},{order['height']}"
    env = dict(os.environ, HOME=folder, XDG_RUNTIME_DIR=folder, TMPDIR=folder, MOZ_CRASHREPORTER_DISABLE="1",
               # WebGL on the processor, by Mesa and never by another driver
               LIBGL_ALWAYS_SOFTWARE="1", __EGL_VENDOR_LIBRARY_FILENAMES=MESA, LP_NUM_THREADS="4")
    with open(log, "w") as out:
        p = subprocess.Popen([prog, "--headless", "--no-remote", "--profile", profile, "--marionette", size], stdout=out, stderr=out, env=env, start_new_session=True)
    start = 0
    try:
        b = Browser(PREFS["marionette.port"])
        b("WebDriver:NewSession", capabilities={"alwaysMatch": {"pageLoadStrategy": "normal", "timeouts": {"script": 20000, "pageLoad": 20000}, "unhandledPromptBehavior": "accept"}})
        # the part of the window that shows the page
        w, h = b.js("return [outerWidth - innerWidth, outerHeight - innerHeight]")
        b("WebDriver:SetWindowRect", width=order["width"] + int(w), height=order["height"] + int(h))
        start, t0 = os.path.getsize(log), time.time()
        try:
            b("WebDriver:Navigate", url=order["page"])
        except RuntimeError as e:
            told["failed"].append(f"the page was not ready after {time.time() - t0:.0f} s: {e}")
        t0 = time.time()
        for step in order["do"]:
            try:
                act(b, step)
            except RuntimeError as e:
                told["failed"].append(f"{step}: {e}")
        for i, at in enumerate(order["at"]):
            time.sleep(max(0, t0 + at - time.time()))
            with open(f"{folder}/{i}.png", "wb") as f:
                f.write(base64.b64decode(b("WebDriver:TakeScreenshot", full=False)))
            told["pictures"] = i + 1
            try:
                told["looks"].append(json.loads(b.js(LOOK)))
            except (RuntimeError, ValueError):
                pass
        if order["state"]:
            try:
                told["state"] = b.js("const v = window.eval(arguments[0]); return typeof v == 'string' ? v : JSON.stringify(v) ?? String(v)", order["state"])[:3000]
            except RuntimeError as e:
                told["failed"].append(f"state: {e}")
    except (SystemExit, RuntimeError, OSError) as e:
        told["failed"].append(str(e))
    finally:
        os.killpg(p.pid, signal.SIGKILL)
        p.wait()
    told["errors"] = complaints(log, start)
    with open(f"{folder}/told.json", "w") as f:
        json.dump(told, f)


if __name__ == "__main__":
    main(*sys.argv[1:3])
