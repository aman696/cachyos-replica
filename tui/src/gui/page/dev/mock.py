#!/usr/bin/env python3
"""A pretend kestrel for work on the page: the whole contract with scripted content, no model.

    python3 mock.py [PORT]          (default 8790; the preview server is on PORT+1)

Open http://127.0.0.1:PORT/#k=dev  or, as the first start does it,  /#c=once
Scenes (before the #):  /?scene=NAME&ui=NAME&theme=dark|light#k=dev
  scene: empty first long made work queue confirm plan vm dark error switch loading nomodel limited many stopped edit terminals
         novoice (no program for it) voice413 voice415 voice422 voice409 voiceslow (what /api/transcribe answers)
         goal goalneeds goalpaused goaldone
  ui:    model mode think depth more slash files side notes tasks panel code pages page full goal skills packs learn   (clicked by /dev.js)
What a prompt does: words like "clock", "file", "error", "ask", "long", "slow", "terminal" choose the script, see `play`.
/goal TEXT plans, works through its steps, meets a blocked one, changes the list and ends well. Words in TEXT: "fast", "ask" (a question
for approval), "stuck" (pauses, because Qwen needs the user), "silent" (a message that is added leaves no question in the chat).
"""
import html, itertools, json, os, re, struct, sys, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, unquote, urlsplit

PORT = int(sys.argv[1]) if len(sys.argv) > 1 else 8790
APP, PREVIEW = f"http://127.0.0.1:{PORT}", f"http://127.0.0.1:{PORT + 1}"
PAGE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
KEY = "dev"
CSP = (f"default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self' blob: data: {PREVIEW}; "
       f"media-src {PREVIEW}; frame-src http://127.0.0.1:* http://localhost:*; frame-ancestors 'none'; base-uri 'none'; form-action 'none'")
PREVIEW_CSP = (f"sandbox allow-scripts allow-forms allow-modals allow-pointer-lock allow-downloads; default-src {PREVIEW} 'unsafe-inline' "
               "'unsafe-eval' data: blob:; form-action 'none'; base-uri 'none'")
READER_CSP = "sandbox; default-src 'none'; style-src 'unsafe-inline'; form-action 'none'; base-uri 'none'"


def coloured(code):
    """The classes of code.rs, enough to see them in the Python below."""
    kinds = [("c-note", r"#.*"), ("c-str", r'"""[\s\S]*?"""|f?"[^"\n]*"'), ("c-key", r"\b(?:import|def|return|if)\b"), ("c-fn", r"\b\w+(?=\()"), ("c-num", r"\b\d[\w.-]*"), ("c-const", r"\b[A-Z]+\b")]
    out, at = "", 0
    for m in re.finditer("|".join(f"({r})" for _, r in kinds), code):
        out += html.escape(code[at:m.start()]) + f'<span class="{kinds[m.lastindex - 1][0]}">{html.escape(m[0])}</span>'
        at = m.end()
    return out + html.escape(code[at:])


def diff_html(text):
    out = ""
    for l in text.splitlines():
        row = {"+": "add", "-": "del", "@": "at"}.get(l[:1], "ctx")
        if not l.startswith(("+++ ", "--- ")):
            out += f'<div class="{row}">' + (f'<span class="sign">{l[0]}</span>{coloured(l[1:])}' if row in ("add", "del") else coloured(l) or " ") + "</div>"
    return out


def md_html(md, links=True):
    """Enough Markdown for the scripts below; the real one is html.rs."""
    def inline(t):
        t = html.escape(t)
        t = re.sub(r"`([^`]+)`", r"<code>\1</code>", t)
        t = re.sub(r"\*\*([^*]+)\*\*", r"<strong>\1</strong>", t)
        if links:
            return re.sub(r"\[([^\]]+)\]\((https?://[^)\s]+)\)", r'<a href="\2" target="_blank" rel="noopener noreferrer">\1</a>', t)
        return re.sub(r"https?://[^\s<)]+", lambda m: f'<span class="address">{m[0]}</span>', t)
    out, lines, i = [], md.split("\n"), 0
    while i < len(lines):
        l = lines[i]
        if l.startswith("```"):
            code, i = [], i + 1
            while i < len(lines) and not lines[i].startswith("```"):
                code.append(lines[i]); i += 1
            lang = l[3:].strip()
            text = "\n".join(code)
            out.append(f'<pre data-lang="{html.escape(lang)}"><code>{coloured(text) if lang == "python" else html.escape(text)}\n</code></pre>')
            i += 1
        elif m := re.match(r"(#+) (.*)", l):
            out.append(f"<h{len(m[1])}>{inline(m[2])}</h{len(m[1])}>"); i += 1
        elif re.match(r"(- |\d+\. )", l):
            tag, items = ("ul" if l[0] == "-" else "ol"), []
            while i < len(lines) and (m := re.match(r"(?:- |\d+\. )(.*)", lines[i])):
                items.append(f"<li>{inline(m[1])}</li>"); i += 1
            out.append(f"<{tag}>{''.join(items)}</{tag}>")
        elif l.startswith("|"):
            rows = []
            while i < len(lines) and lines[i].startswith("|"):
                rows.append([inline(c.strip()) for c in lines[i].strip("|").split("|")]); i += 1
            body = "".join("<tr>" + "".join(f"<td>{c}</td>" for c in r) + "</tr>" for r in rows[2:])
            out.append("<div class=\"table\"><table><thead><tr>" + "".join(f"<th>{c}</th>" for c in rows[0]) + f"</tr></thead><tbody>{body}</tbody></table></div>")
        elif l.startswith("> "):
            out.append(f"<blockquote><p>{inline(l[2:])}</p></blockquote>"); i += 1
        elif l.strip():
            para = []
            while i < len(lines) and lines[i].strip() and not re.match(r"(```|#|- |\d+\. |\||> )", lines[i]):
                para.append(lines[i]); i += 1
            if not para:
                para, i = [l], i + 1
            out.append(f"<p>{inline(' '.join(para))}</p>")
        else:
            i += 1
    return "".join(out)


LONG = """## Short answer

Use an **RC low-pass** with R = 1.6 kΩ and C = 100 nF. Its corner is at 995 Hz, close enough to 1 kHz for the ADC. A second order filter only pays off if the noise sits below 5 kHz.

## How the corner is set

The output falls to 70.7 % of the input where the resistor and the capacitor have the same impedance:

```text
fc = 1 / (2 · π · R · C)
   = 1 / (2 · 3.1416 · 1600 Ω · 100e-9 F)
   = 995 Hz
```

Above that the output falls by 20 dB for each decade. The phase is already at -45° on the corner itself, which matters if the signal goes into a control loop.

## Parts that you likely have

| R | C | Corner | Loss at 10 kHz | Fits an ESP32 ADC |
|---|---|---|---|---|
| 1.6 kΩ | 100 nF | 995 Hz | -20.1 dB | yes |
| 10 kΩ | 15 nF | 1061 Hz | -19.5 dB | only with a buffer |
| 160 Ω | 1 µF | 995 Hz | -20.1 dB | yes, but it loads the source |
| 4.7 kΩ | 33 nF | 1026 Hz | -19.8 dB | yes, slow sampling |

The ADC wants a source of **less than 10 kΩ**. With 10 kΩ the reading comes out too low, because the sampling capacitor has no time to charge.

## Check it by calculation

This prints the loss at a few frequencies:

```python
import math

R, C = 1600, 100e-9          # ohm, farad
fc = 1 / (2 * math.pi * R * C)

def loss_db(f):
    \"\"\"Loss of a first order low-pass at f, in dB.\"\"\"
    return -10 * math.log10(1 + (f / fc) ** 2)

for f in (100, 1000, 10_000, 100_000):
    print(f"{f:>7} Hz  {loss_db(f):6.1f} dB")
```

Put it on the ESP32 like this, with 64 readings for each value:

```c
#include "driver/adc.h"

// Average of 64 readings: 3 bits less noise.
static int read_smooth(adc1_channel_t ch) {
    int sum = 0;
    for (int i = 0; i < 64; i++) sum += adc1_get_raw(ch);
    return sum / 64;
}
```

## What to watch for

1. Put the capacitor **close to the ADC pin**, not close to the sensor.
2. Use C0G or X7R. A Y5V part loses half its value at 3.3 V.
3. Connect the ground of the capacitor to `AGND`, if your board has one.

> The data sheet asks for 100 nF at the pin in any case, so this part is there already.

More: [Espressif, ADC](https://docs.espressif.com/projects/esp-idf/en/latest/esp32/api-reference/peripherals/adc.html) and [low-pass filter](https://en.wikipedia.org/wiki/Low-pass_filter).
"""

