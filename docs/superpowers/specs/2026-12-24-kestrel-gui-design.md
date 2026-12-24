# kestrel gui: design and contract

Goal: everything the TUI does, in a browser window, plus a side panel ("artifact") that shows what Qwen made. Same agent, same `App` state, same slash commands; only the front end differs. Approved by the owner on 2026-12-24.

## Global constraints

- All rules of AGENTS.md hold: laptop mode has full access and no OS sandbox; dark web only in the VM; nothing from the VM modes reaches laptop tools, the disk or a cloud; approvals are never weakened or auto-answered; single agent, single slot.
- No new crates. HTTP is hand-written on `std::net`. JSON through `json.rs`. No build step, no framework, no CDN: the page is plain HTML/CSS/JS embedded with `include_str!` and works offline.
- The TUI must behave exactly as before; all present tests stay green. `cargo test --offline` and `cargo clippy --offline --all-targets -- -D warnings` pass.
- Style of the code: short comments that say why, plain words, tests next to the code (`mod tests`), files under about 500 lines.
- No personal data, no `/home/aman`, no `/mnt/shared` in new code or docs. The repo is public.

## Start and stop

`kestrel gui [OPTIONS]` (first word, like `deep`). All options that work without a prompt work with it; prompt words are an error. `--no-open` only prints the address. The model starts first (as in the TUI), then the page opens through `xdg-open`. Ctrl-C, SIGTERM, a closed terminal or "Quit" in the page end it through the same clean-up as the TUI. Closing the tab does not stop it; the printed address opens it again.

## Security

kestrel can run commands, so whoever controls the page controls the laptop.

1. Two listeners, both on `127.0.0.1` with a free port: the **app** server and the **preview** server (its own origin, for what Qwen made).
2. A session key: 32 random bytes from `/dev/urandom` as hex. Every `/api/*` request needs it in the header `X-Kestrel-Key`, compared in constant time. No cookies (they are shared between ports). `/`, `/app.js`, `/style.css`, `/icon.svg` hold no secrets and need no key.
3. An opened address stays in the browser's history and the arguments of `xdg-open` are visible to all, so no address holds the key. It carries a one-time code: `http://127.0.0.1:PORT/#c=CODE`, valid once and for 2 minutes. `xdg-open` gets a private file (0600, in `$XDG_RUNTIME_DIR`, removed at the end) that goes on to it. The page swaps it with `POST /api/login {"code":…}` (the only `/api` call without a key) for `{"key":…}`, keeps the key in `sessionStorage` and removes the fragment. The terminal prints one such address at the start and a new one for each Enter.
4. Every request: `Host` must be exactly `127.0.0.1:PORT` (else 421: DNS rebinding). `Origin`, if present, must be the app origin; `Sec-Fetch-Site`, if present, must be `same-origin` or `none`, except for a navigation of a tab to `/`. POST must have an `Origin` and `Content-Type: application/json` or `application/octet-stream`. No CORS headers on the app server.
5. App headers: `Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self' blob: data: PREVIEW; media-src PREVIEW; frame-src http://127.0.0.1:* http://localhost:*; frame-ancestors 'none'; base-uri 'none'; form-action 'none'`, `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`, `Cross-Origin-Resource-Policy: same-origin`, `Cache-Control: no-store`, `X-DNS-Prefetch-Control: off` (both servers: else the browser looks up the host of every link without a click). So: no inline script or style attribute in the page (`el.style.x = …` from JS is fine).
6. Limits: header 16 KB, JSON body 1 MB, upload 20 MB, 64 connections (when they are used up, the oldest that has not shown the key is ended), 10 s to send a request. Bad input gives 4xx, never a panic (release builds abort on panic).
7. Text of the model, the web and files is untrusted: the server sends HTML only from `html.rs`, which escapes everything; the page puts all other text in with `textContent`.
8. Preview server: `GET /ID/VERSION/` and files below it. ID is 16 random bytes as hex, so a page cannot guess others. Header `Content-Security-Policy: sandbox allow-scripts allow-forms allow-modals allow-pointer-lock allow-downloads; default-src PREVIEW 'unsafe-inline' 'unsafe-eval' data: blob:; form-action 'none'; base-uri 'none'` (PREVIEW spelled out as `http://127.0.0.1:PORT`), so a preview has no internet and no access to the app. One gap: `webrtc 'block'` is in the policy, too, but browsers based on Firefox do not know it, so a script in a preview can still send something out over WebRTC there. PDFs come without the `sandbox` directive, because PDF viewers do not run in it. Same `Host` check, `nosniff`, `no-referrer`, `Access-Control-Allow-Origin: null`.

## Files (tui/src/gui/) and owners

