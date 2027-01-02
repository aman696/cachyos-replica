# cachyos-replica

Two things for one Linux laptop (CachyOS):

1. **`kestrel`**: a terminal agent on a local Qwen model. It works on the laptop with full access, or does dark web research in a throwaway VM.
2. **`cachy`**: the throwaway KVM virtual machines. They have no network card, no shared folders and no GPU, and their operating system is reset at every stop.

The model (Qwen4-35B-A3B on the Strata engine) runs on this machine; kestrel uses no cloud AI. The search engine is [deepscout](https://github.com/aman696/deepscout), a submodule at `search/`.

Paths, images and the model launcher are set up for the owner's laptop. On another machine, expect to change them (see [Environment variables](#environment-variables)).

## Every day

| Command | What it does |
|---|---|
| `kestrel` | Laptop mode: normal Qwen, full access to the laptop, normal web |
| `kestrel deep` | The same, with deep web research (at least 5 searches and 8 pages asked for) |
| `kestrel dark` | Dark web research over Tor, in the VM. Always the abliterated model |
| `kestrel gui` | The same chat in a browser page, dark by default, with a side panel for what Qwen makes and a Tor window ([guide](docs/usage/gui.md)) |
| `kestrel abl` | Abliterated Qwen in laptop mode |
| `kestrel watch` | Digest of new feed items, releases and search results ([guide](docs/usage/watch.md)) |
| `kestrel schedule` | Prompts that run by themselves at set times, read-only ([guide](docs/usage/schedules.md)) |
| `kestrel "question"` | One answer in the terminal, then exit |
| `kestrel models` | Lists the models ([guide](docs/usage/models.md)) |
| `kestrel engine`, `kestrel stop` | Starts only the model for other programs, and stops it (also one that `--keep` kept) |
| `kestrel setup` | Finds the optional parts on this laptop, tries each one, and turns on what you say yes to; `--check` only shows them ([below](#optional-parts-kestrel-setup)) |

A command counts only as the first word. For a prompt that starts with one: `kestrel -- dark matter?`

| Option | What it does |
|---|---|
| `--model NAME` | Starts with another model; `kestrel models` lists them. In a chat: `/model`, `/model NAME` |
| `--low-ram` | Starts Qwen with less RAM: about 7 GiB more stays free, at 63 instead of 89 tokens/s (measured with the normal model only) |
| `--no-computer-use` | Laptop mode without desktop windows. They are on by default, if `computer-use-linux` is installed; this repo does not install it ([guide](docs/usage/computer-use.md)) |
| `--restart` | Stops a running Qwen first. Needed to start with another model than the running one, or to turn on `--low-ram` |
| `--keep 30m` | The model stays loaded for so long after you leave, and the next kestrel is ready at once. Off by default, at most `12h`. It holds about 15 GB of RAM, and ends early on battery, when less than 4 GiB of RAM stay free, or with `kestrel stop` |
| `--profile plain\|short\|deep` | How deep research goes |
| `--think auto\|off\|low\|normal\|high` | How much Qwen thinks in laptop mode (default `auto`) |
| `--tools full\|readonly\|web\|none` | What Qwen may use in laptop mode (default `full`). `readonly`: web and reading files; `web`: web only, plus looking up saved notes |
| `--abliterated` | Abliterated Qwen in the VM; with `--chat` in laptop mode |
| `--net tor` | Dark web research in the VM with the chosen model, so normal Qwen unless you add `--abliterated` |

Inside kestrel:

| Command | What it does |
|---|---|
| `/mode chat\|auto\|direct\|web\|dark` | `chat` is laptop mode, the others are VM modes. Going from VM to laptop starts a new chat |
| `/profile auto\|plain\|short\|deep` | Depth of research |
| `/think auto\|off\|low\|normal\|high` | Thinking time. `auto` picks a level for each question; large work on a program gets high; in a long chat it only rises for that, proofs and hard maths, and says so if it holds back |
| `/compact` | Summarises the older part of the chat. Also happens by itself at about 50,000 tokens |
| `/open` | Shows the last result again (L) |
| `/copy` | Copies the last answer to the clipboard; `/copy code` only its last code block. Needs `wl-copy`, `xclip` or `xsel` (L) |
| `/handoff` | Makes one text of this chat for a cloud AI: context, last file changes and the question (`/handoff QUESTION` sets it). Copies it and saves it in `handoffs/`; kestrel sends it nowhere. Lines that look like passwords or keys are removed, but read it before you paste it (L) |
| `/see` | Shows Qwen the image on the clipboard: `/see QUESTION`, or `/see FILE QUESTION`. A small vision model describes it on the CPU (no VRAM) or on an AMD graphics chip (`KESTREL_VISION_DEVICE`); needs `llama-mtmd-cli` and a model, see `KESTREL_VISION_MODEL` below. Also `/paste-img` (L) |
| `/diff`, `/undo` | Shows or takes back file changes of the last turn, up to 10 turns. Of shell commands it covers the files that the command names (L) |
| `/resume` | Lists the newest saved chats, `/resume WORDS` searches all; `/resume NUMBER` goes on with one (L) |
| `/memory` | Saved notes; `/memory show NAME`, `/memory forget NAME` (L) |
| `/dossier` | Lists kept answers; `/dossier save NAME` keeps the last answer with its sources, `/dossier show NAME` shows one. VM modes have a list of their own, and there "save this as NAME" does the same |
| `/goal OBJECTIVE` | Qwen writes a checklist and works on it in rounds until the end is checked. `/goal status`, `pause`, `resume`, `cancel`; Esc pauses, Ctrl-G shows the steps. It stops after 25 rounds, when it is stuck, and at every question to you: risky actions still need your yes (L) |
| `/skills` | Instructions for special tasks that others wrote, in `~/.local/share/kestrel/skills/`. New ones are off: `/skills on NAME`, `/skills off NAME`. `/skill NAME QUESTION` uses one now. See [skills and packs](docs/usage/skills.md) (L) |
| `/pack` | Your own notes for a subject: `/pack NAME` loads one for this chat, `/pack new NAME` makes one, `/pack off` takes them out (L) |
| `/learn` | What went wrong lately. `/learn test` saves the last question as a test, `/learn try` lets Qwen propose a rule, which is kept only if the test passes more often with it and you say yes. See [learning](docs/usage/learn.md) (L) |
| `/sure QUESTION` | A checked answer, up to 4 minutes: kestrel lets your tests decide (in a copy of the project, your yes brings the change in), compares two calculations, or looks up quotes, and says what was checked, what agreed and what is unsure. Esc keeps the best answer so far. See [/sure](docs/usage/sure.md) (L) |
| `/terminals` | What Qwen keeps open, such as a debugger or a serial monitor (at most 2); `/terminals close NUMBER` ends one (L) |
| `/voice` | Speak instead of typing, also Ctrl-R (page: microphone button or Alt+V). Up to 120 s, turned into text on this laptop; the text goes into the input and is never sent by itself. See `KESTREL_WHISPER_CLI` below |
| `/footprint` | What the public web says about you, or an adult who agreed, or your child: `/footprint "FULL NAME" USERNAME EMAIL PHONE about: CITY, SCHOOL`. Also `/osint`; `list`, `show N`, `delete N`. See [below](#checking-your-own-footprint) |
| `/schedule` | Lists scheduled tasks; also `/schedule inbox`, `open N`, `run NAME`, `pause NAME`, `resume NAME`, `delete NAME` (L) |
| `/stop` | Stops Qwen, like Esc |
| `/setup` | What is installed for kestrel, and what of it is on. `kestrel setup` in a terminal changes it |
| `/clear`, `/status`, `/help`, `/quit` | New chat, settings and free RAM, help, exit |

(L) = laptop mode only. `/copy`, `/handoff` and `/resume` also need `--tools full`, and so do `/goal`, `/sure`, `/skills`, `/pack`, `/learn`, `/terminals` and `/footprint`. Keys: Esc stops, the mouse wheel and PgUp/PgDn scroll the chat (hold Shift to select text with the mouse), Ctrl-T shows the thinking, Alt-Enter makes a new line. `@path` puts a file into the question: a list opens while you type, Up/Down choose, Tab or Enter insert, Esc closes it; a file dropped on the terminal becomes such an `@path`, also a picture or a scanned PDF, which Qwen then looks at itself; `@path:10-20` takes only these lines (L, `--tools full`). Pasted text, also with several lines, waits in the input line until you press Enter. While Qwen works, Enter puts a message into a queue (at most 5; above the input line you see how many wait and the oldest one). They are sent one after the other, but only after an answer that ended well: Esc or `/stop` stops Qwen and gives them back to you. Up on an empty line takes back the newest one. Commands wait until Qwen is done. Up and Down move between lines, then through the history; Ctrl-A, Ctrl-E, Ctrl-W and Ctrl-Left/Right work as in a shell.

Qwen starts by itself and stops when you leave. Loading takes 35 to 39 s, most of it reading the model from the disk. The screen and the page are open meanwhile: write already, and it is sent when the model is ready. Esc cancels. Notes, chats, dossiers and handoffs are plain files in `~/.local/share/kestrel`. VM modes keep only the answers you save (in `vm/dossiers/` there); their research files are deleted after each answer.

In laptop mode a new chat starts with the project's own instructions: from the root of the git repository and from the working folder, the first of `KESTREL.md`, `.kestrel.md`, `AGENTS.md` and `CLAUDE.md` that is there (12,000 bytes together). `KESTREL.md` is for rules that only kestrel should follow.

## Install

```bash
git clone https://github.com/aman696/cachyos-replica.git ~/cachyos-replica
cd ~/cachyos-replica
git submodule update --init
cargo build --release --manifest-path tui/Cargo.toml
bin/kestrel --help
```

Requirements, WARP, Tor, SearXNG and VM images: [docs/installation](docs/installation/README.md). VMs by hand: [vm/USAGE.md](vm/USAGE.md).

Optional: with [Lightpanda](https://github.com/lightpanda-io/browser) on `PATH`, laptop mode can also read pages that need JavaScript. Without it, those pages are reported as unreadable.

Optional: with `pdftotext` (poppler) on `PATH`, `open` and `read` also read PDFs: up to 12 MiB from the web and 32 MiB from the laptop, the first 2,000,000 characters of text (over 500 pages). Qwen reads a long one in parts; when the context gets full, its notes replace the older parts and it reads on. A question can take as many tool steps as it needs; Esc stops it.

Optional: scanned PDFs without text, and image files, are read by OCR, at most 3 pages at a time. Variables: `KESTREL_RAPIDOCR_DIR`, `KESTREL_OCR_MODEL` and `KESTREL_VISION_MODEL` below.

| Reader | For | Runs |
|---|---|---|
| RapidOCR | Print and tables. Keeps the columns; an empty cell is shown as `(blank)` | Always first, on the CPU, 1 to 2 s a page |
| PaddleOCR-VL | Formulas, handwriting, other scripts | If Qwen asks for it |
| Qwen3-VL | `/see`, drawings, plots, photos | If you or Qwen ask for it |

A slow reader runs once a page and for about 2 minutes an answer. What is still blank then is reported as unreadable. The slow two run on the CPU, or on an AMD graphics chip with `KESTREL_VISION_DEVICE=vulkan`; the NVIDIA card stays free for Qwen.

In laptop mode Qwen can also:

- list the functions and types of source code with their lines, and read one of them (`symbols`: Rust, Python, C, C++, JavaScript, TypeScript);
- zoom into a part of a PNG, JPEG, GIF, BMP or PDF page, up to 4 times larger, and read its text (`crop_image`). WebP must be converted first. The crops are private files that go when the chat is cleared or kestrel ends;
- look at a page, drawing or game that it made before it shows it to you (`look_at`): a hidden Firefox, Zen or LibreWolf without internet draws it, kestrel reports errors, empty pictures and cut or overlapping text, and Qwen looks at the picture itself. For that the engine must read images (Strata: `--vision` and a `vision` section in the run config). Without it Qwen is told that nobody has looked at the picture;
- keep up to 2 terminals open for programs that ask something (`pty_open`). The rules of `bash` apply to what it types, and it never types passwords. A terminal ends after 30 idle minutes, with a new chat or a change of mode.

Code blocks and diffs in these languages have colours, in the terminal and in the page. A block over 30 KB stays plain.

Optional: with a small embedding model, `/resume WORDS` and Qwen's own search of old chats and notes also find by meaning, not only by the same words (`KESTREL_EMBED_SERVER`, `KESTREL_EMBED_MODEL` below). It runs on the CPU and ends after an idle minute.

## Checking your own footprint

`/footprint` asks before every run, and only you can start it. It runs a fixed set of searches, reads at most 25 public pages without logging in anywhere, follows at most three usernames one step further, and separates likely matches from possible namesakes.

- Every finding is a quote with its address. Emails, phone numbers, postal addresses and birth dates that you did not type are masked, and what looks like a password is removed. Masking goes by patterns, so an unusual spelling can slip through.
- `--dark` (after `/mode dark`) also asks onion search engines, each time for one email, username or phone number alone, never for the name. Each word gets its own VM over Tor.
- The result is saved only in `~/.local/share/kestrel/footprints/`, for you alone, and never goes into chats, memory or exports.
- Finding nothing does not prove that nothing is there.

## Safety

- **Laptop mode has full access and no sandbox.** This is the owner's decision. Qwen runs commands and edits files as you, without asking. A web page that fools the model can do what you can do. Exceptions: once a chat has read web text, kestrel asks before it runs something it downloads. Once it has also read local text (files, command output, notes, windows), it asks before a command that can send something out (`curl`, `ssh`, `git push` and the like) and before it opens an address that is not from you, a search or a page. This checks the usual forms only; a script that Qwen writes to a file can still get past it.
- **For web questions prefer the normal model.** The abliterated one is easier to fool ([test results](docs/HANDOFF.md#injection-test-in-kestrel)).
- `bash` commands have a memory limit (4 GiB) and a time limit (120 s). They protect against runaway commands, not against attacks.
- **The dark web runs only in the VM.** There Qwen has no laptop tools, files or memory. A host check (`search/gate.py`) inspects every result.
- **Scheduled tasks can only read.** Nobody watches them, so they get no shell, no file changes and no desktop. Their timer is off until you turn it on. Their results come from web text and can be wrong.
- **Qwen can see and use your desktop windows** (`--no-computer-use` turns this off). Once web text is in the chat, it must show you its steps first and needs your yes; pay, delete, send and install buttons and terminals ask again.

More: [SECURITY.md](SECURITY.md).

## Folders

| Path | Content |
|---|---|
| `tui/` | `kestrel`, in Rust |
| `vm/` | `cachy`, the VM launcher, its guest programs and tests |
| `vm/relay/` | Model relay into the VM, and the check that the engine is offline |
| `net/` | Network filter for VMs (WARP or Tor), service channel |
| `search/` | deepscout: research VM, host gate (submodule) |
| `bin/` | Commands: `kestrel`, `cachy`, `cachy-research`, `searxng-host` |
| `scripts/` | `kestrel-watch`, `kestrel-schedule`, tests, lint, SearXNG install |
| `docs/` | [Usage](docs/usage/README.md), [installation](docs/installation/README.md), [architecture](docs/architecture/README.md), [decisions](docs/decisions/README.md), [handoff](docs/HANDOFF.md) |
| `trust/` | Hashes of trusted VM images (the real records are not in git) |

## Optional parts: `kestrel setup`

```bash
kestrel setup          # shows a table, then asks what to turn on
kestrel setup --check  # only shows it; exit 1 if something that is on does not work
```

It looks for the picture model, the OCR readers, voice, finding by meaning, computer use, mouse access, web search and the VM parts: on `PATH`, in `~/.local/bin`, `/mnt/shared/AI/tools` and `KESTREL_MODELS_DIR`. Each find gets a short harmless test without network. It downloads and installs nothing, and never uses the NVIDIA card. Without your yes nothing is written: Enter alone, Esc and Enter, or Ctrl-C leaves.

What you turn on goes into `~/.local/share/kestrel/settings.toml`, one line per setting, for example `vision_device = "vulkan"`. You can edit it by hand; a wrong line is named, and then none of the file is used. An environment variable from the table below wins over the file, and an empty one turns the line of the file off. The key is the variable without `KESTREL_`, in small letters: `vision_cli`, `vision_model`, `vision_mmproj`, `vision_device`, `ocr_model`, `ocr_mmproj`, `rapidocr_dir`, `whisper_cli`, `whisper_model`, `embed_server`, `embed_model`, `keep`.

## Environment variables

You need none of these for daily use. An empty default means "not set".

**kestrel**

| Variable | Default | Purpose |
|---|---|---|
| `KESTREL_QWEN_DIR` | `/mnt/shared/AI/qwen4` | Folder with `run-qwen4.sh`, which starts and stops Qwen |
| `KESTREL_BASH_MEM` | `4G` | Memory limit of one `bash` command: at least `16M`, a percentage such as `25%`, or `off`. Other values give the default. Needs a systemd user session; without one there is no limit |
| `KESTREL_KEEP` | off | How long the model stays loaded after the last screen or page, such as `30m`; like `--keep`, which wins |
| `KESTREL_GOAL_MAX_STEPS` | `25` | Rounds of one `/goal`, 1 to 200 |
| `KESTREL_WHISPER_CLI`, `KESTREL_WHISPER_MODEL` | `whisper-cli` on `PATH`; no model | For `/voice`: whisper.cpp's `whisper-cli` and a model such as `ggml-small-q5_1.bin` (190 MB, from Hugging Face `ggerganov/whisper.cpp`). Runs on the CPU, about 4 s for 11 s of speech |
| `KESTREL_EMBED_SERVER`, `KESTREL_EMBED_MODEL` | | For finding by meaning: a `llama-server` and an embedding model such as `embeddinggemma-300M-Q8_0.gguf` (334 MB). Both must be set, else kestrel searches by words |
| `KESTREL_EDIT_FORMAT` | | `hashline`: Qwen edits files by line tags instead of by exact text. An experiment, not measured yet |
| `KESTREL_AUTO_VERIFY` | on | `off`: no second look at answers, no check of changed code by kestrel, and no reminder to run it. Otherwise, in laptop mode, proofs and hard maths, answers Qwen was unsure of and calculations done without a command get a check of at most 12 s (`checking answer…`, then `✓ verified` or a correction; Esc skips it). Not in chats over 12,000 characters, after web pages, in deep research, with limited tools or with MiroThinker |
| `KESTREL_SAMPLING` | | `card`: Qwen picks its words with the values of its makers (temperature 1.0 with thinking, 0.7 without; `top_p`, `top_k`, `min_p` are sent too). Otherwise kestrel sends only temperature 0.6, and Strata adds the same `top_p` and `top_k` itself |
| `KESTREL_CODE_LOGPROBS` | on | `off`: in turns about code kestrel does not ask how sure Qwen was of its words, so being unsure brings no second look there |
| `KESTREL_LEARN` | on | `off`: failures are not noted, `/learn` is refused, and Qwen does not see the rules |
| `ASK_MODEL` | `qwen4-35b-a3b-ud-iq3_xxs` | Model name kestrel sends to the engine; only for the model it started with, not after `/model` |
| `CACHY_ALLOW_LLAMA_SERVER` | | `1` also accepts a loopback-only `llama-server` without tools as the engine, if no model was chosen (also for the VM relay). Not needed for `--model mirothinker` |
| `KESTREL_MODELS_DIR` | `/mnt/shared/AI/models` | Folder with `run-mirothinker.sh` and its model |
| `KESTREL_VISION_MODEL`, `KESTREL_VISION_MMPROJ` | `Qwen3VL-4B-Instruct-Q4_K_M.gguf`, `mmproj-Qwen3VL-4B-Instruct-F16.gguf` in `KESTREL_MODELS_DIR` | Model for `/see`, and for drawings, plots and photos that Qwen opens itself, from Hugging Face `Qwen/Qwen3-VL-4B-Instruct-GGUF` (3.3 GB) |
| `KESTREL_RAPIDOCR_DIR` | `/mnt/shared/AI/tools/rapidocr` | Python environment with RapidOCR, which reads scanned PDFs, image files and pictures of windows (about 400 MB, no GPU): `uv venv --python 3.12 DIR`, then `uv pip install --python DIR/bin/python rapidocr==3.10.1 onnxruntime==1.26.0`. Take no `onnxruntime` from 1.29 on: it reports to Microsoft. Scanned PDFs also need `pdftoppm` |
| `KESTREL_OCR_MODEL`, `KESTREL_OCR_MMPROJ` | `PaddleOCR-VL-1.6-GGUF.gguf`, `PaddleOCR-VL-1.6-GGUF-mmproj.gguf` in `KESTREL_MODELS_DIR` | The careful reader, for formulas, handwriting and scripts such as Hindi (not for tables: it loses numbers); without RapidOCR it also reads plain print. A large model, from `PaddlePaddle/PaddleOCR-VL-1.6-GGUF` (1.8 GB). PDFs also need `pdftoppm` |
| `KESTREL_VISION_CLI` | `llama-mtmd-cli` on `PATH` | Full path of another `llama-mtmd-cli`, for example the one in llama.cpp's `ubuntu-vulkan-x64` release, or built with `-DGGML_VULKAN=ON` |
| `KESTREL_VISION_DEVICE` | `cpu` | `vulkan` (or `Vulkan0`): the image models run on the graphics chip of an AMD processor (RapidOCR always stays on the CPU). Needs a `llama-mtmd-cli` with Vulkan and Mesa's driver (`vulkan-radeon`), and 1 GiB more free RAM; it is stopped if less than 1.5 GiB stay free. The NVIDIA card stays invisible to it. If it does not work you get the error; the CPU does not take over |
| `KESTREL_VISION_VK_ICD` | `radeon_icd.x86_64.json` or `radeon_icd.json` in `/usr/share/vulkan/icd.d` | The file that names Mesa's Vulkan driver for AMD. Files of other drivers are refused |
| `SEARXNG_HOST_DIR` | `/mnt/shared/AI/searxng-host` | SearXNG on the laptop (`bin/searxng-host` and its installer) |
| `KESTREL_GUI_INDICATOR` | `1` | `0` turns off the mark on the screen while Qwen uses a window |
| `KESTREL_DATA` | `~/.local/share/kestrel` | Data folder of `kestrel watch` and `kestrel schedule` only. The kestrel screen does not use it, so with it set the two do not share scheduled tasks |
| `XDG_DATA_HOME` | `~/.local/share` | kestrel keeps its data in `kestrel/` below it |
| `NO_COLOR` | | Any value turns colours off |

**Virtual machines (`cachy`)**

| Variable | Default | Purpose |
|---|---|---|
| `CACHY_HOME` | `/mnt/shared/AI/vm/cachy-sessions` | Sessions |
| `CACHY_IMAGES` | `/mnt/shared/AI/vm/cachy-m3` | VM images |
| `CACHY_TRUST` | `~/cachyos-replica/trust/base-images.json` | Hashes of trusted images. Set it if the repo is somewhere else |
| `CACHY_NET_SOCKS` | `127.0.0.1:40000` | WARP proxy for `network = "internet"`; must be on loopback |
| `CACHY_TOR_SOCKS` | `127.0.0.1:9050` | Tor for `network = "tor"`; must be on loopback |
| `CACHY_NET_BYTE_CAP` | `8589934592` (8 GiB) | Most traffic per session, both directions together |
| `XDG_RUNTIME_DIR` | `/run/user/UID` | Sockets and state in `cachy/` below it |
| `XDG_CACHE_HOME` | `~/.cache` | Cache in `cachy/` below it |

**Research (`cachy-research`, deepscout)**

| Variable | Default | Purpose |
|---|---|---|
| `CACHY_REPO` | the folder above `search/` | Where to find this repo |
| `CACHY_RESEARCH_HOME` | `/mnt/shared/AI/vm/cachy-research` | Research VMs |
| `CACHY_RESEARCH_JOBS` | `/mnt/shared/AI/vm/cachy-research-jobs` | Results of research jobs (kestrel reads it too) |
| `CACHY_RESEARCH_BASE` | `base-20261216-node` | Base image of the research VMs |
| `DEEPSCOUT_DEPS` | `/mnt/shared/AI/vm/deepscout-deps` | Page cleaner, PDF reader, reranker and fact-check model |
| `DEEPSCOUT_MINICHECK_DIR` | `models/minicheck-ft5` in `DEEPSCOUT_DEPS` | Fact-check model |
| `MINICHECK_PYTHON` | | Python with the libraries for the fact check; tried before two built-in places |

Set inside the research VM by `cachy-research`, or left at their defaults: `SCOUT_MODEL` (`qwen4-35b-a3b-ud-iq3_xxs`), `SCOUT_RELAY` (`http://127.0.0.1:8095/v1/chat/completions`), `DEEPSCOUT_SITE` (`/tmp/deepscout-site`), `DEEPSCOUT_MODEL_DIR` (not set).

The tests also use `TMPDIR` (default `/tmp`). `make test` uses `trust/base-images.example.json` when `CACHY_TRUST` is not set.

## Tests

```bash
make check       # everything that runs offline: make test, then make lint (about 1 minute)
make test        # host tests: no VM, images or network
make lint        # ruff, shellcheck, clippy
make test-kvm    # real VMs; needs the images and AC power
```

`make check` also fails on a warning or a skipped test. On 2026-12-24 it ran 2,516 checks in 19 suites, 1,150 of them kestrel's Rust tests. GitHub Actions runs `make test` and `make lint` on every push, deepscout's tests in `search/` included.

`scripts/test-injection-kestrel.py` tests planted instructions against the live model; `make test` runs only its self-test (`--dry`). Results: [docs/HANDOFF.md](docs/HANDOFF.md#injection-test-in-kestrel).

Options of kestrel for testing, not in `--help`:

| Option | What it does |
|---|---|
| `--plain` | No full-screen interface; questions are read line by line |
| `--chat`, `--auto` | Force laptop mode, or VM mode with the router |
| `--net internet\|none` | `none`: VM mode without research. `internet`: normal web; stays in laptop mode unless `--auto` or `--abliterated` is given. `--force-net` is the old name |
| `--dry-route` | Print only what the router would do (VM mode, no VM is started) |
| `--strict-confirm` | Ask before research results are used (VM modes) |
| `--no-minicheck` | Skip the fact-check model (VM modes) |
| `--compact-at TOKENS` | Compact the chat at another size |
| `--check-engine [PORT]` | Only check that the engine is offline and has no tools (default port 8095) |

`--start` is still accepted and does nothing: Qwen always starts by itself.

## History

Old milestones, image builders and research are in the tag `archive/pre-restructure-2026-12`. Release 1.0.0 is the tag `v1.0.0`. To look at them:

```bash
git worktree add ../cachy-archive archive/pre-restructure-2026-12
```

Measured results: [RESULTS.md](RESULTS.md). Changes: [CHANGELOG.md](CHANGELOG.md). Plans: [ROADMAP.md](ROADMAP.md). Before changing code: [CONTRIBUTING.md](CONTRIBUTING.md) and [AGENTS.md](AGENTS.md).

## License

[MIT](LICENSE).