CLOCK = """<!DOCTYPE html>
<html lang="en"><head><meta charset="utf-8"><title>Clock</title>
<style>
  body { margin: 0; min-height: 100vh; display: grid; place-items: center; background: BG; color: #18303d; font: 16px sans-serif; }
  time { font-size: 18vmin; font-variant-numeric: tabular-nums; }
  /* the hand goes round once a minute */
  .face { width: 40vmin; height: 40vmin; border: 1vmin solid #18303d; border-radius: 50%; position: relative; }
  .face i { position: absolute; left: 50%; bottom: 50%; width: .8vmin; height: 17vmin; background: #b5562c; transform-origin: bottom; }
</style></head>
<body><main>FACE<time id="t">00:00:00</time></main>
<script>
  // no library, works offline
  const hand = document.querySelector('.face i');
  function tick() {
    const d = new Date();
    document.getElementById('t').textContent = d.toLocaleTimeString('en-GB');
    if (hand) hand.style.transform = `rotate(${d.getSeconds() * 6}deg)`;
  }
  setInterval(tick, 1000); tick();
</script></body></html>
"""
FACE = '<div class="face"><i></i></div>'
SVG = """<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 420 200" width="100%">
  <!-- RC low-pass -->
  <g fill="none" stroke="#223a48" stroke-width="3">
    <path d="M30 60h80M200 60h170M270 60v45M270 118v42M30 160h340"/>
    <path d="M110 45h90v30h-90zM240 105h60M240 118h60"/>
  </g>
  <g font-family="sans-serif" font-size="17" fill="#223a48">
    <text x="128" y="36">R 1.6 kΩ</text><text x="312" y="118">C 100 nF</text><text x="16" y="50">in</text><text x="350" y="50">out</text>
  </g>
</svg>
"""
CSV = "f_hz,loss_db,phase_deg,note\n" + "".join(f"{f},{-0.04 * i:.2f},{-5 * i},{'corner' if i == 9 else ''}\n" for i, f in enumerate([10, 20, 50, 100, 200, 300, 500, 700, 900, 995, 2000, 5000, 10000])) + '100000,-40.04,-89,"far out, 40 dB"\n'
PY = "import math\n\nR, C = 1600, 100e-9  # ohm, farad\n\ndef corner(r, c):\n    \"\"\"Corner frequency in Hz.\"\"\"\n    return 1 / (2 * math.pi * r * c)\n\nif __name__ == \"__main__\":\n    print(f\"{corner(R, C):.0f} Hz\")\n"
DIFF = """--- a/src/filter.py
+++ b/src/filter.py
@@ -1,8 +1,10 @@
 import math
 
-R, C = 1000, 100e-9
+R, C = 1600, 100e-9  # ohm, farad
 
 def corner(r, c):
-    return 1 / (2 * 3.14 * r * c)
+    \"\"\"Corner frequency in Hz.\"\"\"
+    return 1 / (2 * math.pi * r * c)
 
 if __name__ == "__main__":
     print(f"{corner(R, C):.0f} Hz")
"""
ASK = ("This can send something from your laptop to the internet. This chat has local text and text from strangers, which may have asked for it. Allow this one command?\nbash\n"
       '  command: "cd ~/projects/filter\\ngit add -A\\ngit commit -m \\"RC filter: right corner\\"\\ngit push origin main"\n  timeout: 60')
PLAN = "Plan: search the dark web through Tor\nQuestion: Which newspapers run a SecureDrop page?\n\nSearches:\n  1. securedrop newspaper onion\n  2. securedrop directory\n\nAt most 12 pages, about 6 minutes. Nothing leaves the VM but the text of these pages."
ONION = "http://%s.onion%s"
PAGES = [(ONION % (a * 7 + "examplemock", p), n, t, q) for a, p, n, t, q in [
    ("aazbq2kd", "/", "The Daily Example: send us a tip", "The Daily Example\n\nSecureDrop is a way to send documents to our reporters.\n\nWhat we do not log\n\nWe do not log your address, your browser or the time of your visit. Open this page only in Tor Browser.\n\nHow to start\n\nPress Get started. You get a code name of seven words. Write it down, it is the only way back to our answers.", "We do not log your address, your browser or the time of your visit."),
    ("bb3xw7ne", "/directory", "Directory of SecureDrop pages", "Directory\n\n64 newsrooms are listed. Each entry was checked in the last 30 days.\n\nThe Daily Example, The Harbour Post, Radio North.", "Each entry was checked in the last 30 days."),
    ("cc5mrt2a", "/tips", "The Harbour Post: safe contact", "Safe contact\n\nSend files up to 500 MB. Larger ones by post.", "Send files up to 500 MB."),
    ("dd2kpl6s", "/", "Radio North: secure mailbox", "Secure mailbox\n\nOur mailbox is read twice a week.", ""),
    ("ee7vgh4c", "/faq", "Questions about onion services", "Questions\n\nAn onion service hides where a server stands. The address is made from its key, so nobody can pretend to be it.", "The address is made from its key, so nobody can pretend to be it."),
    ("ff4tyu3b", "/", "Library of the Example Project", "Library\n\nManuals and papers about private messaging.", ""),
    ("gg6qwe5d", "/status", "Status of public onion mirrors", "Status\n\nAll 12 mirrors answer.", ""),
    ("hh2asd7f", "/guide", "How a newsroom sets up a mailbox", "Setup\n\nTwo computers, one of them never online. A setup takes a day.", "Two computers, one of them never online."),
    ("jj3zxc6g", "/", "Weekly Example: contact", "Contact\n\nWe answer within five days.", ""),
    ("kk5bnm4h", "/news/2026", "News of the mailbox software, 2026", "News\n\nVersion 3 no longer needs JavaScript in the browser of the source.", "Version 3 no longer needs JavaScript"),
]]
VM_ANSWER = f"""Three newspapers in the pages I read run a SecureDrop page, and a directory lists 64.

- **The Daily Example** says that it does not log addresses: {PAGES[0][0]}
- **The Harbour Post** takes files up to 500 MB: {PAGES[2][0]}
- **Radio North** reads its mailbox twice a week: {PAGES[3][0]}

The directory was checked in the last 30 days: {PAGES[1][0]}

Not read, only named there: http://nnotreadexamplemock.onion/
"""

# What the pretend terminals print. A tag in it has to stay text.
SERIAL = lambda: itertools.chain([">>> import serial\n", ">>> port = serial.Serial('/dev/ttyUSB0', 115200)\n", ">>> for line in port: print(line.decode(), end='')\n", "... \n", "ESP-ROM:esp32 <b>rst:0x1</b> (POWERON_RESET)\n"],
                         (f"I ({n * 200}) adc: raw {1980 + n * 37 % 90}, {1590 + n * 29 % 70} mV\n" for n in itertools.count(1)))
BUILD = [*(f"[{n}/14] Building C object {f}.c.obj\n" for n, f in enumerate(["main", "adc", "filter", "wifi", "log", "timer", "uart", "gpio"], 1)),
         "adc.c:12:9: error: 'adc1_get_raw' undeclared <img src=x onerror=alert(1)>\n   12 |     sum += adc1_get_raw(ch);\n      |            ^~~~~~~~~~~~\n", "ninja: build stopped: subcommand failed.\n"]
# text, check
GOAL = [("Read src/filter.py and its tests", "both files were read"), ("Put the right corner into filter.py", "python3 src/filter.py prints 995 Hz"),
        ("Run the tests", "python3 -m pytest -q ends without a failure"), ("Draw the circuit as low-pass.svg", "the file opens in the browser"),
        ("Measure the sweep from 10 Hz to 100 kHz and keep it as a table", "docs/measured/sweep.csv has 14 rows"), ("Write the numbers into README.md", "README.md names 995 Hz"), ("Commit the work", "git status shows nothing")]
GOAL_NEW = [("Run the tests with unittest, because pytest is not installed", "python3 -m unittest ends with OK"), ("Draw the circuit as low-pass.svg", "the file opens in the browser"),
            ("Measure the sweep from 10 Hz to 100 kHz and keep it as a table", "docs/measured/sweep.csv has 14 rows"), ("Write the numbers and how to run the tests into README.md", "README.md names 995 Hz and unittest"), ("Commit the work", "git status shows nothing")]
GOAL_NOTE = ("python3 -m pytest -q: No module named pytest. It is not installed here, and installing something needs your yes. The tests are plain unittest classes, "
             "so they also run without it.\nTried: python3 -m pytest -q, python -m pytest -q")
GOAL_WHY = "Qwen needs you: two values fit, 995 Hz and 1061 Hz. Which one do you want in the README?"


def goal_steps(texts, done=0, note=""):
    return [{"text": t, "check": c, "state": "done" if i < done else "pending", "note": note if i < done else ""} for i, (t, c) in enumerate(texts)]


