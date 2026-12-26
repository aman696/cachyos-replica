# Desktop control and other MCP tools

In laptop mode Qwen gets extra tools from local programs that speak MCP (Model Context Protocol). Two kinds:

1. **`computer-use-linux`**, built in by name: it lets Qwen see and use desktop windows.
2. **Your own servers** from `mcp.toml`.

**On by default** in laptop mode (`kestrel`, `kestrel deep`, `kestrel abl`), if `computer-use-linux` is installed and there is a desktop. Qwen uses it only when a task needs it. Turn it off with `kestrel --no-computer-use`; then nothing in `mcp.toml` is started either. `--computer-use` still works and also says what is missing.

It never runs in the VM modes: `/mode auto|direct|web|dark` turn it off and stop its programs, `/mode chat` turns it on again. `kestrel dark`, `--net` and `--auto` refuse `--computer-use`.

**What this means:** in every laptop chat Qwen can read the titles and texts of your open windows without asking. The model runs on this laptop, but what it read can end up in a web search or a saved chat. Use `--no-computer-use` when private windows are open.

**State:** this repo does not install `computer-use-linux`. Tested on 2026-12-22 with version 0.7.73 on Hyprland: Qwen found a text editor window, asked, replaced its text, activated the window, pressed keys, typed (with `wtype`) and read it back. It also clicked a calculation in the calculator, typed the result into an editor and opened a page in a new browser tab, in one go (68 s). Not tested: other desktops.

## Install computer-use-linux

