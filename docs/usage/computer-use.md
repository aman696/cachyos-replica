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
- the package `wtype` for `type_text` and `press_key`. Setting a text field directly (`set_value`) works without it.
- access to `/dev/uinput` for clicks by position. That lets every program of the user send input, so it is not recommended; named buttons and fields do not need it.

`computer-use-linux doctor` shows what is missing. Its files have checksums but no signature. While Qwen acts, a small indicator program shows it on the screen; it ends by itself after ten idle minutes.

kestrel looks for `computer-use-linux` on `PATH` (absolute folders only) and starts it as `computer-use-linux mcp`. If it is missing, kestrel says so and goes on without it.

## What Qwen may use

| Looking (never asks) | Changing something |
|---|---|
| `list_windows`, `focused_window`, `get_app_state` | `activate_window`, `click`, `set_value`, `perform_action`, `type_text`, `press_key` |

### Buttons by name

The program numbers all elements of a window, and the numbers change whenever the window does. Qwen never sees them:

1. `get_app_state` gives Qwen a short list with one element per line: `button "3"`, `text box #2 (focused): "12"`. With `find` it shows only matching lines, for large windows.
2. Qwen names what it wants: `click` with `target: "3"`.
3. kestrel reads the window again, finds that name and clicks with the number it has now. If the window is read again in between, the program refuses the click.
4. If no element has the name, or several have it, nothing is clicked. Qwen gets the names there are, or picks one of the equal ones with `nth`.
5. The result says what was clicked and what changed in the window, so that Qwen can notice a mistake.

Your question shows the same name and the window's title. Clicks by position, right clicks and double clicks are not offered. Qwen can still choose the wrong name, so check important results yourself.

Other tools of the program are not offered. Qwen gets text only: screenshots are always switched off and pictures in results are left out. An app that offers no text to screen readers (AT-SPI) cannot be used well.

## When kestrel asks you

**One question for the whole task.** Before Qwen acts it shows a plan: all steps, and the apps it will use. One `y` covers everything in those apps until its answer is finished; your next message needs a new plan. `n` means that nothing is done.

It still asks by itself before:

- a click on a button named like buying, paying, ordering, deleting, removing, sending, publishing or installing;
- typing into a terminal, where text can run commands;
- a tool of your own servers (`mcp.toml`), once web text may be in the chat.

For an app that is not in the plan, Qwen has to show a new plan. The yes covers **all** windows of an app, also those that were open before.

**The risk of one yes:** a web page that Qwen reads on the way could talk it into other steps in the same app, and you are not asked again. So watch it work when a browser is part of the plan; Esc stops it. The list of button names is short and mostly English, and Enter can send a form without a button.

If Qwen acts without a plan, kestrel refuses twice and reminds it; after that it asks for each action. This is enforced once text from the web may be in the chat, until you start a new chat. It begins when:

- Qwen used `search`, `open` or `find`, or a `bash` command with `http`, `curl` or `wget`;
- a window's text shows a link, a web or mail address, or the name of a browser, mail or chat program. The list of open windows counts too, so with a browser open Qwen asks from the start;
- a server from `mcp.toml` returned anything;
- `recall` returned an older chat with a link;
- the chat was resumed with `/resume`.

A single question shows the tool and its arguments; what is cut is marked. `y` works only after 0.7 seconds, so that a key you were typing does not count. `n`, Enter and Esc mean no.

**What this does not cover:**

- `write` and `edit` never ask, and `bash` asks only before it runs a download. Laptop mode has full access by decision.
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