| File | Task | What |
|---|---|---|
| `mod.rs`, `wire.rs`, `api.rs`, plus `cli.rs`, `main.rs`, `ui/` | core | the loop, state → JSON, requests → `App` |
| `http.rs` | http | both servers, checks of 2–6, event stream |
| `artifacts.rs`, plus `opener.rs`, `agent/mod.rs` | artifacts | what Qwen made; answers of the preview server |
| `html.rs` | html | Markdown → safe HTML |
| `page/` | page | `index.html`, `app.js`, `style.css`, `icon.svg` |

The signatures in the skeleton are the interfaces between the tasks. Private things may be added; a public signature changes only with a note in the report.

## Wire contract

All JSON. Errors: status 4xx with `{"error":"text for the user"}`. All times are seconds.

### `GET /api/events` — event stream

`text/event-stream`, read by the page with `fetch` (EventSource cannot send the header). Each message is `data: JSON\n\n`; a comment `: hi` every 15 s. First message on each connection is a full state:

```
{"t":"state",
 "model":"gsq","engine_ok":true,"no_model":false,"abliterated":false,
 "mode":"chat",                 // chat|auto|direct|web|dark
 "profile":"auto",              // auto|plain|short|deep
 "think":"auto",                // auto|off|low|normal|high
 "tools":"full",                // full|readonly|web|none
 "computer_use":true,"low_ram":false,"cwd":"/path","user":"Sam",
 "busy":false,"busy_secs":0.0,"switching":null,       // or the name of the model that starts
 "stopping":false,              // kestrel is on its way out
 "context":{"used":12345,"limit":131072},"speed":98.1,   // null before the first answer
 "undo":2,"turns":5,
 "confirm":null,                // or {"id":7,"text":"…"}: a question of kestrel that needs yes or no
 "blocks":[BLOCK…],
 "artifacts":[ARTIFACT…],
 "preview":"http://127.0.0.1:PORT"}
```

Later: `{"t":"state", …only the changed keys…}` (never `blocks` again, except after a reconnect), `{"t":"blocks","from":N,"blocks":[…]}` (replace everything from index N on; N may be 0 and the list empty), `{"t":"open","artifact":"ID"}` (show it in the panel now), `{"t":"bye"}` (kestrel has ended). At most about 12 messages a second.

BLOCK, by `k`:
```
{"k":"user","text":"…"}
{"k":"stage","label":"…","state":"running|done|failed|stopped"}
{"k":"step","text":"$ ls","ok":true,"artifact":"ID"}   // a tool step; artifact only if the step made or showed one
{"k":"log","text":"…"}                       // passing status line
{"k":"thinking","text":"…","secs":3.2}       // secs null while it thinks
{"k":"answer","html":"…","md":"…"}           // md only when finished
{"k":"diff","text":"unified diff"}
{"k":"error","text":"…"}  {"k":"note","text":"…"}
```

ARTIFACT:
```
{"id":"hex","name":"clock.html","path":"/dir/clock.html",   // path null for a snippet from the chat
 "kind":"html|svg|image|pdf|markdown|code|text|csv|audio|video|server|webpage",
 "versions":3,                 // 1..=versions; the newest is what is on the disk
 "size":1234,"net":false,      // net: the file loads things from the internet, which the preview blocks
 "url":null}                   // kind server only: http://127.0.0.1:8000/
```
Frame or image address: `PREVIEW/ID/VERSION/` for the thing itself, `url` for a server.

### `POST /api/do` — one action, answer `{"ok":true}` or an error

```
{"do":"send","text":"…"}             // a prompt or a slash command, exactly as typed into the TUI; 409 while busy
{"do":"see","image":"UPLOAD","question":"…"}   // like /see FILE
{"do":"stop"}                        // Esc
{"do":"confirm","id":7,"yes":true}   // 409 if that question is gone or appeared less than 0.7 s ago (yes only)
{"do":"resume","name":"CHAT"}        // opens a saved chat with all its turns shown
{"do":"new"}                         // /clear
{"do":"delete_chat","name":"CHAT","mark":"…","files":[0,2]}   // name, mark and ids from chat_files; answers {"ok","text","kept":[{"path","why"}]}; 409 if the chat has changed or Qwen works in it
{"do":"note_forget","name":"…"}  {"do":"dossier_save","name":"…"}
{"do":"schedule","cmd":"pause|resume|delete|run","name":"…"}
{"do":"snippet","lang":"html","text":"…"}      // answer {"id":"ID"}: a code block of an answer as artifact; laptop mode only
{"do":"open_outside","artifact":"ID"}          // in the user's own browser or app
{"do":"quit"}
```