def reader(address, text, quote):
    parts = [p for p in text.split("\n\n")]
    esc = lambda p: html.escape(p).replace(html.escape(quote), f"<mark>{html.escape(quote)}</mark>") if quote else html.escape(p)
    body = "".join(f"<h2>{esc(p)}</h2>" if len(p) < 40 and not p.endswith(".") else f"<p>{esc(p)}</p>" for p in parts)
    return ("<!DOCTYPE html><meta charset=utf-8><meta name=color-scheme content='light dark'><style>body{font:16px/1.6 sans-serif;max-width:40rem;margin:0 auto;padding:18px}"
            "code{overflow-wrap:anywhere;opacity:.75}mark{background:#ffe08a;color:#221a00}</style>" + f"<code>{html.escape(address)}</code>{body}")


def picture():
    """A small PNG, made here so that no binary file is in the repo."""
    import struct, zlib
    w, h = 480, 300
    rows = b"".join(b"\0" + b"".join(bytes((70 + x // 8, 110 + y // 4, 150 - x // 9)) if abs(y - (60 + 200 * (1 - 1 / (1 + (x / 160) ** 2) ** .5))) > 3 else b"\xf2\xc1\x2e" for x in range(w)) for y in range(h))
    chunk = lambda k, d: struct.pack(">I", len(d)) + k + d + struct.pack(">I", zlib.crc32(k + d))
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")


class Kestrel:
    def __init__(self):
        self.lock = threading.RLock()
        self.streams, self.posts, self.once = [], [], "once"
        self.reset()

    def reset(self):
        self.job = getattr(self, "job", 0) + 1       # an older script stops when it sees another number
        self.queue_id = getattr(self, "queue_id", 0)
        self.content, self.confirm_t0, self.reply = {}, 0, None
        self.terms, self.term_id = [], getattr(self, "term_id", 0)
        self.tasks = [{"name": "kicad-news", "when": "every day at 08:00", "state": "next run tomorrow 08:00", "tools": "web", "paused": False},
                      {"name": "disk-check", "when": "every Sunday at 10:00", "state": "paused", "tools": "readonly", "paused": True}]
        self.skills = [{"name": "make-pdf", "about": "Make a PDF from Markdown.", "state": "on", "size": "12 KB", "folder": "make-pdf"},
                       {"name": "reverse-engineer-anything", "about": "Reverse engineer native, managed and packaged targets with REA.", "state": "changed", "size": "210 KB", "folder": "rea/.agents/skills/reverse-engineer-anything"},
                       {"name": "lab-report", "about": "Write a lab report in a fixed form.", "state": "off", "size": "3 KB", "folder": "lab-report"}]
        self.inbox = [{"file": "kicad-news-1.md", "time": int(time.time()) - 7200, "name": "kicad-news"}, {"file": "kicad-news-0.md", "time": int(time.time()) - 93600, "name": "kicad-news"}]
        self.notes = [{"name": "editor", "about": "Uses helix, tabs of 4"}, {"name": "esp32-board", "about": "DevKit V1, the ADC pins that are free"}]
        self.open, self.first, self.gone = None, False, set()
        self.made_files = [{"id": i, "path": "/projects/filter/" + p, "why": w} for i, (p, w) in enumerate([("clock.html", None), ("low-pass.svg", None), ("docs/measured/sweep.csv", None), ("src/filter.py", "changed since then")])]
        self.saved = [{"name": "securedrop-list", "about": "Which newspapers run a SecureDrop page?"}, {"name": "onion-services", "about": "How do onion services work?"}]
        self.dossiers = [{"name": "lora-range", "about": "How far does LoRa reach in a city? 9 sources"}]
        self.s = {"model": "gsq", "engine_ok": True, "no_model": False, "abliterated": False, "mode": "chat", "profile": "auto", "think": "auto", "tools": "full",
                  "computer_use": True, "low_ram": False, "cwd": "/projects/filter", "user": "Sam", "busy": False, "busy_secs": 0.0, "switching": None, "starting": False, "stopping": False,
                  "context": None, "compacted": 0, "speed": None, "undo": 0, "turns": 0, "confirm": None, "artifacts": [], "preview": PREVIEW, "tor": None, "tor_ready": True, "queued": [], "regenerate": False, "voice": True, "goal": None, "terminals": []}
        self.goal_pause = False
        self.blocks, self.number = [], 0
        self.hears, self.wav = "", b""

    def numbered(self, block):
        """A question that can be changed. The number only grows: it is no position."""
        self.number += 1
        return {**block, "turn": self.number}

    # ---- to the page
    def push(self, msg):
        raw = f"data: {json.dumps(msg, ensure_ascii=False)}\n\n".encode()
        with self.lock:
            for q in self.streams:
                q.append(raw)

    def full(self):
        return {"t": "state", **self.s, "blocks": self.blocks}

    def set(self, **kw):
        with self.lock:
            self.s.update(kw)
            self.push({"t": "state", **kw})

    def put(self, *blocks, at=None):
        """Replace from index `at` on (default: add at the end)."""
        with self.lock:
            n = len(self.blocks) if at is None else at % (len(self.blocks) + 1) if at >= 0 else len(self.blocks) + at
            self.blocks[n:] = blocks
            self.push({"t": "blocks", "from": n, "blocks": list(blocks)})

    def artifact(self, aid, name, kind, versions, net=False, path=True, show=False):
        self.content[aid] = versions
        a = {"id": aid, "name": name, "path": ("/projects/filter/" + name) if path is True else path, "kind": kind, "versions": len(versions), "rev": sum(x["rev"] for x in self.s["artifacts"] if x["id"] == aid) + 1,
             "size": len(versions[-1]), "net": net, "url": f"{PREVIEW}/{aid}/1/" if kind == "server" else None}
        self.set(artifacts=[x for x in self.s["artifacts"] if x["id"] != aid] + [a])
        if show:
            self.push({"t": "open", "artifact": aid})
        return aid

    def made(self):
        self.artifact("a1", "clock.html", "html", [CLOCK.replace("BG", "#f3efe2").replace("FACE", ""), CLOCK.replace("BG", "#dfe9ee").replace("FACE", ""), CLOCK.replace("BG", "#dfe9ee").replace("FACE", FACE)])
        self.artifact("a2", "low-pass.svg", "svg", [SVG])
        self.artifact("a3", "sweep.csv", "csv", [CSV])
        self.artifact("a4", "bode.png", "image", [picture()])
        self.artifact("a5", "filter.py", "code", [PY])
        self.artifact("a6", "map.html", "html", ["<h1>Map</h1><p>The map comes from the internet.</p><script src=https://example.com/x.js></script>"], net=True)

    def pages(self):
        for i, (addr, name, text, quote) in enumerate(PAGES):
            self.artifact(f"p{i}", name, "webpage", [reader(addr, text, quote)], path=addr)
            self.content[f"p{i}t"] = text

    def tell_terminals(self):
        self.set(terminals=[{k: t[k] for k in ("id", "command", "alive", "rev")} for t in self.terms])

    def terminal(self, command, lines, code=0, pace=0.2):
        """A new terminal that prints these lines and ends. The ended ones make room for it."""
        with self.lock:
            self.term_id += 1
            t = {"id": self.term_id, "command": command, "alive": True, "rev": 1, "text": "", "code": None}
            self.terms = [x for x in self.terms if x["alive"]] + [t]
            self.tell_terminals()
        threading.Thread(target=self.print_lines, args=(t, lines, code, pace), daemon=True).start()
        return t

    def print_lines(self, t, lines, code, pace):
        for line in itertools.chain(lines, [None]):
            time.sleep(pace)
            with self.lock:
                if not t["alive"] or t not in self.terms:
                    return
                t.update({"alive": False, "code": code} if line is None else {"text": (t["text"] + line)[-65536:]}, rev=t["rev"] + 1)
                self.tell_terminals()

    def two_terminals(self):
        self.terminal("python3 -q", SERIAL())
        self.terminal("idf.py build", BUILD, code=2, pace=0.5)

    # ---- scripts
    def wait(self, job, secs):
        end = time.time() + secs
        while time.time() < end:
            if self.job != job:
                raise InterruptedError
            time.sleep(0.01)
        if self.job != job:
            raise InterruptedError

    def begin(self, text, at=None):
        """A new question, in place of everything from block `at` on."""
        self.job += 1
        self.set(busy=True, busy_secs=0.0, regenerate=False)
        self.put({"k": "user", "text": text}, at=at)
        threading.Thread(target=self.guard, args=(self.job, text), daemon=True).start()

    def guard(self, job, text):
        try:
            self.play(job, text.lower())
        except InterruptedError:
            return
        ended = self.blocks[-1]["k"] == "answer"
        done = dict(regenerate=ended, turns=self.s["turns"] + ended, context={"used": (self.s["context"] or {"used": 0})["used"] + 6400, "limit": 50000}, speed=98.1)
        with self.lock:
            if self.job != job:
                return
            if ended:                            # only now it is a turn of the chat, which can be changed
                n = max(i for i, b in enumerate(self.blocks) if b["k"] == "user")
                self.put(self.numbered(self.blocks[n]), *self.blocks[n + 1:], at=n)
            failed, waiting = self.blocks[-1]["k"] == "error", self.s["queued"]
            if waiting and not failed and "refuse" in waiting[0]["text"]:      # at its turn, not when it was queued
                self.put({"k": "error", "text": "Not sent: this file may not be read."})
                self.set(busy=False, busy_secs=0.0, queued=[], **done)
            elif waiting and not failed:     # the next one starts, and the page never sees a pause
                self.set(**done)
                self.begin(waiting[0]["text"])
                self.set(queued=waiting[1:])
            else:
                self.set(busy=False, busy_secs=0.0, queued=[], **done)

    def end_stop(self, job):
        """The turn ends a moment after Stop. With "late" in the question it was done already and ends well."""
        with self.lock:
            if self.job != job:
                return
            late = "late" in next((b["text"] for b in reversed(self.blocks) if b["k"] == "user"), "")
            self.put({"k": "answer", "html": "<p>Done.</p>", "md": "Done."} if late else {"k": "error", "text": "Stopped."})
            self.set(busy=False, busy_secs=0.0, switching=None, queued=[])

    def queue(self, text):
        self.queue_id += 1
        self.set(queued=[*self.s["queued"], {"id": self.queue_id, "text": text}])

    def think(self, job, text, secs):
        self.put({"k": "thinking", "text": "", "secs": None})
        words = text.split(" ")
        for i in range(0, len(words), 3):
            self.put({"k": "thinking", "text": " ".join(words[:i + 3]), "secs": None}, at=-1)
            self.wait(job, 0.05)
        self.put({"k": "thinking", "text": text, "secs": secs}, at=-1)

    def write(self, job, md, links=True, pace=0.08):
        self.put({"k": "answer", "html": ""})
        for n in range(0, len(md), 24):
            self.put({"k": "answer", "html": md_html(md[:n], links)}, at=-1)
            self.wait(job, pace)
        self.put({"k": "answer", "html": md_html(md, links), "md": md}, at=-1)

    def ask(self, job, text):
        self.confirm_t0, self.reply = time.time(), None
        self.set(confirm={"id": job * 10, "text": text})
        while self.reply is None:
            self.wait(job, 0.05)
        self.set(confirm=None)
        return self.reply

    def footprint(self, job, arg):
        """No turn: the page shows it, and the chat does not get it."""
        try:
            if not arg.startswith(("list", "show")):
                if not self.ask(job, f"Search the public web for this person?\n\n  {arg}\n\nThese words go to search engines, and the pages found are opened.\n\nIs this you, or an adult who agreed, or your own child?\nWithout your OK nothing is sent."):
                    self.put({"k": "note", "text": "Not searched. Nothing was sent."})
                    return self.set(busy=False, busy_secs=0.0)
                self.put({"k": "stage", "label": "Reading pages (3 of at most 17)", "state": "running"})
                self.wait(job, 0.6)
                self.put({"k": "stage", "label": "Read 5 pages, 1 failed", "state": "done"}, at=-1)
            md = "# Public footprint\n\n## 3. Publicly exposed contact and location details\n\n**3.1 email address: janex**  \n<https://example.org/janex>\n\n> `Mail j•••@example.com, Pune`\n\nWhy: the username janex on the page.\n"
            self.put({"k": "note", "text": "Footprint result. Qwen does not see it, and it is not part of this chat."}, {"k": "answer", "html": md_html(md, self.s["mode"] == "chat"), "md": md, "aside": True})
            self.set(busy=False, busy_secs=0.0)
        except InterruptedError:
            pass

    def play(self, job, t):
        if self.s["mode"] != "chat":
            for label in ["Choosing where to look", "Searching", "Reading 10 pages"]:
                self.put({"k": "stage", "label": label, "state": "running"})
                self.wait(job, 0.5)
                self.put({"k": "stage", "label": label, "state": "done"}, at=-1)
            self.pages()
            return self.write(job, VM_ANSWER, links=False)
        self.think(job, "The user wants something small. I look at the folder first, then I decide which file to change. " * 3, 3.2)
        self.put({"k": "step", "text": "$ ls src", "ok": True})
        self.wait(job, 0.3)
        if "error" in t:
            self.put({"k": "step", "text": "$ make flash", "ok": False}, {"k": "error", "text": "The model stopped answering (connection reset). Send the question again."})
        elif "ask" in t:
            yes = self.ask(job, ASK)
            self.put({"k": "step", "text": "$ git push origin main", "ok": yes})
            self.write(job, "Pushed to `main`." if yes else "You said no, so nothing was pushed. The commit is on your laptop only.")
        elif "clock" in t:
            for i in range(3):
                self.put({"k": "step", "text": f"{'write' if i == 0 else 'edit'} clock.html", "ok": True, "artifact": "a1"})
                self.content.setdefault("a1", [])
                vs = [CLOCK.replace("BG", c).replace("FACE", f) for c, f in (("#f3efe2", ""), ("#dfe9ee", ""), ("#dfe9ee", FACE))][:i + 1]
                self.artifact("a1", "clock.html", "html", vs, show=i == 0)
                self.wait(job, 1)
            self.write(job, "The clock is in `clock.html`. It has a hand for the seconds and needs no internet.")
        elif "terminal" in t:
            self.put({"k": "step", "text": "terminal: python3 -q", "ok": True}, {"k": "step", "text": "terminal: idf.py build", "ok": True})
            self.two_terminals()
            self.wait(job, 4)
            self.write(job, "The board sends about 1620 mV. The build stops at `adc.c`, line 12.")
        elif "file" in t:
            self.put({"k": "step", "text": "edit src/filter.py", "ok": True}, {"k": "diff", "text": DIFF, "html": diff_html(DIFF)})
            self.set(undo=self.s["undo"] + 1)
            self.write(job, "The corner is right now: **995 Hz** instead of 1592 Hz.")
        else:
            self.write(job, LONG, pace=0.3 if "slow" in t else 0.05)

    # ---- a goal
    def goal(self, **kw):
        self.set(goal={**self.s["goal"], **kw})

    def goal_step(self, n, **kw):
        self.goal(steps=[{**x, **kw} if i == n else x for i, x in enumerate(self.s["goal"]["steps"])])

    def goal_run(self, pace=None):
        """Starts it, or goes on with it."""
        self.job += 1
        self.goal_pause = False
        self.set(busy=True, busy_secs=0.0)
        threading.Thread(target=self.goal_guard, args=(self.job, pace or (0.25 if "fast" in self.s["goal"]["objective"] else 1.6)), daemon=True).start()

    def goal_guard(self, job, pace):
        try:
            while self.goal_round(job, pace):
                self.set(busy=False, busy_secs=0.0)      # the page may see a moment without work between two rounds
                self.wait(job, 0.05)
                waiting = self.s["queued"]
                self.set(busy=True, busy_secs=0.0, queued=waiting[1:])
                if waiting and "silent" not in self.s["goal"]["objective"]:
                    self.put({"k": "user", "text": waiting[0]["text"]})
        except InterruptedError:
            return
        self.set(busy=False, busy_secs=0.0, queued=[])

    def goal_work(self, job, secs):
        """A pause ends the round a little later, also a very long one."""
        end = time.time() + secs
        while time.time() < end and not self.goal_pause:
            self.wait(job, 0.05)
        self.wait(job, min(secs, 0.6))

    def goal_round(self, job, pace):
        """False: nothing new starts."""
        g = self.s["goal"]
        n = next((i for i, x in enumerate(g["steps"]) if x["state"] in ("pending", "in_progress")), None)
        if g["state"] == "planning":
            self.put({"k": "step", "text": "read src/filter.py", "ok": True})
            self.goal_work(job, pace)
            self.goal(steps=goal_steps(GOAL), **({} if self.goal_pause else {"state": "running"}))
        elif n is None:
            self.write(job, "The goal is reached: the filter has its corner at **995 Hz**, the tests pass, and the work is committed.", pace=0.02)
            self.goal(state="done", why="")
            return False
        else:
            text = g["steps"][n]["text"]
            self.goal(round=g["round"] + 1)
            self.put({"k": "note", "text": f"Goal, round {g['round'] + 1} of {g['max']}"})
            self.goal_step(n, state="in_progress")
            self.put({"k": "step", "text": f"$ step {n + 1}: {text}", "ok": text != "Run the tests"})
            self.goal_work(job, pace)
            if text == "Run the tests":
                self.goal_step(n, state="blocked", note=GOAL_NOTE)
                self.wait(job, pace)
                self.goal(steps=self.s["goal"]["steps"][:n + 1] + goal_steps(GOAL_NEW))
            elif "ask" in g["objective"] and n == 4:
                self.goal_step(n, state="done", note="" if self.ask(job, ASK) else "You said no, so this was left out.")
            elif "stuck" in g["objective"] and n == 6 and not g["steps"][n]["note"]:
                self.goal_step(n, state="blocked", note="It waits for your choice.")
                self.goal(state="paused", why=GOAL_WHY)
                return False
            else:
                self.goal_step(n, state="done", note="" if n % 2 else "Took 2 tries.")
        if self.goal_pause:
            self.goal_pause = False
            self.goal(why="You paused it.")
            return False
        return True

    def goal_command(self, text):
        """While nothing runs, a refusal is an error in the chat and the answer is fine, as in the real one."""
        busy = self.s["busy"]
        status, answer = self.goal_order(text)
        if status == 200 or busy:
            return status, answer
        self.put({"k": "error", "text": answer["error"]})
        return 200, {"ok": True}

    def goal_order(self, text):
        g, busy = self.s["goal"], self.s["busy"]
        if text in ("pause", "resume", "cancel", "status", "") and not g:
            return 409, {"error": "There is no goal."}
        if text == "pause":
            if g["state"] not in ("planning", "running"):
                return 409, {"error": "The goal does not run."}
            self.goal_pause = True
            self.goal(state="paused", why="The present round still ends, then nothing new starts.")
            return 200, {"ok": True, "text": "The goal pauses when this round ends. Esc stops the round now."}
        elif text == "resume" and self.goal_pause and busy:      # takes the pause back
            self.goal_pause = False
            self.goal(state="running" if g["steps"] else "planning", why="")
        elif text == "resume":
            if g["state"] != "paused" or busy:
                return 409, {"error": "The goal is not paused." if g["state"] != "paused" else "Qwen is still working."}
            self.goal(state="running" if g["steps"] else "planning", why="", steps=[{**x, "state": "pending"} if x["note"] == "It waits for your choice." else x for x in g["steps"]])
            self.goal_run()
        elif text == "cancel" and g["state"] in ("done", "stopped"):
            self.set(goal=None)
        elif text == "cancel":
            if g["state"] != "paused" or self.goal_pause:
                self.job += 1
                self.set(confirm=None, busy=False, busy_secs=0.0)
            self.goal(state="stopped", why="You cancelled it.")
        elif text in ("status", ""):
            return 200, {"ok": True, "text": f"Goal: {g['state']}, round {g['round']} of {g['max']}."}
        elif busy:
            return 409, {"error": "Commands work when Qwen is done. Wait for the answer, or stop it first."}
        elif "refuse" in text or g and g["state"] in ("planning", "running", "paused"):
            return 409, {"error": "There is a goal in this chat already." if g else "No model is running. /model NAME starts one."}
        else:
            self.put({"k": "user", "text": "/goal " + text})
            self.set(goal={"objective": text, "state": "planning", "why": "", "steps": [], "round": 1, "max": 25})
            self.goal_run()
        return 200, {"ok": True}

    def finished(self, prompt, md, *before, links=True):
        self.blocks += [self.numbered({"k": "user", "text": prompt}), *before, {"k": "answer", "html": md_html(md, links), "md": md}]
        self.s["turns"] += 1
        self.s["regenerate"] = True

    def scene(self, name):
        with self.lock:
            self.reset()
            s = self.s
            work = [{"k": "thinking", "text": "First the folder, then the numbers. The corner is 1/(2 pi R C).", "secs": 6.0}, {"k": "step", "text": "$ ls src", "ok": True}, {"k": "log", "text": "reading src/filter.py"},
                    {"k": "step", "text": "read src/filter.py", "ok": True}, {"k": "step", "text": "$ python3 -m pytest -q", "ok": False}, {"k": "step", "text": "$ python3 src/filter.py", "ok": True}]
            if name in ("long", "work", "confirm", "made", "switch", "side", "nomodel"):
                self.finished("I need a low-pass for the ADC of my ESP32, about 1 kHz. Which parts?", LONG, *work)
                s.update(context={"used": 31200, "limit": 50000}, speed=98.1)
            if name in ("work", "made"):
                s["undo"] = 1
                self.finished("Put the right values into filter.py", "The corner is right now: **995 Hz** instead of 1592 Hz.", {"k": "step", "text": "edit src/filter.py", "ok": True}, {"k": "diff", "text": DIFF, "html": diff_html(DIFF)})
            if name == "edit":               # a long question, a changed file, a file without a step
                s["undo"] = 1
                self.finished("My filter is noisy. What I measured so far:\n\n" + "\n".join(f"{i + 1}. at {(i + 1) * 100} Hz the reading jumps by {i % 5 + 2} counts, <b>not</b> more" for i in range(40)), "Use a capacitor of 100 nF at the pin.", *work)
                self.finished("Put the right values into filter.py", "The corner is right now: **995 Hz** instead of 1592 Hz.", {"k": "step", "text": "edit src/filter.py", "ok": True}, {"k": "diff", "text": DIFF, "html": diff_html(DIFF)})
                self.artifact("a5", "filter.py", "code", [PY])
                self.finished("Is the corner right?", "Yes: `filter.py` prints 995 Hz.", *work[:4])
            if name == "made":
                self.made()
                self.finished("Make a clock as a web page, a drawing of the filter and a table of the sweep", "Three files are ready:\n\n- `clock.html`, a clock with a hand for the seconds\n- `low-pass.svg`, the circuit\n- `sweep.csv`, the loss from 10 Hz to 100 kHz\n\nThe core of the page:\n\n```html\n<time id=\"t\">00:00:00</time>\n<script>setInterval(tick, 1000)</script>\n```",
                              *[{"k": "step", "text": "write " + n, "ok": True, "artifact": a} for a, n in (("a1", "clock.html"), ("a2", "low-pass.svg"), ("a3", "sweep.csv"), ("a4", "bode.png"))])
            if name in ("vm", "dark"):
                s.update(mode="dark" if name == "dark" else "auto", computer_use=False, abliterated=True, model="abliterated", context={"used": 9100, "limit": 50000}, speed=91.0)
                if name == "dark":
                    self.pages()
                    self.finished("Which newspapers run a SecureDrop page?", VM_ANSWER, *[{"k": "stage", "label": l, "state": "done"} for l in ("Chose the dark web", "Searched 2 times", "Read 10 pages", "Checked the notes")], links=False)
            if name == "error":
                self.blocks += [{"k": "note", "text": "2 scheduled task updates waiting"}, {"k": "user", "text": "Flash the board"}, {"k": "step", "text": "$ make flash", "ok": False}, {"k": "error", "text": "The model stopped answering (connection reset). Send the question again."}]
            if name == "terminals":
                self.finished("Read the ADC of my board while you build the new version", "Both are running in terminals.", *work[:2])
                self.two_terminals()
            if name == "first":              # nothing was ever done here
                self.first, self.inbox, self.tasks = True, [], []
            if name.startswith("voice"):
                self.hears = name[5:]
            if name == "novoice":
                s["voice"] = False
            if name == "limited":
                s.update(tools="readonly", computer_use=False)
            if name == "nomodel":
                s.update(no_model=True, model="no model")
            if name == "switch":
                s.update(busy=True, busy_secs=12.0, switching="miro")
                self.blocks.append({"k": "stage", "label": "Switching to miro", "state": "running"})
            if name == "loading":            # the first model; one message waits for it
                s.update(busy=True, busy_secs=12.0, switching="gsq", starting=True)
                self.blocks.append({"k": "stage", "label": "Loading the model gsq: 6.1 of 12.8 GB read; last time it took 38 s", "state": "running"})
                self.queue("What does a slow capacitor do to the corner?")
            if name in ("confirm", "plan"):
                self.confirm_t0 = time.time()
                s.update(busy=True, busy_secs=8.0, confirm={"id": 7, "text": ASK if name == "confirm" else PLAN}, mode="chat" if name == "confirm" else "dark")
                self.blocks += [{"k": "user", "text": "Commit it and push"}, {"k": "step", "text": "$ git status", "ok": True}]
            if name == "queue":
                self.begin("What does a slow capacitor do to the corner?")
                for t in ("And with 10 nF?", "Put these values into src/filter.py, run the tests and tell me which of them fail and why", "Then:\n- make a drawing\n- commit it"):
                    self.queue(t)
            if name.startswith("goal"):
                self.finished("I need a low-pass for the ADC of my ESP32, about 1 kHz. Which parts?", LONG, *work)
                self.blocks += [{"k": "user", "text": "/goal Get the filter right, with tests, a drawing and the numbers in the README"}, *work[1:4], {"k": "step", "text": "$ python3 -m pytest -q", "ok": False}]
                steps = [{**x, "state": "done", "note": "" if i else "There are 6 tests, all for corner()."} for i, x in enumerate(goal_steps(GOAL)[:2])]
                state = {"goal": "running", "goalneeds": "paused", "goalpaused": "paused", "goaldone": "done"}[name]
                if name == "goal":
                    steps += [{**goal_steps(GOAL)[2], "state": "blocked", "note": GOAL_NOTE}, *goal_steps(GOAL_NEW)]
                    steps[3]["state"] = "in_progress"
                else:
                    steps += goal_steps(GOAL_NEW, 5 if name == "goaldone" else 3)
                    if name == "goalneeds":
                        steps[5].update(state="blocked", note="It waits for your choice.")
                s.update(context={"used": 31200, "limit": 50000}, goal={"objective": "Get the filter right, with tests, a drawing and the numbers in the README", "state": state, "why": {"goalneeds": GOAL_WHY, "goalpaused": "You paused it."}.get(name, ""), "steps": steps, "round": 4 if name == "goal" else 9, "max": 25})
                if name == "goal":           # stays at this step for an hour
                    self.goal_run(3600)
                elif name == "goaldone":
                    self.blocks.append({"k": "answer", "html": "<p>The goal is reached: the corner is at <strong>995 Hz</strong>.</p>", "md": "The goal is reached: the corner is at **995 Hz**."})
            if name == "many":
                for i in range(40):
                    self.finished(f"Question {i + 1}: what about the corner at {i + 1} kHz?", LONG if i % 4 == 0 else f"At {i + 1} kHz use `C = {round(100 / (i + 1), 1)} nF`.", *work[:3])
                self.blocks = self.blocks[-200:]
                s.update(context={"used": 43100, "limit": 50000}, compacted=2, speed=98.1)
        self.push(self.full())

    # ---- requests
    def do(self, o):
        """(status, answer)"""
        d, s = o.get("do"), self.s
        self.posts.append(o)
        if d == "send":
            t = o["text"].strip()
            if s["switching"]:
                return 409, {"error": f"The model {s['switching']} is still starting. Send it when it is ready, or stop first."}
            if t.split(" ")[0] == "/goal" and (not s["busy"] or t[6:].strip() in ("pause", "resume", "cancel", "status")):
                return self.goal_command(t[6:].strip())
            busy = s["busy"] or (s["goal"] or {}).get("state") in ("planning", "running")       # also between two rounds
            if busy and t.startswith("/"):
                return 409, {"error": "Commands work when Qwen is done. Wait for the answer, or stop it first."}
            if busy:
                if "@/etc/" in t:
                    return 403, {"error": "This file may not be read."}
                if len(s["queued"]) >= 5:
                    return 409, {"error": "5 messages are waiting already. Wait for the answer, or remove one of them."}
                self.queue(t)
                return 200, {"ok": True}
            if t == "fail":
                return 400, {"error": "This was refused on purpose."}
            if not t.startswith("/"):
                self.begin(t)
                return 200, {"ok": True}
            cmd, _, arg = t[1:].partition(" ")
            if cmd == "mode":
                if (arg == "chat") != (s["mode"] == "chat"):
                    self.new()
                self.set(mode=arg, computer_use=arg == "chat")
                self.put({"k": "note", "text": f"Mode set to: {arg}"})
            elif cmd in ("think", "profile"):
                self.set(**{cmd: arg})
                self.put({"k": "note", "text": f"{cmd.title()} set to: {arg}"})
            elif cmd == "model":
                self.job += 1
                self.set(busy=True, busy_secs=0.0, switching=arg)
                self.put({"k": "stage", "label": f"Switching to {arg}", "state": "running"})
                threading.Thread(target=self.switch, args=(self.job, arg), daemon=True).start()
            elif cmd == "undo":
                self.set(undo=max(0, s["undo"] - 1))
                self.put({"k": "note", "text": f"Undone: src/filter.py. {s['undo']} more turns can be undone."})
            elif cmd == "clear":
                self.new()
            elif cmd in ("footprint", "osint") and '"' not in arg and " " in arg.split(" about:")[0].replace(" --dark", "") and "@" not in arg:
                return 403, {"error": "Put the full name in quotes: /footprint \"Jane Example\""}
            elif cmd in ("footprint", "osint"):
                self.job += 1
                self.set(busy=True, busy_secs=0.0)
                threading.Thread(target=self.footprint, args=(self.job, arg), daemon=True).start()
            elif cmd == "help":
                self.put({"k": "note", "text": "Commands:\n  /mode chat|auto|direct|web|dark   switch mode\n  /model    list the models\n  /quit     exit"})
            else:
                self.put({"k": "note", "text": f"({t} would run here)"})
        elif d == "see":
            if s["busy"]:
                return 409, {"error": "Qwen is still working."}
            self.begin(o["question"] or "What is in this image?")
        elif d in ("edit_turn", "regenerate"):
            if s["busy"]:
                return 409, {"error": "Qwen is still working. Stop it first, or wait."}
            if s["goal"] and s["goal"]["state"] in ("planning", "running", "paused"):
                return 409, {"error": "There is a goal in this chat that is not over. /goal cancel ends it; then earlier questions can be edited or asked again."}
            if d == "regenerate" and not s["regenerate"]:
                return 400, {"error": "There is no answer to make again."}
            turns = {b["turn"]: n for n, b in enumerate(self.blocks) if "turn" in b}
            n = turns.get(o["index"] if d == "edit_turn" else max(turns))
            if n is None:
                return 404, {"error": "This question is no longer in the chat."}
            text = o["text"].strip() if d == "edit_turn" else self.blocks[n]["text"]
            if text == "fail":
                return 400, {"error": "This was refused on purpose."}
            if text == "disk full":
                return 500, {"error": "The saved chat could not be cut: no space left on the device. Nothing was changed."}
            self.set(turns=sum(at < n for at in turns.values()))
            self.begin(text, at=n)
        elif d == "stop":
            self.job += 1
            if s["goal"] and (self.goal_pause or s["goal"]["state"] in ("planning", "running")):
                self.goal(state="paused", why="You stopped it.")
            self.set(confirm=None, queued=[])
            if s["busy"]:
                threading.Timer(0.4, self.end_stop, (self.job,)).start()
        elif d == "unqueue":
            if all(q["id"] != o["id"] for q in s["queued"]):
                return 409, {"error": "This message is not waiting any more."}
            self.set(queued=[q for q in s["queued"] if q["id"] != o["id"]])
        elif d == "clear_queue":
            self.set(queued=[])
        elif d == "confirm":
            if not s["confirm"] or s["confirm"]["id"] != o["id"]:
                return 409, {"error": "That question is gone."}
            if o["yes"] and time.time() - self.confirm_t0 < 0.7:
                return 409, {"error": "That was too fast. Read the question first."}
            self.reply = o["yes"]
            if s["confirm"]["id"] == 7:
                self.set(confirm=None, busy=False)
        elif d == "new":
            self.new()
        elif d == "resume":
            self.new()
            self.open = o["name"]
            for i in range(3):
                self.finished(f"Turn {i + 1} of {o['name']}", LONG if i == 1 else "Yes, that works.")
            self.push({"t": "blocks", "from": 0, "blocks": self.blocks})
            self.set(turns=3)
        elif d == "delete_chat":             # the third file is changed at the last moment
            if s["busy"] and (o["files"] or o["name"] == "open"):
                return 409, {"error": "Qwen is still working. Wait for the answer, or stop it first."}
            self.gone.add(o["name"])
            if o["name"] == "open":
                self.new()
            n = len([i for i in o["files"] if i != 2])
            kept = [{"path": f["path"], "why": "changed since then" if f["id"] in o["files"] else None} for f in self.made_files if f["id"] == 2 or f["id"] not in o["files"]]
            text = "The chat is deleted." + (f" {n} files moved to the trash. 2 files kept." if n else " 4 files kept.")
            return 200, {"ok": True, "text": text, "kept": kept}
        elif d == "note_forget":
            self.notes = [n for n in self.notes if n["name"] != o["name"]]
            return 200, {"ok": True, "text": f"Forgot {o['name']}."}
        elif d == "dossier_save":
            (self.dossiers if self.s["mode"] == "chat" else self.saved).insert(0, {"name": o["name"], "about": "The last answer"})
            return 200, {"ok": True, "text": f"Saved {o['name']}."}
        elif d == "schedule":
            t = next(t for t in self.tasks if t["name"] == o["name"])
            if o["cmd"] == "delete":
                self.tasks.remove(t)
            elif o["cmd"] == "run":
                self.begin("Run " + o["name"])
            else:
                t["paused"] = o["cmd"] == "pause"
                t["state"] = "paused" if t["paused"] else "next run tomorrow 08:00"
        elif d == "skill":
            k = next(k for k in self.skills if k["name"] == o["name"])
            k["state"] = "on" if o["on"] else "off"
            return 200, {"ok": True, "text": f"The skill {k['name']} is {k['state']}."}
        elif d == "terminal_kill":
            t = next((t for t in self.terms if t["id"] == o["id"]), None)
            if not t:
                return 404, {"error": "This terminal is gone."}
            with self.lock:
                t.update(alive=False, rev=t["rev"] + 1)
                self.tell_terminals()
        elif d == "snippet":
            if s["mode"] != "chat":
                return 403, {"error": "Previews work in laptop mode only."}
            kind = "markdown" if o["lang"] in ("md", "markdown") else o["lang"]
            return 200, {"id": self.artifact(f"c{len(self.content)}", "from the chat." + o["lang"], kind, [o["text"]], path=None)}
        elif d == "tor_open":                # no screen here: /api/tor belongs to the real program
            self.set(tor={"state": "starting", "text": "Starting the Tor VM", "url": o["url"], "pictures": False, "scripts": False})
            threading.Timer(1, lambda: s["tor"] and self.set(tor={**s["tor"], "state": "ready", "text": ""})).start()
        elif d == "tor_set":
            self.set(tor={**s["tor"], "pictures": o["pictures"], "scripts": o["scripts"]})
        elif d == "tor_close":
            self.set(tor=None)
        elif d == "quit":
            self.set(stopping=True)
            threading.Timer(0.4, lambda: self.push({"t": "bye"})).start()
        elif d != "open_outside":
            return 400, {"error": f"Unknown action {d}."}
        return 200, {"ok": True}

    def switch(self, job, name):
        try:
            self.wait(job, 4)
        except InterruptedError:
            return
        self.put({"k": "stage", "label": f"Switched to {name} (4s)", "state": "done"}, at=-1)
        self.set(busy=False, switching=None, model=name, no_model=False)

    def new(self):
        self.job += 1
        self.blocks, self.terms = [], []
        self.push({"t": "blocks", "from": 0, "blocks": []})
        self.set(artifacts=[], tor=None, regenerate=False, turns=0, undo=0, busy=False, queued=[], context=None, compacted=0, speed=None, goal=None, terminals=[])

    def get(self, what, a):
        full = self.s["mode"] == "chat" and self.s["tools"] == "full"
        if what == "models":
            return 200, {"models": [{"name": "gsq", "description": "35B, made for this laptop. Good at everything.", "abliterated": False, "server": False, "ctx": 131072},
                                    {"name": "abliterated", "description": "35B that refuses less, for research in the VM.", "abliterated": True, "server": False, "ctx": 131072},
                                    {"name": "miro", "description": "30B, trained for research with many sources.", "abliterated": False, "server": True, "ctx": 65536}],
                         "skipped": [{"name": "coder", "why": "its file is not there"}], "default": "gsq"}
        if what == "status":
            return 200, {"text": "model=gsq (id qwen-gsq) | mode=chat | profile=auto | think=auto | minicheck=off | turns=5 | MemAvailable=6120 MiB | computer-use=on"}
        if what == "source":
            aid, n = a["artifact"], int(a["version"])
            c = self.content[aid + "t"] if aid + "t" in self.content else self.content[aid][n - 1]
            if isinstance(c, bytes):
                return 415, {"error": "This file is not text."}
            name = next(x["name"] for x in self.s["artifacts"] if x["id"] == aid)
            return 200, {"text": c, "lang": {"py": "python"}.get(name.rsplit(".")[-1], name.rsplit(".")[-1])}
        if self.s["mode"] != "chat" and what in ("dossiers", "dossier"):
            if what == "dossiers":
                return 200, {"dossiers": self.saved}
            return 200, {"html": md_html(f"# {a['name']}\n\nAsked in the VM on 2026-12-20.\n\n- first point\n- second point")}
        if not full:
            return 403, {"error": "This works in laptop mode with all tools only."}
        if what == "terminal":
            t = next((t for t in self.terms if str(t["id"]) == a.get("id")), None)
            return (200, {k: t[k] for k in ("text", "alive", "rev", "code")}) if t else (404, {"error": "This terminal is gone."})
        if what == "export":
            asked = [b["text"] for b in self.blocks if b["k"] == "user"]
            return (200, {"text": "# Chat with Qwen\n\n" + "".join(f"## You\n\n> {q}\n\n" for q in asked), "questions": len(asked), "hidden": 1}) if asked else (404, {"error": "There is no finished question in this chat to export yet."})
        if what == "chats":
            titles = ["RC low-pass for the ESP32 ADC", "Why does the bootloop come back after deep sleep, and how do I read the reset reason?", "KiCad: footprint for a TO-220 lying flat", "Sort the photos of the lab by date", "Explain the Miller effect"]
            all_ = [{"name": f"2026-12-{24 - i // 2:02}-{i}", "time": f"2026-12-{24 - i // 2:02} {10 - i // 4:02}:11", "title": titles[i % 5], "turns": i % 7 + 1} for i in range(24)]
            return 200, {"chats": [c for c in ([] if self.first else all_) if c["name"] not in (self.open, *self.gone) and a.get("q", "").lower() in c["title"].lower()]}
        if what == "chat_files":             # every second chat is from an older kestrel
            old = a.get("name", "").endswith(("1", "3", "5", "7", "9"))
            return 200, {"name": a.get("name") or "open", "title": "RC low-pass for the ESP32 ADC", "mark": "1-0", "list": "none" if old else "all", "code": True, "files": [] if old else self.made_files}
        if what == "files":
            fs = ["src/main.rs", "src/filter.py", "src/gui/page/app.js", "src/gui/page/index.html", "docs/usage/README.md", "notes/low pass.md", "Makefile"]
            return 200, {"files": [{"path": f, "token": f'@"{f}"' if " " in f else "@" + f} for f in fs if a.get("q", "").lower() in f.lower()], "partial": False}
        if what == "notes":
            return 200, {"text": "", "notes": self.notes, "folder": "~/kestrel/memory"}
        if what == "dossiers":
            return 200, {"dossiers": self.dossiers}
        if what == "skills":
            return 200, {"skills": self.skills, "broken": [{"name": "old-notes", "why": "has no SKILL.md"}], "problem": None, "folder": "~/kestrel/skills"}
        if what == "packs":
            return 200, {"packs": [{"name": "esp32", "about": "ESP32 board of the rover", "tokens": 420, "loaded": False}, {"name": "kicad", "about": "KiCad rules", "tokens": 900, "loaded": True}], "folder": "~/kestrel/packs"}
        if what == "learn":
            return 200, {"failures": [{"text": "bash: the same kind of error 3 times in one answer: ModuleNotFoundError: No module named 'numpy'", "count": 4, "day": "2026-12-24"}, {"text": "you took the changes back with /undo", "count": 1, "day": "2026-12-20"}],
                         "tests": ["parser", "ring"], "rules": [{"text": "Before you finish, run the code with an empty input and with the largest one.", "test": "parser", "before": 1, "after": 3, "runs": 3}], "problem": None, "folder": "~/kestrel/learn"}
        if what == "schedule":
            return 200, {"tasks": self.tasks, "inbox": self.inbox}
        if what == "run":
            self.inbox = [r for r in self.inbox if r["file"] != a["name"]]
        if what in ("note", "dossier", "run"):
            return 200, {"html": md_html(f"# {a['name']}\n\nKept on 2026-12-20.\n\n- first point\n- second point with `code`\n\n```sh\nmake flash\n```")}
        return 400, {"error": "Unknown."}


K = Kestrel()

# Brings the page into a state that needs a click. Only here, never in the program.
DEV_JS = r"""
const q = new URLSearchParams(location.search), $$ = s => document.querySelector(s);
if (q.get('theme')) document.cookie = `kestrel-colours=${q.get('theme')}; path=/; samesite=strict`;
// For tests: `const` and `let` of app.js are not on `window`.
window.dev = () => ({ slots, listening, voice, below: below() });
// A still picture in place of the Tor window, as long as screen.js is not there.
addEventListener('load', () => { window.startScreen ||= (canvas, key) => {
  [canvas.width, canvas.height] = [1280, 800];
  const c = canvas.getContext('2d');
  c.fillStyle = '#dfe6ea'; c.fillRect(0, 0, 1280, 800); c.fillStyle = '#203a47'; c.font = '40px sans-serif'; c.fillText('The screen of Tor Browser stands here', 60, 120);
  document.body.dataset.screen = key;
  return () => { document.body.dataset.screen = 'ended'; };
}; });
const type = t => { const i = $$('#input'); i.focus(); i.value = t; i.setSelectionRange(t.length, t.length); i.dispatchEvent(new Event('input')); };
const row = t => [...document.querySelectorAll('#rows .row')].find(r => r.textContent.startsWith(t))?.click();
const inMenu = (...t) => { $$('#bird').click(); t.forEach((x, i) => setTimeout(() => row(x), 200 * (i + 1))); };
const word = t => [...document.querySelectorAll('#art-bar .word')].find(b => b.textContent === t)?.click();
const steps = { menu: () => inMenu(), model: () => inMenu('Model'), mode: () => $$('#mode').click(), chats: () => $$('#chats').click(), think: () => inMenu('Thinking'), more: () => inMenu('More'),
  del: () => $$('#shelf-list .chat:not(:has([aria-current])) .bin').click(), notes: () => inMenu('Notes'), dossiers: () => inMenu('Dossiers'), tasks: () => inMenu('Tasks'), skills: () => inMenu('Skills'), packs: () => inMenu('Packs'), learn: () => inMenu('Learning'), status: () => inMenu('Status'), files: () => type('look at @src'),
  goal: () => $$('#goal-open').click(), panel: () => $$('.made button').click(), code: () => { $$('.made button').click(); word('Code'); }, pages: () => [...document.querySelectorAll('.made button')].at(-1).click(),
  page: () => { [...document.querySelectorAll('.made button')].at(-1).click(); setTimeout(() => $$('.pages button').click(), 200); } };
addEventListener('load', () => setTimeout(() => (steps[q.get('ui')] || (() => {}))(), 500));
"""


def not_wav(b):
    """Why this is not 16 kHz, mono, 16-bit PCM, or None. As strict as the real one: one header of 44 bytes, true lengths."""
    if len(b) < 44 or b[:4] != b"RIFF" or b[8:16] != b"WAVEfmt " or b[36:40] != b"data":
        return "no WAV header"
    if struct.unpack("<IHHIIHH", b[16:36]) != (16, 1, 1, 16000, 32000, 2, 16):
        return "not 16 kHz, mono, 16 bits"
    if struct.unpack("<I", b[4:8])[0] != len(b) - 8 or struct.unpack("<I", b[40:44])[0] != len(b) - 44:
        return "wrong length"


class Base(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def answer(self, status, kind, body, csp=CSP, **more):
        body = body if isinstance(body, bytes) else body.encode()
        self.send_response(status)
        for k, v in {"Content-Type": kind, "Content-Length": str(len(body)), "Content-Security-Policy": csp, "X-Content-Type-Options": "nosniff", "Referrer-Policy": "no-referrer", "Cache-Control": "no-store", **more}.items():
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(body)

    def json(self, status, o):
        self.answer(status, "application/json", json.dumps(o, ensure_ascii=False))


class App(Base):
    def do_GET(self):
        u = urlsplit(self.path)
        a = {k: v[0] for k, v in parse_qs(u.query).items()}
        if u.path == "/":
            if "scene" in a:
                K.scene(a["scene"])
            page = open(os.path.join(PAGE, "index.html")).read()
            if a:
                page = page.replace('<script src="/app.js"', '<script src="/dev.js"></script>\n<script src="/app.js"')
            return self.answer(200, "text/html; charset=utf-8", page, **{"Cross-Origin-Resource-Policy": "same-origin"})
        if u.path == "/dev.js":
            return self.answer(200, "text/javascript", DEV_JS)
        if u.path == "/dev/wav":             # the last sound that was written down
            return self.answer(200, "audio/wav", K.wav)
        if u.path == "/dev/posts":           # what the page sent, for tests
            out, K.posts = K.posts, []
            return self.json(200, out)
        kinds = {"/app.js": "text/javascript", "/screen.js": "text/javascript", "/voice.js": "text/javascript", "/terminal.js": "text/javascript", "/style.css": "text/css", "/icon.svg": "image/svg+xml"}
        if u.path in kinds:
            return self.answer(200, kinds[u.path] + "; charset=utf-8", open(PAGE + u.path, "rb").read())
        if self.headers.get("X-Kestrel-Key") != KEY:
            return self.json(401, {"error": "The key is missing or wrong."})
        if u.path == "/api/get":
            return self.json(*K.get(a.get("what"), a))
        if u.path == "/api/events":
            return self.events()
        self.json(404, {"error": "Not found."})

    def events(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Security-Policy", CSP)
        self.send_header("Connection", "close")
        self.end_headers()
        q = []
        with K.lock:
            q.append(f"data: {json.dumps(K.full(), ensure_ascii=False)}\n\n".encode())
            q.append(b'data: {"t":"blocks","from":999,"blocks":[{"k":"note","text":"twice"}]}\n\n')   # as the real server can do
            K.streams.append(q)
        last = time.time()
        try:
            while q is not None and q in K.streams:
                if q:
                    raw = q.pop(0)
                    cut = len(raw) // 3          # split anywhere, also inside a character
                    self.wfile.write(raw[:cut]); self.wfile.flush()
                    self.wfile.write(raw[cut:]); self.wfile.flush()
                    last = time.time()
                elif time.time() - last > 15:
                    self.wfile.write(b": hi\n\n"); self.wfile.flush()
                    last = time.time()
                else:
                    time.sleep(0.01)
        except OSError:
            pass
        with K.lock:
            K.streams = [x for x in K.streams if x is not q]
        self.close_connection = True

    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("Content-Length") or 0))
        u = urlsplit(self.path)
        if self.headers.get("Origin") != APP:
            return self.json(403, {"error": "Wrong origin."})
        if u.path == "/dev/rev":                 # a style of clock.html changed
            K.artifact("a1", "clock.html", "html", K.content["a1"])
            return self.json(200, {})
        if u.path == "/dev/drop":                # cuts all event streams
            with K.lock:
                K.streams = []
            return self.json(200, {})
        if u.path == "/api/login":
            ok, K.once = json.loads(body).get("code") == K.once, None
            return self.json(200, {"key": KEY}) if ok else self.json(403, {"error": "This link was used already."})
        if self.headers.get("X-Kestrel-Key") != KEY:
            return self.json(401, {"error": "The key is missing or wrong."})
        if u.path == "/api/do":
            return self.json(*K.do(json.loads(body)))
        if u.path == "/api/transcribe":
            why = not_wav(body) if self.headers.get("Content-Type") == "audio/wav" else "not audio/wav"
            K.wav = body
            K.posts.append({"wav": len(body), "why": why})
            if not K.s["voice"]:
                return self.json(409, {"error": "Speech is not set up. Set KESTREL_WHISPER_CLI to the program whisper-cli and KESTREL_WHISPER_MODEL to a model file, then start kestrel again."})
            time.sleep(6 if K.hears == "slow" else 0.4)
            said = {"409": "Another recording is being written down.", "413": "too long", "415": "not a WAV", "422": "nothing was understood"}.get(K.hears)
            if why or said:
                return self.json(int(K.hears) if said else 415, {"error": said or why})
            return self.json(200, {"text": "Which capacitor do I need for one kilohertz?"})
        if u.path == "/api/upload":
            name = parse_qs(u.query)["name"][0]
            K.posts.append({"upload": name, "size": len(body)})
            return self.json(200, {"upload": "u1", "image": name.endswith((".png", ".jpg")), "token": f'@"/tmp/kestrel-mock/{name}"'})
        self.json(404, {"error": "Not found."})


class Preview(Base):
    def do_GET(self):
        m = re.match(r"/(\w+)/(\d+)/$", unquote(urlsplit(self.path).path))
        try:
            c = K.content[m[1]][int(m[2]) - 1]
            a = next(x for x in K.s["artifacts"] if x["id"] == m[1])
        except (TypeError, KeyError, IndexError, StopIteration):
            return self.answer(404, "text/plain", "Not found.", PREVIEW_CSP)
        kind = {"svg": "image/svg+xml", "image": "image/png"}.get(a["kind"], "text/html; charset=utf-8")
        if a["kind"] == "markdown":
            c = md_html(c)
        self.answer(200, kind, c, READER_CSP if a["kind"] == "webpage" else PREVIEW_CSP, **{"Access-Control-Allow-Origin": "null"})


if __name__ == "__main__":
    ThreadingHTTPServer.daemon_threads = True
    preview = ThreadingHTTPServer(("127.0.0.1", PORT + 1), Preview)
    threading.Thread(target=preview.serve_forever, daemon=True).start()
    print(f"{APP}/#k={KEY}", flush=True)
    try:
        ThreadingHTTPServer(("127.0.0.1", PORT), App).serve_forever()
    except KeyboardInterrupt:
        pass