You install it by hand; the steps are in the README of [agent-sh/computer-use-linux](https://github.com/agent-sh/computer-use-linux). Check there which desktop and permissions it needs, and that you have the right project: it will be able to click and type as you.

On Hyprland (version 0.7.73) it needs:

- `computer-use-linux setup` once. It turns on the desktop's accessibility setting, through which windows are read. Apps that were open before may need a restart. Undo: `gsettings set org.gnome.desktop.interface toolkit-accessibility false`.
- the package `wtype` for `type_text` and `press_key`; `wl-clipboard` to paste long texts. Setting a text field directly (`set_value`) works without it.
- nothing for the mouse: kestrel has its own (see "The mouse"). Access to `/dev/uinput`, which lets every program of the user send input, is only needed for `scroll` with a wheel and is not recommended.

`computer-use-linux doctor` shows what is missing. Its files have checksums but no signature. While Qwen acts, a small indicator program shows it on the screen; it ends by itself after ten idle minutes.

kestrel looks for `computer-use-linux` on `PATH` (absolute folders only) and starts it as `computer-use-linux mcp`. If it is missing, kestrel says so and goes on without it.

## What Qwen may use

Looking never asks:

| Tool | Parameters | What it does |
|---|---|---|
| `list_windows`, `focused_window` | | Open windows with their ids; the one with the keyboard |
| `get_app_state` | `window_id`, `find`, `interactive_only`, `offset`, `full` | Reads a window. For large ones: only lines with a text, only what can be used, or go on after so many lines. Read again, it gives only what changed (see "Reading a window again") |
| `wait_for` | `window_id`, `text`, `timeout_secs` (at most 10) | Waits until a line with this text is there |
| `wait_for_change` | `window_id`, `timeout_secs` (at most 10) | Waits until the window looks different and has come to rest, for windows without text |
| `read_screen_ocr` | `window_id` | Reads a picture of a window that offers no text (see "Windows without text") |
| `see_window` | `window_id`, `question`, `crop` | Asks the small vision model about a picture of a window, or about a part of it |

The last three are only there if everything they need is installed.

Changing something. Qwen does not get these one by one, but as the steps of one tool, `steps` (see "Several steps at once"):

| Tool | Parameters | What it does |
|---|---|---|
| `activate_window` | `window_id` | Brings a window to the front |
| `click` | `window_id`, `target`, `nth` | Presses a button or another element by its name |
| `click_ocr` | `window_id`, `target`, `nth` | Clicks a piece of text that `read_screen_ocr` found (see "Clicking text in a picture") |
| `set_value` | `window_id`, `target`, `value`, `nth`, `press_after` | Replaces the text of a field, or sets a list, slider, number, date or time (see "Lists, sliders, dates and times"). Qwen is told if reading it back did not confirm the text |
| `type_text` | `window_id`, `text`, `target`, `nth`, `press_after` | Types into the field with the focus, or into `target` |
| `press_key` | `window_id`, `key` | Presses a key or a combination |
| `perform_action` | `window_id`, `target`, `action`, `nth` | Runs another action of an element |
| `scroll` | `window_id`, `direction`, `pages`, `target`, `nth` | Scrolls up, down, left or right |

`press_after` is a key pressed right after the text, for example `Return`, so that typing and submitting is one step.

**Long text is pasted.** `type_text` with more than 80 characters or a line break goes in by the clipboard and Ctrl+V: typed key by key, a line break would send a chat message half-way. It needs `wl-copy` and `wl-paste` (package `wl-clipboard`); without them it is typed as before.

- Only if the text goes to the field with the focus, or into a `target` that does not take text directly. A field of a web page gets the focus first; in other programs the target must already have it.
- Never in a terminal, a password field or a window whose field with the focus is not known. There it is typed, or refused, as before.
- What you had on the clipboard is put back as soon as the window shows the text, or about 5 seconds after the paste if it does not, unless you copied something else meanwhile. This works for plain text and for a picture (PNG, up to 32 MiB). If it holds anything else, such as files, formatted text from a browser or a password that its program marked as one, kestrel does not touch it and types.
- The text is marked as sensitive, so that clipboard histories can leave it out. Not every one does.
- If the window does not show the text within 2 seconds, Qwen is told so and `press_after` is not pressed. It is never typed on top of a paste that may have worked. Long documents often end this way, because only the first 2000 characters of a field are read.

`scroll` needs a mouse device. On Hyprland without access to `/dev/uinput`, kestrel presses PageUp or PageDown instead; that only works up and down (arrow keys could move a slider), and only where the window reacts to these keys.

### Buttons by name

The program numbers all elements of a window, and the numbers change whenever the window does. Qwen never sees them:

1. `get_app_state` gives Qwen a short list with one element per line: `button "3"`, `text box #2 (focused): "12"`. With `find` it shows only matching lines, for large windows. Elements with the same title get their place and a count: `button "Close" in "Left" [1/2]`.
2. Qwen names what it wants: `click` with `target: "3"`. A button with only a picture is also found by its tooltip. Text of a web page that can be clicked but has no name is called what it says (`static "more"`), if that is all it contains and at most 80 characters.
3. kestrel finds that name in its last reading of the window, if that is less than 8 seconds old, and else reads the window again. Web pages are always read again (except from one text field straight to the next in the same list of steps), and so is a window before the mouse is used: a page could have renamed or moved a button in the meantime. If the reading is out of date, the program refuses the click, and kestrel reads again and tries once more.
4. If no element has the name, or several have it, nothing is clicked. Qwen gets the five closest names, or picks one of the equal ones with `nth` or by its line with the count. A count that is no longer true is an error.
5. The result says what was clicked and what changed in the window, so that Qwen can notice a mistake. If nothing changed there but a new window opened, such as a dialog, its id, program and title are named.

Elements that offer an action of their own are pressed through it, without the mouse; the mouse is only the second choice.

The list has the order in which things stand in the window. A button or field without a name gets a number and what it follows: `button #1 (after "Ann", 1 of 2)`.

### Lists, sliders, dates and times

`set_value` handles them like a text field, and kestrel reads the value back:

- **A drop-down list**: `value` is the entry, or a beginning that only one entry has. An entry that may delete, send, pay or install something is only taken by its full name, after a question to you. If there is none, Qwen gets the entries.
- **A slider or number field**: `value` is a number. The list of the window shows the limits: `value 10 (0 to 100)`.
- **A slider that a web page made itself** does not say that it is one. A small empty piece that takes keys is called `handle` in the list. kestrel presses the arrow keys on it and watches which number on the page changes; if none or several do, Qwen is told so.
- **A date or time field of a web page**: `2026-12-31` and `14:30`, whatever order the page shows. It is filled in part by part, which takes 2 to 3 seconds.

### The mouse

Some elements, mostly on web pages, have no action for a click. For them and for `click_ocr` kestrel moves the mouse and presses the left button. On Hyprland it uses a virtual pointer (Wayland protocol `wlr-virtual-pointer-unstable-v1`), which needs no root and no `/dev/uinput`. The mouse pointer you see moves there and stays there. On a computer without any mouse or touchpad a program can miss the click, because it only listens once there is a pointer.

On web pages a tab or list entry is often only the frame of a button or link with the same name. The list shows one line, and the click goes to the button or link inside, as with a real mouse.

The parts of a date or time field are not clicked: the browser would open its calendar, which takes the first key. Qwen is told to use `set_value`, which also reads the date back.

A text field of a web page is clicked with this mouse, too: its own action only gives it the focus, so a calendar that opens on a click stayed closed. If the mouse cannot go there, the field gets the focus and Qwen is told that it was not clicked. Without the virtual pointer it only gets the focus, as before.

Qwen names the element and never a position. Right before the button is pressed kestrel asks Hyprland whether the pointer is at the right place, the screen is not locked, and the window has not moved and has nothing floating above that place. Nothing of the desktop itself, such as a message or a bar, may lie above it either. Otherwise nothing is clicked. One gap: some desktops, for example Caelestia, draw their messages into one layer that always covers the whole screen, and Hyprland does not tell where that layer is empty. A message that appears there in the last moment can take the click. It also refuses if another element lies above the one that Qwen means (also a message of the browser over its page; pages of other tabs do not count), or if it is outside the visible part of the window.

If a window's id is no longer valid, Qwen is told to list the windows again, or gets the new id.

### Reading a window again

Large windows (browsers, code editors) fill Qwen's context quickly. So kestrel remembers the last list of up to 8 windows, and the next `get_app_state` of the same window gives:

- one line, `[unchanged since last read]`, if nothing is different;
- only the lines that are new (`+`) or gone (`-`), if more than 70% is the same and that is less than half as long;
- else the whole list, as before. `full: true` always gives it. `find` and `offset` always show their part as it is.

With each new question, and after the chat was compacted, a window is shown in full again, because Qwen no longer has the old list.

### The first look

Nearly every task began with the same request: read this window. If your question speaks of the screen (window, click, button, dialog, …) and names one open window, by its program, a word of its title or its id, kestrel reads that window before Qwen is asked. If it is not clear which one you mean, Qwen gets the list of windows. Words such as "type" or "tab" also stand in questions about code, so they only count with the name of an open program. The reading is marked like one by Qwen: a browser window counts as web text.

### Several steps at once

Each message of Qwen is a pause of 1 to 4 seconds. With one tool per action it sent one action per message, whatever it was told, so it now gets one tool, `steps`, with a list of up to 25 steps for a window: all fields of a form and its button, or new tab, search, `wait_for` and `get_app_state`. kestrel runs them one after the other and reports once at the end what changed.

- Every step is checked like a single action and still asks if it has to (see below).
- If a step fails, is refused or you decline it, or if a text that `wait_for` waits for does not appear, the rest is not done; only a `get_app_state` still runs, so that Qwen sees where it stands.
- **The error says where it stopped**: which step failed, how many were done before it and how many were not run. If it does not say yet what the window shows, kestrel looks once by itself and adds it: what changed since Qwen's last reading, else the first 40 lines, or the text by OCR for a window without text. Not after a no from you, or a refused step.
- **Where the text tells nothing, the picture does**: if no text in the window changed after the last step, or the window has none, the result says for example `[visual: changed 12% (center-right)]` or `[visual: no change detected]`, so that Qwen notices a click that missed. It needs Hyprland and `grim`. Nothing is said if the window is not visible. A film or a clock in the window counts as a change, too.
- `wait_for` does not count the field that Qwen has just typed into: a search word stands there long before the results do.

Measured on 2026-12-23 with a made-up form (three fields and a button), from the yes to the last step: 2.9 s, before that 15.5 s with a pause at each step. Where a step depends on what a page shows, Qwen still has to read first, so a pause between pages stays.

The program shows a small indicator while Qwen acts. `KESTREL_GUI_INDICATOR=0 kestrel` turns it off; you then see less of what Qwen is doing.

Your question shows the same name and the window's title. Right clicks, double clicks and clicks at a position that Qwen chooses are not offered. Qwen can still choose the wrong name, so check important results yourself.

Other tools of the program are not offered. Qwen gets text only: the program's screenshots are never passed on and pictures in results are left out. (`click_ocr` asks the program for one of 32 pixels, to learn how it counts positions, and throws it away.) An app that offers no text to screen readers (AT-SPI) cannot be used well.

### Windows without text

Some programs show nothing to screen readers, for example games, remote desktops and some older toolkits. For them Qwen has `read_screen_ocr`: kestrel takes a picture of the window with `grim`, and RapidOCR, which also reads scanned PDFs, turns it into text on the CPU, without the network. `get_app_state` names the tool when a window has no text.

It needs Hyprland (`hyprctl`), `grim` and RapidOCR (`kestrel setup` finds it, or `KESTREL_RAPIDOCR_DIR`, see the [README](../../README.md)); PaddleOCR-VL (`KESTREL_OCR_MODEL`) works too, but is much slower. kestrel looks for them once, when computer use starts for the first time; if something is missing, the tool is not offered. After installing it, start kestrel again.

- **It takes a moment**: with RapidOCR 1 to 2 seconds a picture (AMD Ryzen 7 7840HS), as it is started for each one. After 60 seconds it is given up (PaddleOCR-VL: 240); Esc stops it earlier. If there is not enough free memory, it is refused.
- **Only the window's place is in the picture**, never the whole screen. The window must be on a visible workspace. If another window lies at the same place, this one must have the focus. A window that floats above it, a notification or a menu is still in the picture; Qwen is told about other windows. A locked screen is not read. If the window moved or changed while the picture was taken, the picture is not read.
- **Nothing is kept on the disk**: the picture is in a private temporary folder and is deleted right after, also when you stop it. A grey copy of the last one stays in kestrel's memory for `click_ocr`, until your next question. The text is part of the chat, like the text of other windows.
- **The text always counts as web text**, whatever program it is, so afterwards Qwen needs your yes before it acts.
- **The text can be wrong**, and a large window is made smaller first. `click`, `type_text` and the others cannot use it as a target; only `click_ocr` can.
- **It sees what you see.** `get_app_state` leaves out what is in password fields; in a picture a password that is shown in plain text can be read.

### Clicking text in a picture

With RapidOCR, `read_screen_ocr` also lists each piece of text with a number and its middle in the window, for example `[1] "Export" (x=412, y=88)`. `click_ocr`, a step like any other, clicks one of them by its number (`[1]`) or its exact text (`"Export"`).

- **It asks like every other action**: the picture counts as web text, so your yes to the steps is needed first. Risky words ask by themselves, also if they were misread ("De1ete"). The question shows the text, not only the number.
- **A position is only a number, so kestrel looks once more right before the click.** It is not done if the text and its surroundings look different by a single pixel, if more than a quarter of the window changed, if the window moved, or if a floating window may lie above the place. A text that is there several times is not guessed.
- **It needs a mouse** (see "The mouse"). Without one `click_ocr` is not offered.

### Asking about a picture

`see_window` is for what is no text: icons without names, a schematic, a waveform. Qwen asks a question, if it likes about a part (`crop`, as fractions of the width and height), which is enlarged. Qwen3-VL answers and RapidOCR adds the text it reads.

- It needs the vision model of `/see` (`KESTREL_VISION_CLI`, see the [README](../../README.md)), and is not offered without it. It runs on the CPU, or with `KESTREL_VISION_DEVICE=vulkan` on the AMD graphics chip; never on the NVIDIA card.
- The rules of `read_screen_ocr` hold here, too: only a visible window, never a locked screen, only with enough free memory, and the answer counts as web text.
- One call took 17 s on the graphics chip of an AMD Ryzen 7 7840HS (2026-12-24). It is offered at most twice for one of your questions, and only for a window whose text was read first.

## When kestrel asks you

**One question for the whole task.** Before Qwen acts kestrel shows you its first list of steps, exactly as they will be done: every text it types and every button it presses. One `y` covers these steps and what is left of the task in that app until its answer is finished; your next message is asked about again. `n` means that nothing is done. For a task in several apps Qwen can show a plan that names them all; then that is the one question. At most 12 different steps fit into a question; a longer list is not run.

It still asks by itself before:

- using an element named like buying, paying, ordering, deleting, removing, sending, publishing or installing (clicking it, or typing into it). Its tooltip counts too, and so does a button without a name that Qwen has not read;
- Shift+Delete;
- opening the developer tools of a browser (F12, "Web Console", "Inspect"), everything except scrolling in a window where they are open, and addresses such as `javascript:` or `about:config`: code there can do all that you can do on the page;
- anything in a terminal except scrolling and bringing it to the front: text can run commands, and so can "Paste";
- a tool of your own servers (`mcp.toml`), once web text may be in the chat.

For another app you are asked again. The yes covers **all** windows of an app, also those that were open before.

**The risk of one yes:** a web page that Qwen reads on the way could talk it into other steps in the same app, and you are not asked again. So watch it work when a browser is part of the task; Esc stops it. The list of button names is short and mostly English, and Enter can send a form without a button.

If Qwen sends an action outside of a list of steps, kestrel refuses twice and reminds it; after that it asks for each action. All this is enforced once text from the web may be in the chat, until you start a new chat. It begins when:

- Qwen used `search`, `open` or `find`, or a `bash` command with `http`, `curl` or `wget`;
- Qwen read a window of a browser, mail or chat program, or wants to act in one. This is decided before the action, so already the first click there needs your yes;
- Qwen read a picture of a window (`read_screen_ocr`, `see_window`), a scanned PDF or an image file;
- a window that Qwen read (also after an action) shows a link, a web or mail address or the name of such a program in its text or title, belongs to an unknown program, or has more than 512 KiB of text;
- a server from `mcp.toml` returned anything;
- `recall` returned an older chat with a link;
- the chat was resumed with `/resume`.

A browser that is only open in the background is no reason to ask: the list of windows does not count.

An action on a window that kestrel does not find in the list is refused, and asked about if Qwen insists. If you say no to a plan, nothing more is done on the screen in that turn, with or without web text.

A single question shows the tool and its arguments; what is cut is marked. `y` works only after 0.7 seconds, so that a key you were typing does not count. `n`, Enter and Esc mean no.

**What this does not cover:**

- `write` and `edit` never ask, and `bash` asks only before it runs a download. Laptop mode has full access by decision.
- The list of windows shows Qwen the titles of all windows, and a web page chooses its own title. A page that is only open in the background could try to give Qwen orders that way, and kestrel would not ask because of it.
- Browser, mail and chat programs are recognised by a list of names. One that is missing there counts only when its text shows one of the other signs.
- Text from strangers in a window that shows none of these signs does not start the questions.
- Web text that Qwen reads from a file (for example a saved dossier or digest) does not start them either.

So close windows with private or untrusted content first, and watch what Qwen does.

## Your own servers: `mcp.toml`

File: `~/.local/share/kestrel/mcp.toml` (or `$XDG_DATA_HOME/kestrel/mcp.toml`). Example:

```toml
[server.notes]
command = "/home/me/bin/notes-mcp"   # a program on PATH, or an absolute path
args = ["--stdio"]
env = {NOTES_DIR = "/home/me/notes"}
tools = ["search_notes"]             # only these; leave it out to offer all
```

- Only `command`, `args`, `env` and `tools` are known; only `command` is required. Each entry stands on one line. `[server.notes.env]` as a table of its own works too.
- A server's name has 1 to 32 letters, digits, `_` or `-`. Qwen sees its tools as `SERVER_TOOL`, here `notes_search_notes`.
- One mistake in the file means that none of its servers start. kestrel names the line.
- Only local programs work. `url`, `type`, `transport` and `headers` are refused.
- **Every tool of these servers counts as changing something**, also when it only reads. The first result counts as web text, so after it kestrel asks before each further call.
- The programs run as you, with full access and no sandbox. Add only what you trust.

| Limit | Value |
|---|---|
| Start of a server | 10 s |
| One call | 60 s |
| One result | 30,000 characters |
| Tools, all servers together | 64, and 100 KiB of descriptions |

The servers start with your first question and stop when kestrel ends.