### `GET /api/get?what=…` — data for menus and panels

```
models     {"models":[{"name","description","abliterated","server":false,"ctx":131072}],"skipped":[{"name","why"}],"default":"gsq"}
chats&q=   {"chats":[{"name","time":"2026-12-24 10:11","title","turns"}]}     // up to 60, newest first or best match
chat_files&name= {"name","title","mark","list":"all|part|none","code":true,"files":[{"id":0,"path":"…","why":null}]}   // what the chat made; no name: the open one; why: it must stay; code: an answer shows html or svg code
files&q=   {"files":[{"path":"src/main.rs","token":"@src/main.rs"}],"partial":false}      // up to 12; laptop mode with all tools only, else 403
notes      {"text":"list as in /memory","notes":[{"name","about"}],"folder":"…"}
note&name= {"html":"…"}
dossiers   {"dossiers":[{"name","about"}]}
dossier&name= {"html":"…"}
schedule   {"tasks":[{"name","when","state","tools","paused"}],"inbox":[{"file","time","name"}]}
run&name=FILE {"html":"…"}           // marks it as read, never goes to Qwen
status     {"text":"…"}              // the line of /status
source&artifact=ID&version=N {"text":"…","lang":"html"}      // for the code view; 415 for binary files
```
Memory, dossiers, chats and schedules follow the rules of their slash commands (laptop mode, `--tools`); a refusal is 403 with the same words.

### `POST /api/upload?name=photo.png` (octet-stream) → `{"upload":"ID","image":true,"token":"@\"/tmp/…/photo.png\""}`

Kept in a private temp folder (0700) that goes away at the end. Images are used with `see`, other files by putting `token` into the text. Laptop mode with all tools only, else 403.

## Artifacts

- `write` and `edit` of a previewable file, `open_result`, and previewable files made in this session whose path stands in the final answer become artifacts. In `kestrel gui`, `open_result` shows the file or server in the panel instead of calling `xdg-open`. Without the GUI nothing changes.
- A changed text file (up to 1 MB) keeps up to 20 versions.
- The preview serves the artifact's folder for relative links: files made in this session, and other files only with a style, script, font, picture, audio or video ending; no hidden files, nothing outside the folder (symlinks resolved), and never from the home folder or one above it except files made in this session.
- HTML and SVG open the panel by themselves when finished; other kinds get a line with their name in the chat, unless Qwen called `open_result`.
- The list belongs to the chat: `/clear`, `/resume` and leaving laptop mode empty it. In the VM modes `snippet` is refused, and nothing but the pages below is shown: text of the dark web must never run in the user's browser.

## Pages that the VM read (added on the owner's wish)

The owner wants to see the web and dark web pages of a VM research in the side panel, while everything still runs in the VM.

- Source: only `page_texts.jsonl` of a job whose gate passed and that was approved, the same texts the answer is written from. No new export, no new file from the VM, no picture, no HTML, no script of the page. Nothing is fetched on the host.
- `turn/research.rs` sends `TurnEvent::Pages` just before the answer is written: per page its address, text, and the quotes of the notes from that page. The TUI ignores it.
- `Artifacts::pages(Vec<(String, String, Vec<String>)>)` (address, text, quotes) adds them as kind `webpage`: `path` is the address, `name` a short title (first line of the text or the host), one version, `net` false. A page read again replaces the old one. They live in memory only and go away with `/clear` and with every change between laptop and VM modes.
- The preview serves them as reader pages built by kestrel: everything escaped, paragraphs and headings by simple rules, quotes that the notes used marked with `<mark>`, the address as plain text on top. Content-Security-Policy: `sandbox; default-src 'none'; style-src 'unsafe-inline'; form-action 'none'; base-uri 'none'` (no scripts at all). The frame has `sandbox=""`.
- `open_outside` is refused for them. `source` gives the plain text.
- Addresses are never links in answers of the VM modes: a click would open them in the normal browser, from the user's real IP. `html::render_no_links` shows each as `<span class="address">…</span>`; the page makes such a span a button that shows the page in the panel if there is a `webpage` with that `path`, otherwise a click copies the address. `html::render` also never links to a `.onion` host.
- The panel does not open by itself for them; the chat shows one line "N pages read", which opens a list.

## Tor window (added and approved by the owner)

The owner can open an address from VM research in the real Tor Browser. It runs in a throwaway VM of its own; its screen is shown in the side panel. The text pages above stay the default.

