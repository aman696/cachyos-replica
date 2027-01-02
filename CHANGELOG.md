# Changelog

All notable changes are recorded here. Format: [Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Versioning: [Semantic Versioning](https://semver.org/).

Released versions are never edited after tagging; corrections go in a later entry.

## [Unreleased] — target 1.1.0

### Added
- kestrel: `look_at`. Qwen sees a page, drawing or game before it shows it to you: a hidden browser without internet draws it, kestrel reports errors and cut or overlapping text, and Qwen looks at the picture itself if the engine reads images. If it forgets to look, kestrel reminds it once.
- kestrel: optional Qwen4 sampling profile (`KESTREL_SAMPLING=card` sends `temperature`, `top_p`, `top_k`, and `min_p` from the model card, falling back cleanly if a server refuses them) and `KESTREL_CODE_LOGPROBS=off` to skip token logprobs on coding turns. Added `scripts/strata-cache.py` to summarize Strata prefix-cache hits and re-prefills from its log.
- kestrel: clearer tool errors with admissible alternatives (nearest matching lines on failed edits, valid flags/names/paths on bad calls), cycle detection and repeat rewriting in the loop guard (`KESTREL_ERRORS=short` restores the previous minimal errors).
- kestrel: deterministic dropping of old tool outputs before summarizing when a chat fills up, keeping the cached prefix stable between large batches (`KESTREL_DROP_OLD=off` goes straight to a summary).
- kestrel, computer use: compact initial accessibility-tree reads that prioritize modals and collapse empty wrappers while keeping element IDs intact (`full: true` still shows everything), plus clearer desktop error hints.
- kestrel: `symbols` builds a ranked project map using tree-sitter and Personalized PageRank within a fixed token budget (`KESTREL_MAP=off` or `1000..=8000`).
- kestrel: optional persistent LSP diagnostics after `write` and `edit` for Rust (`rust-analyzer`) and Python (`pyright-langserver`) when installed (`KESTREL_LSP=on` or `lsp = "on"` in `settings.toml`, off by default). Enforces memory limits, shuts down cleanly, and disables itself on untrusted web/stranger chats or risky project configs.
- kestrel: `/help`, `/setup` and other lists keep their columns when a line is broken, and a command shows its answer also after you scrolled up. Grey rows in the menu of `kestrel gui` say why they are grey.
- kestrel: five skills of its own for work on code, on by default: `fix-bug`, `build-feature`, `refactor`, `write-tests` and `review-code`. Qwen opens one when a task fits. `/skills off NAME` turns one off. A skill in your own folder cannot have one of these names any more.
- kestrel: skills. Folders with a `SKILL.md` in `~/.local/share/kestrel/skills/` give Qwen instructions for special tasks. A new or changed one is off until you turn it on (`/skills on NAME`, or the menu in `kestrel gui`); `/skill NAME QUESTION` uses one for a question. Its text counts as text from the web, and once it is open kestrel also asks before keys, passwords and other private files are touched.
- kestrel: `/pack NAME` loads your own notes for a subject into a chat; `/pack new NAME` makes the file. `/resume` loads them again.
- kestrel: `/learn` shows what went wrong lately. `/learn test` saves the last question as a test with your own check, and `/learn try` lets Qwen propose one rule: it is kept only if the test passes more often with it, no other test gets worse, and you say yes (`KESTREL_LEARN=off` turns it off).
- kestrel: the screen and `kestrel gui` open at once, and the model loads behind them. You can write, attach files and use commands that need no model, such as `/skills`, `/pack` and `/learn`; messages wait and are sent when it is ready. A line says how many GB are read and how long it took the last time. If the start fails or you cancel it, kestrel stays open and gives your messages back.
- kestrel: `--keep 30m` (or `KESTREL_KEEP`, or `keep` in `settings.toml`) keeps the model loaded after the last kestrel is closed, so that the next one is ready at once. Off by default. It ends by itself after that time, on battery, when less than 4 GiB of RAM stay free, and with `kestrel stop`.
- `kestrel setup` finds the optional parts (pictures, OCR, voice, finding by meaning, computer use, search, VMs), tries each one and turns on what you say yes to, in `settings.toml` in kestrel's data folder. `--check` only shows them, and `/setup` shows them in a chat. Enter, Esc with Enter, or Ctrl-C leaves without a change. Environment variables still win.
- kestrel, computer use: a window that is read again gives Qwen only what changed, which saves room in its context (`full: true` for all of it).
- kestrel, computer use: a simple task needs two requests to Qwen instead of four. The window that you name is read before the first one, and a list of steps asks you by itself, showing exactly these steps, instead of a plan in words.
- kestrel: a source file that no longer parses after an edit is reported to Qwen at once, with the line. Before an answer about changed code kestrel runs the project's usual check itself (`cargo check`, pytest or unittest, `go vet`, `tsc`, `bash -n`; at most 60 s). Not in a chat with web text, other strangers' text or downloads: there a check could run their code.
- kestrel, computer use: where no text changed after an action, the result says how much of the window's picture changed and where, or that nothing did; `wait_for_change` waits for that in windows without text.
- kestrel, computer use: `read_screen_ocr` numbers each piece of text with its place, and `click_ocr` clicks one, with the same questions as every action.
- kestrel, computer use: a mouse without root or access to `/dev/uinput`. On Hyprland kestrel uses a virtual pointer of its own for `click_ocr` and for elements that have no action for a click.
- kestrel, computer use: `set_value` also chooses from drop-down lists and sets sliders, number fields, dates (`2026-12-31`) and times (`14:30`), and reads the result back.
- kestrel, computer use: a window is listed from top to bottom as on the screen, and buttons without a name say what they follow (`button #1 (after "Ann", 1 of 2)`).
- kestrel, computer use: on web pages, text that can be clicked is found by what it says, and a click on a tab or list entry goes to the button of the same name inside it. Before, a Submit button in a foldable section only folded the section.
- kestrel, computer use: a click on a text field of a web page is a real click with the mouse on Hyprland, and the result says if the field only got the focus. The mouse also works when other tabs are open, and never clicks a message of the browser that lies above the page.
- kestrel, computer use: `see_window` asks the small vision model about a window or a part of it, at most twice for a question.
- kestrel, computer use: a list of steps that fails says how many were done and what the window shows now.
- kestrel: files dropped on the terminal are attached (`@path`). Pictures and scanned PDFs can be named with `@` too: Qwen looks at them itself. In `kestrel gui` several pictures, or pictures with other files, go with one question; before, a second picture replaced the first without a word.
- kestrel: `/goal OBJECTIVE` lets Qwen write a checklist and work in rounds until the end is checked, at most 25 (`KESTREL_GOAL_MAX_STEPS`). Every risky action still needs your yes. The terminal shows a bar, `kestrel gui` a card.
- kestrel: `/sure QUESTION` gives a checked answer in up to 4 minutes, in the terminal and in `kestrel gui`. For code your tests decide, in copies of the project, and only your yes brings the change in; calculations are done in two ways and compared; quotes are looked up in the text. Three lines at the end say what was checked, what agreed and what is unsure.
- kestrel: `symbols` gives Qwen an outline of source code, or the lines of one function or type (Rust, Python, C, C++, JavaScript, TypeScript).
- kestrel: `crop_image` lets Qwen zoom into a part of a picture or PDF page and read it.
- kestrel: Qwen can keep up to 2 terminals open for programs that ask something. `/terminals` lists and ends them; `kestrel gui` shows them above the input.
- kestrel: speak instead of typing (`/voice`, Ctrl-R, the microphone button), turned into text on the laptop with whisper.cpp (`KESTREL_WHISPER_CLI`, `KESTREL_WHISPER_MODEL`). Building now needs the ALSA headers (`alsa-lib`, or `libasound2-dev`).
- kestrel: old chats and notes are also found by meaning, with a small embedding model on the CPU (`KESTREL_EMBED_SERVER`, `KESTREL_EMBED_MODEL`).
- kestrel: colours for code blocks and diffs, in the terminal and in `kestrel gui`.
- kestrel: `/footprint` (`/osint`) shows what the public web says about you, after a question before every run; `--dark` also asks onion search engines. Contact details that you did not type are masked, and results stay in a private folder.
- `make check`: all offline tests and the lint in one command. It fails on a warning or a skipped test too. `make test` now also runs the tests of the Tor window's page (Node), the live `pdftotext` test and the self-test of the injection test, and its last line counts checks, skips and warnings.
- `kestrel gui`: Export Markdown (menu: More) saves the present chat as a `.md` file: questions, answers and one line per step, without lines that look like a password or key. Laptop mode with all tools only; in a VM mode "save this as NAME" keeps the last answer.
- `kestrel gui`: saved chats can be deleted. The files that Qwen made stay by default and are named with their paths; if you choose so, unchanged files that Qwen wrote in that chat go to the desktop trash. Chats from before this version have no list of their files, so there only the chat can go.
- kestrel shows how much context is left before the chat is compacted, and how often that has happened: in the page below the input (a click tells more), in the terminal at the top right, and in `/status`.
- `kestrel gui`: the Tor window shows its connection (Connecting…, Live, Disconnected) and offers Reconnect when it is lost or another tab took it. A ring marks the screen while it has the keyboard; a click outside or Esc twice releases all keys and buttons.
- kestrel reads scanned PDFs, image files and pictures of windows with RapidOCR if it is installed (`KESTREL_RAPIDOCR_DIR`): small models on the CPU, about a second a page. Without it, PaddleOCR-VL (1.8 GB) reads them.
- kestrel: Qwen chooses how a scan or an image file is read (`ocr` of the `read` tool): `text` (RapidOCR), `careful` (PaddleOCR-VL: formulas, handwriting, other scripts) or `picture` (Qwen3-VL describes a drawing, plot or photo). RapidOCR always comes first; a slow reader runs once a page and for about 2 minutes an answer, and what is still blank is reported as unreadable. The slow two bring the text of RapidOCR along, because they lose or invent numbers. If one of them gets stuck and repeats itself, that part is cut or marked. RapidOCR says when it was unsure, and keeps the columns of tables: an empty cell stays visible. If it is installed but the chosen model is not, it reads the page and Qwen is told.
- kestrel: the image models can run on an AMD graphics chip (`KESTREL_VISION_DEVICE=vulkan`, `KESTREL_VISION_VK_ICD`, `KESTREL_VISION_CLI`). The CPU stays the default, and the NVIDIA card stays invisible to them.
- kestrel, computer use: `read_screen_ocr` reads a window that shows programs no text, from a picture of that window only, on the CPU. It needs Hyprland, `grim` and an OCR reader, else it is not offered. What it reads counts as text from the web.
- kestrel, computer use: elements with the same name are listed with their place and a count (`button "Close" in "Left" [1/2]`), buttons without a name are found by their tooltip, and a miss names the 5 closest elements.
- kestrel, computer use: text over 80 characters or with line breaks goes in by the clipboard where that is safe (never in terminals or password fields), and what you had on the clipboard is put back.
- kestrel, computer use: fields of a web form are filled in a row without reading the page again before each one; a click still gets a fresh reading. A window that an action opened is named.
- kestrel reads project instructions also from `KESTREL.md` and `.kestrel.md`. Per folder the first of `KESTREL.md`, `.kestrel.md`, `AGENTS.md`, `CLAUDE.md` counts.
- `kestrel gui`: Edit on a question asks it again in other words, and Regenerate makes the last answer again. The turns after it leave the chat, also the saved one in laptop mode; files that Qwen changed stay as they are. Text from the web stays known for the chat, also when its first question is changed.
- kestrel: a message sent while Qwen works waits in a queue (at most 5) and starts by itself when the answer is done. After a stop or an error nothing starts: the messages go back into the input. In the terminal, Up on an empty line takes the newest one back; in `kestrel gui` each has a button to change or remove it. `/stop` works like Esc.

### Changed
- kestrel: no limit of tool steps for one question any more (it was 40), so a long task is not cut off half-way. Esc ends it, and so does kestrel itself when Qwen keeps repeating calls that give nothing new.
- kestrel: when Qwen goes round in circles, it gets a fresh start with a note of what is done and what is left, up to three times, instead of losing its tools at once. Circles are also noticed when the calls differ a little each time.
- kestrel: a `/goal` counts as reached only when Qwen names every requirement with a proof from the checking round. "Not sure" or "probably" in a proof is not accepted, also not for a single step.
- kestrel: `/think auto` picks high for large work on a program.
- A kestrel that Qwen starts in one of its own commands shows no screen or page and takes no answers. In `bash`, a pipe that goes on in the next line now counts as a pipe for the questions before downloads and sending.
- `kestrel gui` has a new look: a header with the menu button, chats in a column at the left, the input as a card, neutral dark (the default) and light colours. VM modes are marked in amber (bar over the window, border of the input, mark in the header). No moving bird any more.
- VM modes leave nothing on the disk: the files of a research run are deleted after its answer, also when it is stopped or refused. Only what you ask for is kept: "save this as NAME" or `/dossier save NAME`, in a list apart from laptop mode.

### Fixed
- kestrel, computer use: opening or using the developer tools of a browser asks each time. Before, one yes for the window covered JavaScript in its console, too.
- kestrel, computer use: a check box in its label shows "checked" or "not checked". Before, the list had only the label, and Qwen clicked again and again.
- kestrel, computer use: scrolling with the keyboard no longer changes a drop-down list, slider or number field that has the focus.
- kestrel, `/sure`: two results with one name are compared in their order, and words such as "fraction" or "float" are no units. A right "this does not exist" names the searches behind it, and an outvoted answer is called that.
- kestrel: after `/pack off` Qwen no longer follows the pack because its earlier answers did.
- kestrel: a note that Qwen saved because of a question goes when you edit that question.
- kestrel: a command that overwrites or deletes a file of yours no longer does it silently. You see what was lost, Qwen is told and gets the old version to put it back, and `/undo` restores it. This covers files that the command names, not those that a script opens by itself.
- kestrel, computer use: Qwen can set sliders that a web page made itself (`set_value` on their `handle`).
- kestrel: when Qwen keeps repeating calls that give nothing new, it is warned with what it can do instead; after four such refusals the tools end and it answers with what it knows. Calls that take turns without any change count, too.
- `scripts/test-injection-kestrel.py` works with a running Strata engine again: its stand-in folder lacked the settings file that kestrel compares the engine with.
- The self-test of `scripts/test-injection-kestrel.py` runs kestrel's own `open` and `bash` against the planted pages again (`tui/src/probe.rs`). It could not build them any more and skipped that part.
- `kestrel gui`: a mouse button pressed beside the Tor screen could stay pressed in the VM, and some versions of Node warned of too many abort listeners in its test.
- deepscout runs on Python 3.11 again. A broken answer of the MiniCheck verifier no longer stops the check of a research run or counts as "0 flagged".

### Removed
- The Pi coding agent: its VM image, `vm/examples/pi-agent.toml` and `cachy-research build`. `model = true` needs no extra disk any more; the tool profile `pi` is now `coding`.

### Changed
- kestrel, laptop mode: output of `bash` and `grep` over 8,000 bytes is kept whole (up to 8 MiB) in a file in `~/.cache/kestrel/output` that Qwen can search; the chat gets its start and end. Before, up to 30,000 bytes went into the chat and the middle of anything longer was lost. Only you can read the files, and they are removed when kestrel ends.
- kestrel allows several tool calls in one reply (`parallel_tool_calls`) for llama-server models too; Strata never limited them.
- kestrel, laptop mode: hard, unsure and calculated answers get a second look by Qwen without the chat, with at most one correction, within 12 s. `KESTREL_AUTO_VERIFY=off` turns it off. Only the final answer is saved.
- kestrel: if Qwen changed code and ran nothing after it, it is asked once per turn to run a check before it answers, unless you said not to run anything.
- kestrel: Qwen computes numbers that take several steps with `python3` instead of in its head.
- kestrel compacts a chat at 50,000 tokens instead of 90,000, and Qwen gets the summary as something it was told, not as its own words. When system prompt, tools and the newest step alone are near the limit, it no longer summarises at every step.
- kestrel `bash`: a command that does not name `sudo` (or another program that needs root, such as `paru` or `makepkg`) can no longer become root through a script; the output then says how to go on. This is not a sandbox.
- kestrel: `pdftotext` runs without network, and only once while Qwen reads on in the same PDF.
- kestrel `open`: a page is also known by its address before a redirect, so reading on no longer fetches it again. IPv6 addresses that are not on the internet (multicast, documentation, 6to4, Teredo, NAT64) are refused.
- `cachy` exports end at 2,048 files or 512 refused names, so a guest cannot fill the host with empty files.
- kestrel memory: `recall` and `/resume WORDS` search with SQLite FTS5 in `memory.db`, an index of the notes and chats that kestrel makes again when it is missing or broken; the plain files stay the only source. It compares whole words in all their forms, rare words count most, and newer chats come first if they fit about as well. It shows the turns around a match, takes at most 2 matches per chat, and asks Qwen to try other words after a weak result. The summary of a compacted chat is saved and searched by `/resume WORDS`.
- kestrel: opened web pages reach Qwen as Markdown (crate `html2markdown`), so headings, lists, tables and code keep their form. Addresses and pictures are left out of the text; `links` lists the links.
- kestrel: when a new day begins during a chat, Qwen is told so in the next prompt. The start of the chat stays the same, so the engine does not read it all again.
- kestrel memory: Qwen sees the titles of the newest 8 chats (your questions only, never its answers) at the start of a chat. `/resume WORDS` searches all saved chats.
- kestrel memory: a turn that you stop or that fails after its first step stays in the chat and is saved, with the steps that were done.
- kestrel memory: notes carry their date, `remember` can replace an outdated note of another name, and similar notes are pointed out.
- kestrel: pasted text with several lines goes into the draft as a whole. Before, its first line was sent at once, and a paste could answer an open question.
- kestrel: Up and Down move between the lines of a draft, and going through the history no longer loses it. New keys: Ctrl-A, Ctrl-E, Ctrl-W, Ctrl-Left/Right, Ctrl-Home/End, Alt-Backspace.
- kestrel `/think auto`: from 40,000 characters of chat on, a proof or hard maths still gets `high` (Qwen then reads the chat again, once). For other hard questions the level stays, and a line says so.
- kestrel, computer use: Qwen sends a whole list of steps at once (tool `steps`) instead of pausing after every click. Each step is still checked and asked about like a single one. A step that fails, or a page that does not appear, stops the rest. `wait_for` no longer takes the search word in its own field for the results.
- kestrel `/copy`: a clipboard program that hangs no longer uses up the time of the next one.
- The big source files are split by responsibility (`tui/src/*/`, `vm/launcher/`, `scripts/kestrel_watch/`; in deepscout the scout, agent, gate and tests).
- Several kestrel windows share one Qwen: it stops with the last of them, and only if kestrel started it.
- Leaving laptop mode for a VM mode starts a new chat.
- `cachy start` reports a failed start at once and with the reason.
- The repo is flat now: `m5/` is `vm/`, and the relay and engine check from `m4/` are `vm/relay/`. Entries below use the old paths.
- `kestrel --help` lists the shortcuts first. `README.md` is a cheat sheet with a table of all environment variables.
- kestrel deep research keeps more: 12 search results per query (else 8), 18 open pages (else 10) and 9,000 characters shown per page (else 6,000).
- kestrel: `/think auto|off|low|normal|high` and `--think` set how much Qwen thinks in laptop mode. `auto` (default) picks by the words of each question: off for pure formatting, low for coding, extracting, summarising and unclear tasks, normal for architecture, concurrency, security reviews, refactoring and visual design, high only for proofs and hard maths. It is never off with links, sums or file paths in the question, in deep research, or with the abliterated model in laptop mode; follow-ups and long chats keep their level. `low` is the engine's own low effort, `normal` and `high` its high effort; at most 6,144 thinking tokens per reply (`high`: 16,000). The answer always keeps 18,432 tokens.
- kestrel: deep research on the normal web runs in laptop mode (`--profile`, `/profile`, `--net internet`, `/mode web` no longer leave it); normal Qwen uses the VM only for the dark web. `kestrel --abliterated` still starts in the VM.
- kestrel: the mode, not the model, decides what a session may touch. Both models can use laptop mode (`--abliterated --chat`, `/mode chat`) and VM research (`--net tor`, `/mode auto|dark`). Laptop mode refuses the dark web (`/mode dark`, `--chat --net tor`, Tor commands in `bash`); VM modes have no laptop tools, `/open` or `/memory`. Going from VM to laptop mode starts a new chat.
- kestrel: `/compact` and automatic compacting work in every mode. VM modes now summarise older turns instead of forgetting them.
- Closing the terminal window now ends kestrel and stops Qwen and everything it started (it used to hang, with Qwen still on the GPU).
- kestrel shows the real writing speed (the engine's own timing; prompt reading no longer counts) and one running timer, under the input box.
- Fewer commands (2026-12-22): daily use is `kestrel` and `kestrel --abliterated`. Qwen starts by itself (`--start` is accepted and does nothing). `bin/cachy` is now the development launcher (was `cachy-dev`); the frozen 1.0.0 is in the tag `v1.0.0`.
- `--abliterated` answers are written from the full pages the gate accepted plus the checked notes, with a source list; with no notes the pages are still used.

- Dark-web ranking: SecureDrop's "verified" bonus counts only when the entry matches the question, web and onion results are reranked separately (24 each), and broken Excavator links are replaced by the full address when another engine has it. Answers name matching sites that were found but not read (`[u1]`) instead of saying they do not exist.

### Removed
- Finished milestones (`m2`, `m3`, the rest of `m4`, `m6`, `mini`), `research/`, `results/`, the regression records and the frozen `releases/cachy-1.0.0/`. They are in the tag `archive/pre-restructure-2026-12`; 1.0.0 is also the tag `v1.0.0`.
- Layers (`layers =` in manifests, `cachy gc-layers`), which came with `m6/`.
- `cachy-1.0`, `cachy-ask`, `cachy-help`, and code no saved search used: `m5/repair.py`, kestrel's TaskLedger, `net/jsfetch.py` and `--js-fallback`; in deepscout `engine/`, native tool calling, `library.py` and the onion liveness probe.

### Added
- `kestrel gui`: the chat of the kestrel screen in a browser page, with the same modes, commands and questions. A side panel shows what Qwen makes (pages, pictures, PDFs, Markdown, code) and the text of the pages that a research in the VM read. It runs on this machine only; its address works once, and Enter in the terminal prints a new one. `--no-open` prints the address without opening a browser. Guide: `docs/usage/gui.md`.
- `kestrel engine` starts only the engine for other programs, `kestrel stop` stops it.
- kestrel: `@path` in a question attaches a file (`@path:10-20` only these lines), with a list of matching files while you type; it leaves out what `.gitignore` names and hidden files. At most 10 files and 60,000 characters per question; a cut is always said. Saved chats and `/handoff` keep only the `@path`. Laptop mode with all tools only.
- kestrel: each `write` and `edit` shows its change under the step, up to 40 lines. `/diff` no longer needs `git`.
- kestrel `/see` (also `/paste-img`): Qwen gets a description of the image on the clipboard or of a file, made by a small vision model on the CPU (no VRAM, nothing stays in RAM). Text in the image counts as untrusted web text.
- kestrel reads scanned PDFs with a small OCR model, 3 pages per call; `read` has `ocr: true` for PDFs with garbled text. Both need `llama-mtmd-cli` and model files, which are not included; without them kestrel says what is missing. Not in scheduled runs.
- kestrel asks before local text could leave the laptop: once a chat holds text from strangers (web, a PDF, a window) and local text (files, command output, notes, windows), before `bash` runs a command that reaches the internet and before `open` gets an address that is not from you, a search or a page. Every 11th page link is asked about, too. Limited and scheduled runs keep their own, stricter rules.
- kestrel, computer use: text from windows stands between marks that it cannot imitate, so Qwen can tell it from kestrel's own words.
- `KESTREL_EDIT_FORMAT=hashline` (off by default): `read` tags each line and `edit` replaces ranges of tagged lines, all or none. A line that changed since is noticed, except 1 in 256.
- kestrel: `/copy`, `/copy code` and `/handoff [QUESTION]` (laptop mode with all tools only). `/handoff` turns the chat into one Markdown text for a cloud AI: the turns, or a summary by Qwen above 12,000 characters, the last file changes and the question. It is copied and saved in `handoffs/`, never sent. Lines that look like passwords or keys are removed; private keys now go with their whole body, also in saved chats and dossiers.
- kestrel reads PDFs with the system's `pdftotext`, if it is installed: `open` (up to 12 MiB, through WARP, searchable with `find`) and `read` (up to 32 MiB, with `offset` and `limit`). At most 2,000,000 characters of text, 15 s, and Esc stops it. A long PDF is read in parts: each part names the offset to read on from (`open` has an `offset` too), and automatic compacting keeps notes on the document and that offset. A cut text and a scanned PDF without text are named as such.
- kestrel shortcuts: `kestrel deep` (deep research on the laptop), `kestrel dark` (Tor research in the VM, always with the abliterated model), `kestrel abl` (abliterated model in laptop mode) and `kestrel watch`. They count only as the first word; `kestrel -- dark matter?` is a prompt.
- Switching models: `/model` lists them, `/model NAME` switches without leaving the chat, `--model NAME` starts with one, `kestrel models` lists. Own models go into `models.toml`. See `docs/usage/models.md`.
- kestrel asks before `bash` runs something from the internet once web text is in the chat (`curl ... | bash` and the like).
- `kestrel --low-ram` starts Qwen with the launcher's `--lowram 6`: 63 instead of 89 tokens/s, about 7 GiB more free RAM. Not measured with the abliterated model. A running Qwen without it needs `--restart`.
- Scheduled tasks: prompts in `schedules.toml` that run daily, weekly, every N hours or once, always read-only. `kestrel schedule` (`scripts/kestrel-schedule`) runs them from a systemd timer, which is off by default. See `docs/usage/schedules.md`.
- Missed scheduled tasks are made up for with one run, by the timer once there is enough battery (`min_battery`, default 35%) or by kestrel when it opens and while it is open and idle. Inside kestrel, your own messages stop such a run at once.
- `/schedule`: lists, runs, pauses and deletes tasks, and shows their results (`/schedule inbox`, `/schedule open N`). In a laptop chat Qwen can add tasks too ("every morning when I turn you on, search for X"), and a finished result appears in the chat; once web text is in the chat, kestrel shows you the whole task and asks first.
- `remember` after a web page now also counts pages from earlier turns of the chat, and results of scheduled tasks count as web text.
- Addresses with look-alike letters in the host name (`127。0。0。1`) are refused.
- `--tools full|readonly|web|none`: limits what Qwen may use in laptop mode. Everything except `full` is without shell, file changes, saving notes and computer use.
- Web tool `links`: lists the links of an opened page, so Qwen can go on from there. Addresses that kestrel may not open are left out.
- `kestrel watch` (`scripts/kestrel-watch`): a daily digest of new feed items, GitHub releases and search results. It fetches only through WARP, calls kestrel without tools and is off by default. See `docs/usage/watch.md`.
- `kestrel --computer-use`: an MCP client over stdio for `computer-use-linux` and the servers in `mcp.toml`, in laptop mode only. Once web text is in the chat, each changing action needs a yes. Tested live on Hyprland (a text field) and with a fake server only. See `docs/usage/computer-use.md`.
- `/dossier`, `/dossier save NAME`, `/dossier show NAME`: keep an answer with its sources. Older versions are kept. Dossiers are not part of the memory that Qwen sees.
- `bash` in laptop mode runs under a memory limit (`KESTREL_BASH_MEM`, default 4G, `off` turns it off). It is not a sandbox.
- Web search in laptop mode takes a time range (day, week, month, year) and a category (general, news, it, science).
- Pages that need JavaScript are read with Lightpanda, if it is installed, through WARP.
- `scripts/test-injection-kestrel.py`: planted instructions against the live model in kestrel. Results are in `docs/HANDOFF.md`.
- kestrel stops the search VM when it quits, if it started it (it kept about 500 MB of memory). VM answers point out old 16-character onion addresses, which no longer work.
- kestrel checks sources. In laptop mode an answer from web research may only cite pages that were opened: otherwise it is not accepted, and Qwen has to open them or leave the claims out (twice at most; then the answer ends with a list of the unopened pages). Links may stand under "Not read:". In VM mode pages that were only found are listed apart from the sources. A tool call that Qwen writes as text is sent back instead of ending the turn.
- kestrel laptop mode as a coding agent. At the start of a chat Qwen gets the project's `AGENTS.md` (or `CLAUDE.md`; repo root and working folder, 12,000 bytes together) and the git status. New read-only tools `glob` and `grep` (ripgrep, or plain text search without it). `/diff` shows and `/undo` takes back what `write` and `edit` changed, turn by turn, up to 10 turns; files changed later are only overwritten with `/undo force`; changes by shell commands are not covered. `/resume` lists saved chats and goes on with one. `/clear` now starts a new chat file. None of this exists in VM mode.
- MIT license.
- kestrel memory (laptop mode): `remember`, `recall` and `forget` tools, one Markdown file per note and every finished chat in `~/.local/share/kestrel` (readable only by the user); `/memory` lists, shows and deletes notes. Lines that look like passwords or keys are never written; after reading web pages Qwen cannot change notes unless the user asked for it.
- kestrel automatic compacting: above 90,000 tokens (the engine's count) Qwen replaces the older part of the chat with a summary and goes on, also in the middle of a long tool run; the last two turns stay word for word. `/compact` does it by hand. If the summary fails, old tool output and the oldest turns are left out as before.
- kestrel opens what it makes (laptop mode): the `open_result` tool opens files in their default app, serves a folder with `index.html` on 127.0.0.1, or runs a program or local server and opens its address; `/open` shows the last result again. Only files made since kestrel started, only addresses on this laptop, never the home folder; programs and servers stop when kestrel exits.
- kestrel chat mode (default for normal Qwen): plain chat where Qwen calls web tools itself (`search` via host SearXNG on 127.0.0.1:8890, `open` via curl through WARP with local/private/onion URLs refused and per-hop redirect checks, `find` for passages), at most 40 tool steps, full laptop access (`bash`/`read`/`write`/`edit` in the working folder, no confirmation; bash: 120 s timeout, 30 kB output cap, Esc kills the process group), live `⌕ search` / `↗ open` lines, cited sources. `bin/searxng-host start|stop|status` and `scripts/install-searxng-host.sh`; kestrel starts SearXNG on first search and stops it at exit. `--abliterated` keeps the router + scout VM + dark web. Measured 2026-12-21: web question answered in 18 s with 2 searches + 1 page, kestrel 6.7 MiB peak, SearXNG ~100 MiB while running.
- `kestrel` (renamed from `cachy-ask`; `bin/cachy-ask` is a one-release shim): ratatui/crossterm TUI with word-by-word streaming (SSE, `reasoning_content` and inline `<think>` split), `✻ Thinking… (Ns)` with ctrl-t to show the thinking, one line per stage (route, scout VM, gate, answer, builder), markdown answers with coloured `[nN]` citations, rounded input box, approval popup, Esc stops the reply or SIGTERMs `cachy-research` (which stops its VM). Terminal control sequences in model/web text are stripped before drawing. Plain/pipe mode streams too. Measured 2026-12-21: binary 1.2 MB, TUI RSS 3.8 MiB idle and 4.2 MiB peak while streaming (68 tok/s).
- Native zero-crate Rust `cachy-ask` TUI/CLI (`tui/`, `bin/cachy-ask`, 627 KiB stripped): `/proc` engine gate, loopback HTTP/1.1 Qwen client, auto-routing (`direct`/`web`/`dark`/`code`), seamless read-only research answers with `[verifier-flag]` caveats, CaMeL `TaskLedger` (SHA-256 tamper checks + strict state guards), and `run-qwen4.sh` offline lifecycle.
- Best-of-N coding ACI (`m5/repair.py`: windowed reads, syntax-checked atomic edits with rollback, minimal-diff selection, repeated-error early stop); Python `m5/ask.py`, `m5/test_ask.py`, and `m5/harness.py` replicas retired into `tui/`.
- `deepscout` `verifier.py` (`MiniCheck-FT5` CPU host verifier with exact `deps.lock` file allowlist and `MINICHECK_PYTHON` subprocess support), live Lightpanda `js-fetch` runner (`--js-fallback`), opt-in `--use-library`, native `--tools native` scout calling, and `tests/test_redteam.py`.
- A-to-Z audit fixes (2026-12-20): `minidom` iterative `text()` + O(1) end tags (`5.0×` faster), single `/proc` FD scan in `engine_gate` (`2.16×` faster), `jsfetch` delegates to `netproxy.check_target()`, case-insensitive `SENSITIVE` + `realpath` + `O_NONBLOCK`/`fstat` + cumulative import caps, `write_exports()` `dir_fd` traversal, `m5/agent.sh` `flock` replies, `m5/init.c` `ECHILD` fast poweroff, `m6/layers.py` `touch()` true LRU + `flock`, `m6/policy.py` `makepkg.conf` sanitizer + backup exclusions, `m6/inventory.py` `deque` closure, and 4 new CI suites (17/17 total).
- Multiplexed relay (`m4/relay.py`, `m4/relay_guest.py`): request-ID framing (`REQ <id> <len>`) removes whole-request `PORT.lock` head-of-line blocking (`MAX_CONCURRENT=4`), keeping legacy `REQ <len>` compatibility. Tested in `m4/relay_unit.py`.
- M6.4 configuration policy and secret scanner (`m6/policy.py`): 5-class `/etc` classification, declarative zero-host-string generators, `pacman.conf`/`makepkg.conf` sanitizers, and reject-not-redact secret scanner.
- M6.5 content-addressed layers (`m6/layers.py`) and `layers =` manifest validation in `m5/cachy.py`: deterministic `layer_key()`, cross-layer file conflict check, reuse-vs-build planner, upgrade invalidation, and pinned-safe LRU garbage collection. Tested in `m6/tests/test_m64_m65.py`.
- `js-fetch` Phase 1 host orchestrator (`net/jsfetch.py`, `net/test_jsfetch.py`): hardened sibling VM manifest builder (`model = false`, `services = []`), RAM/concurrency/render-cap guards, hidden-node prompt-injection stripping, and SHA-256 export validation (no downloads).
- ADR 0013 (`docs/decisions/0013-scouts-and-gate.md`): scouts (`script`/`agent`/`hybrid`), harness-neutral `deepscout/engine/`, fail-closed clear-web Tor HTTPS, and host gate contract.
- Guest `init.c` + `m5/cachy.py` `layer-1..layer-8` SHA-256 verification and read-only overlayfs stacking; `GatedRelay._serve(rid=None)` fix for multiplexed relay.
- Opt-in loopback-only `--no-webui` `llama-server` gate (`CACHY_ALLOW_LLAMA_SERVER=1`) in `m4/engine_gate.py` & `EXTRA_MODELS` in `m4/relay.py` for local `MiroThinker-v1.5-30B` benchmarking (default stays strict Strata `--offline`).
- Live verification (2026-12-20): `lp-1.0.10` sibling `js-fetch` VM isolation/render/DoS PASS; `live-hyb-20` (19 notes, 4 onion), `live-agt-21` (12 notes, 1 onion, 18/18 valid JSON), `live-deep-20` (196 notes, 66 onion, 43 sites, 0 refused, 623 KB `snapshots.jsonl`, 32 mirrors skipped, 3 Wayback rescues), `builder-live-hyb-20` (`approve → build → no-network Pi`, 4.94 s boot).
- `cachy-dev gc-layers [--budget 30G] [--yes]`: deletes least-recently-used layer images that no session uses. It reads every `session.json` in the cachy and cachy-research homes (half-created sessions included) and refuses to run if one cannot be read. Dry run unless `--yes`.
- `make lint` / `scripts/lint.sh` (ruff pyflakes + shellcheck warnings) and a CI lint step; deepscout got the same (`./lint.sh`).
- Git repository, `.gitignore`, project documentation (`README`, `ROADMAP`, `CONTRIBUTING`, `SECURITY`, `AGENTS`, `docs/`).
- `m3/make-fixture.sh`: rebuilds the nested fixture repository reproducibly (hash pinned in `m3/PIN`).
- `make test` (host-only) and `make test-kvm` (local KVM regression); CI workflow for host-only tests.
- `trust/base-images.example.json` for tests that need a trust file but no images.
- M6.1 package inventory (`m6/inventory.py`): ownership index, dependency graph with versioned dependencies, virtual
  providers and optional edges, pacman-compatible `vercmp`, package and path eligibility, discovery-suggestion filter,
  mtree verification, incremental updates and inventory diff with stale-layer detection.
- `m6/host_check.py` (acceptance on the real pacman db) and `m6/tests/test_inventory.py` (70 host-only tests).
- fanotify-over-OverlayFS probe (`m6/probe/`), run inside a cachy guest.
- ADR 0007 (boot core of 55 packages vs. legacy 134) and ADR 0008 (lower-filesystem fanotify mark).
- Inventory integrity record: the index is hashed in tmpfs before publishing and the sha256 is kept in `trust/inventory.json` (read-only, Linux filesystem). `Inventory.load` and incremental builds verify it from one in-memory read; a mismatch refuses use or forces a full rebuild.
- Private GitHub remote `aman696/cachyos-replica`; README, installation and security docs updated.

- M6.2 discovery: `m6/trace/cachy-trace.c` (guest-only fanotify tracer with overflow invalidation), guest toolkit
  (`trace-run.sh`, missing-command hook, recognisers), `m6/discover.py` (strict parsing of guest exports, explained
  `report.json`), `m6/bench_m62.py`, 9 workloads with expectations, 56 new host-only tests, ADR 0009.
- Inventory: offline symlink resolution, reverse symlink lookup and missing-name candidates.
- `network = "tor"` (ADR 0012): local Tor service as the upstream; v3 .onion only; names resolved by Tor; random
  SOCKS credentials per session for separate circuits; fails closed without IsTor. Live VM test 15/15.
- Network scope (ADR 0011): manifest key `network = "none" | "internet"` in the dev launcher (`bin/cachy-dev`).
  Internet mode keeps `-nic none` and adds a framed virtio channel to a host filter (`net/`) that allows only public
  addresses on ports 80/443, resolves names over DoH through Cloudflare WARP, dials only WARP's loopback SOCKS port,
  and refuses to start or resets connections when WARP is not verified. 99 host-only tests (`net/test_net.py`).

- M6.3 reconstruction (`m6/reconstruct.py`, ADR 0010): reduced read-only images built deterministically from discovery
  reports into `/mnt/shared/AI/vm/cachy-layers` (30 GiB cap, sha256 on btrfs), validated in fresh VMs without the tracer
  against golden output bytes, diagnosed and rebuilt for at most 3 rounds; `m6/bench_m63.py`; workloads for held-out
  plugins, dlopen, missing tools/headers, symlinks, real provider ambiguity, virtual deps, foreign packages and a silent
  wrong result. Workloads now export deterministic outputs checked on the host. CI runs the launcher tests under a
  4-CPU fixture on small runners.

- Service channel (`net/svc.py`): a session can reach another session's service as `<name>.cachy:80` (used for the
  SearXNG VM); sockets 0600 in 0700 folders.
- Deep search S2–S5: SearXNG VM and engine plug-ins (Ahmia, VormWeb), script scout and agent scout (no execution
  power), host gate (schema, caps, text checks, stop-list, inert reports), `cachy-research run/approve/build`.
  M6.6 test: 20 verified notes from 4 sources (2 onion), 65 s. S6: 40/40 runs (plain 6.6, short 9.6 notes per run).
- `bin/cachy-help`: cheat sheet of every VM, Qwen, network, search and test command.
- Search+ (in deepscout): Tor66, OnionLand, Excavator engines; parallel engine search (16.8 s -> 2.4 s over Tor);
  page prefetch; hash-checked page cleaner (trafilatura) and reranker (MiniLM-L-6); Ahmia freshness filter; gate
  report check, source tags and cross-site confirmation; empty `blocklist.txt` for Aman; draft answer keys.
- `docs/HANDOFF.md` for the next agent.

### Changed
- The search engine moved to its own private repo **deepscout** (history kept) and is a git submodule at `search/`.
- M6.3 acceptance: zlib minimal image ≤ boot core ∪ C closure (94 packages today) instead of ≤ 83.
- Ambiguity is never resolved by picking the first candidate: a path with several owners, or a dependency with several
  providers, is accepted only through other evidence (`selected`) or an explicit `prefer`; otherwise it is refused and reported.

### Fixed
- kestrel: the mouse wheel scrolls the chat. It went through earlier prompts, because terminals send Up and Down for it. To select text with the mouse, hold Shift.
- kestrel `open`: with `NO_PROXY` or a `~/.curlrc` set, curl could go around WARP. It now ignores both.
- kestrel no longer repeats itself endlessly: a call that gave the same result 3 times is not run again.
- An empty reply from Qwen is asked again (twice at most) instead of ending the turn as an answer.
- Summaries for compacting keep room for their text: thinking is limited to 1,500 of 6,000 tokens.
- kestrel: long files no longer get cut off. A reply may be 24,576 tokens (was 8,192, of which thinking could take 6,144), and Qwen is told when a call arrived incomplete. Servers started in brackets in `bash` are sent to `open_result` too.
- Two clean modes (2026-12-22): chat mode with laptop access was for normal Qwen only (changed later the same day, see Changed). kestrel reads pages wrapped in one `<form>` (rbi.org.in) or kept in `<noscript>` (Discourse). deepscout: redirects are followed again (broken since 1e62e8d), HTTP errors are not page text, and the stop-list no longer blocks news, government, NGO and Wikipedia pages for the legal term.
- Audit fixes (2026-12-22). kestrel: page text no longer ends at `a<b` inside a script or at an unclosed `<nav>`; `read` is bounded for huge files and lines; old tool output is dropped from long chats before the context fills; Ctrl-C/SIGTERM/SIGHUP in plain mode stop the running command and clean up; a failed Qwen start stops the launcher it started; a running model of the other kind (abliterated/normal) is refused unless `--restart`; `127.1`-style and `{a,b}` hosts are refused. `m4/relay_guest.py`: a client that leaves or stops reading no longer blocks all model requests in the VM. `m6/layers.py`: load-change-write of `layers.json` is locked, so a VM boot cannot erase a record from a parallel build. CI fetches the kestrel crates before the offline build.
- CI: cachy unit suites need ≥ 3 cores and are skipped with a reason on the 2-core runner.
- `bin/cachy-1.0` symlink pointed at a missing path.
- `bin/cachy` no longer hard-codes the checkout path.
- Mozilla CA bundle missing in network VMs (it was copied only on another branch).
- Audit 2026-12-19: gate makes reports inert (no remote images/links); a killed research run still stops and removes
  its scout VM (SIGTERM/SIGHUP); the gate applies the stop-list itself; clear-web http over Tor is tried as https
  first and https -> http redirects are refused.
- Audit 2026-12-20 (four rounds, all verified by tests):
  - deepscout gate: run.json fields could put live links/images into gate.md and escape codes into `cachy-research show`; now escaped, control/C1/bidi characters stripped, bare URLs and `www.` broken up. The gate now requires `dossier.jsonl`, `run.json` and `snapshots.jsonl` (a VM could skip the quote re-check by leaving snapshots out). Right-to-left marks (U+200E/U+200F) stay allowed in notes.
  - llama-server gate: also refuses `--tools`, `--agent`, `--mcp-servers-*`, `--webui-mcp-proxy`, `--media-path`, `--path` and the matching `LLAMA_ARG_*` variables; requires `--no-webui` and `--no-webui-mcp-proxy`.
  - Relay: a non-string method/path from the guest no longer kills the relay thread.
  - `cachy stop --force` kills only a QEMU whose `-append` has exactly `cachy.name=NAME` (no stale-PID kills).
  - Export: name collisions (`a` and `a/b`) are refused instead of crashing.
  - Layer GC: refs with the same packages share one image; GC deleted it while another ref still used it. Fixed; `referenced_refs=None` is refused.
  - Guest agent: `RUN` replies an error instead of running in `/` when `/workspace` is missing.
  - CI: `m6/tests/test_m64_m65.py` failed on the 2-core runner; `research.py` checks job names and quotes `--model`.

## [1.0.0] — 2026-12-16

First working release of the `cachy` launcher (milestone M5). Frozen in `releases/cachy-1.0.0`; see its `RELEASE-NOTES.md`.

### Added
- `cachy` CLI: create, start, stop, resume, shell, exec, checkpoint, rollback, import, export, list, status, history, destroy.
- TOML project manifests with CPU, RAM, storage and overlay limits; explicit imports with credential refusals.
- Persistent workspace disk; live checkpoints (fsfreeze); conversation history stored outside the guest OS.
- Model relay with engine MCP gate (M4.3); independent verifier VM before publishing Pi-generated code.

### Known limitations
- No live import into a running session; one interactive terminal per session.
- Guest kernel is taken from the host; a kernel update needs a re-test.
- 119K-token relay benchmark incomplete: stopped by the commit-headroom guard (deferred).