**Border.** The VM is a normal `cachy` session with `network = "tor"`, `model = false`, no imports from the laptop, no exports, no shared clipboard, deleted after use. No change to the launcher's isolation: the screen comes out through the existing `serve` port (`net/svc.py`), as the RFB (VNC) protocol from an X server inside the guest. Out come only pixels, in go only keys, pointer and the address. Everything from the guest is untrusted: sizes and lengths are checked, server cut text and bell are ignored, pixels are drawn on a canvas and never decoded as an image format. Qwen has no tool for it, gets nothing from it, and nothing of it is saved. Only one such VM at a time. Rules of ADR 0012 stay: Tor only, fail closed.

**Who may open it.** Only a click of the user in a VM mode (auto, direct, web, dark), after a question in the panel ("Open in Tor?"). Only `http` and `https` addresses without control characters, user info or a port other than 80 and 443, at most 2048 bytes. The address goes into the VM as data, never through a shell.

**Defaults.** Tor Browser's security level "Safest" (no scripts) and no pictures. The panel has the switches "Pictures" and "Scripts"; changing one opens the page again with the new setting. Nothing filters pictures, and the question says so.

### Program `bin/cachy-tor` (Python, next to `bin/cachy`)

```
cachy-tor check                      exit 0 and {"ready":true}, or 1 and {"ready":false,"why":"…"}   # image there, trusted, KVM, Tor service
cachy-tor run [--pictures] [--scripts] [--size WxH]
```
`run` reads commands as JSON lines on stdin and writes JSON lines on stdout, nothing else (logs go to a file in the runtime folder):
```
in:   {"open":"http://…"}   {"pictures":true}   {"scripts":false}   {"stop":true}      # end of stdin = stop
out:  {"state":"starting","text":"Starting the Tor VM"}  {"state":"ready","socket":"/run/user/…/svc.sock","width":1280,"height":800}
      {"state":"open","url":"…"}  {"state":"error","text":"for the user"}  {"state":"ended"}
```
It deletes the VM however it ends (signal, killed parent, crash: leftovers go at the next start). `socket` is a Unix socket that only the user can reach; each connection is one RFB session, no password.

### kestrel

`gui/tor.rs` runs that program and is the RFB client; the page gets ready rectangles.
```
POST /api/do  {"do":"tor_open","url":"…","pictures":false,"scripts":false,"width":1280,"height":800}
              {"do":"tor_set","pictures":true,"scripts":false}   {"do":"tor_close"}
              {"do":"tor_input","events":[["m",x,y,buttons],["k",keysym,down]]}        // at most 256; not through the loop thread
GET /api/tor  binary stream, one reader (a new one ends the old one): messages of
              u8 kind, u32 length (big endian), body
              kind 1 size: u16 width, u16 height      kind 2 rectangle: u16 x, y, w, h, then w*h*2 bytes RGB565 little endian
              kind 3 copy: u16 x, y, w, h, from_x, from_y
              kind 0 nothing, every 10 s
state message: "tor": null | {"state":"starting|ready|error","text":"…","url":"…","pictures":false,"scripts":false}, "tor_ready": true if `cachy-tor check` passed
```
Backpressure: ask the guest for the next update only when the last one has been written to the page. Hidden panel: no updates. Leaving the VM modes, `/clear`, quit and a closed kestrel stop the VM.

### How the page uses it

- Load `/screen.js` before `app.js`. The page needs one `<canvas tabindex="0">` in a box with a size of its own (`#stage`); the canvas is scaled to fit the box, one pixel for one where it can.
- `end = startScreen(canvas, key, onState)` while `tor.state` is `ready` and the canvas is seen; `end()` when it is not (another tab, hidden panel, any other state). `end()` stops the updates and lets go of all keys; the VM stays, and a new `startScreen` gets the full picture. It may also be called while the VM starts: the stream then waits. Behind it is `TorScreen` with `start`, `stop`, `pause`, `resume`.
- `onState` gets `{screen:'connecting'|'on'|'off', why}`, `{size:[w,h]}` and `{focus, keys}`. `why`: `closed` (no VM), `key`, `lost` (8 tries failed), `elsewhere` (another tab has it, kestrel gives out one stream only). A click on the canvas tries again. `keys` is true when Esc twice left the canvas: the page then moves the focus to its bar.
- The canvas takes every key but those the user's browser needs (Ctrl+Shift+…, Ctrl+T/N/W/Q/Tab/digits, F11, F12, the Super key). It never uses the clipboard.
- Host names in other alphabets are refused; `new URL(address).href` gives the `xn--` form. `width` and `height` are brought into 640x480 to 2560x1600. `tor_open` while a VM runs opens the address in that VM. `tor_set` answers 409 when there is none, `tor_input` 409 without a stream and 429 when a part was too much.
- `state: "error"` keeps `url` and the switches, so "Try again" is the same `tor_open` once more. `tor_close` takes the error away.
