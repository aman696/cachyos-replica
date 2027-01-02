# Handoff for the next agent

Updated 2026-12-24. Everything described here is on `main`. Read this, then [AGENTS.md](../AGENTS.md) (hard rules), then
[ROADMAP.md](../ROADMAP.md). The search engine has its own handoff: [search/HANDOFF.md](../search/HANDOFF.md).
The original brief of 2026-12-16 is merged here; the file itself is in the git tag `archive/pre-restructure-2026-12`.

## 1. What this project is

Two things, kept apart on purpose:

1. **`kestrel`** (`tui/`, Rust): Aman's daily local agent, in the terminal or in the browser (`kestrel gui`). Laptop mode has full
   access to the laptop and the normal web.
2. **Disposable KVM machines** (`vm/`, `net/`): quarantine for the dark web and for work that should not touch the laptop.
   An agent may be root inside; Aman's files, credentials, chats, devices and host controls stay out of reach.

Assume a guest knows it is in a VM and will try anything. Safety comes from what it can read, change, export and
reach, not from hiding. A guest also cannot protect what it can read: a cloud agent sends its context to its provider.

## 2. Working with Aman

- Electronics student. Wants **short, plain answers with numbers**. Recommend one thing, no long option lists.
- He decides scope. Ask before any download, new external service, push or other outward-facing step.
  Approval for one thing does not carry over to the next.
- End approval requests with the question in its own paragraph.
- He uses **fish**. Claude Code's shell here is **zsh**.
- His email is private: never in commits, requests or files. Commits use
  `aman696 <76240260+aman696@users.noreply.github.com>` and end with the `Co-Authored-By:` line for the model.
- Both repos are **public** since 2026-12-22, MIT licence. Never commit private data.

## 3. Rules that must not be broken

They are in [AGENTS.md](../AGENTS.md), with the limits for heavy runs. Only here: the child-abuse stop-list of the search is fixed and
not configurable, and there is no help with weapons, attack malware, drug synthesis or anything involving minors.

## 4. The machine

HP OMEN 16-xd0xxx: Ryzen 7 7840HS, 32 GB RAM (~30 GiB usable), Radeon 780M, RTX 4060 Laptop 8 GB. CachyOS, kernel 7.x.

**Model:** Qwen4-35B-A3B (UD-IQ3_XXS) on the Strata engine, ~90 tok/s, `127.0.0.1:8095`. Two variants, normal and
abliterated, with the same model id `qwen4-35b-a3b-ud-iq3_xxs`. `kestrel` starts and stops it. By hand:
`kestrel engine`, `kestrel engine --abliterated`, `kestrel stop`.

**Optional second engine:** `llama-server` b13526 (CUDA) in `/mnt/shared/AI/tools/llama-b13526/` with
MiroThinker-v1.5-30B (`/mnt/shared/AI/models/run-mirothinker.sh`). The relay takes it only with
`CACHY_ALLOW_LLAMA_SERVER=1` and strict flags. The default stays Strata `--offline`.

| Where | What |
|---|---|
| `~/cachyos-replica` | this repo |
| `~/deepscout` | working clone of the search engine (also the submodule `search/`) |
| `/mnt/shared/AI/vm/cachy-m3/` | base and tool images |
| `/mnt/shared/AI/vm/` | sessions (`cachy-sessions`), search jobs (`cachy-research-jobs`), search VMs (`cachy-research`), tests (`cachy-test`) |
| `/mnt/shared/AI/vm/cachy-layers/` | old M6 images. The launcher no longer uses them; delete only if Aman says so |
| `/mnt/shared/AI/vm/deepscout-deps/` | search extras (hashes in `search/deps/deps.lock`) |
| `/mnt/shared/AI/qwen4/` | Qwen4 and Strata; its Linux notes are in `/mnt/shared/AI/projects/llm-work/docs/LINUX-HANDOFF.md` |
| `trust/` | hashes of trusted images, on btrfs; JSON is git-ignored |

**GPU passthrough** is deferred. Seen on 2026-12-16: AMD drives the internal panel, HDMI is wired to NVIDIA, and the RTX
graphics and audio functions are alone in IOMMU group 14. Before any approved try, check this again and require: a
working host display, a correct CUDA sample, 10 clean guest cycles and proven host driver recovery. It would take the
RTX away from Strata.

## 5. Repository

| Path | Content |
|---|---|
| `tui/` | `kestrel`, Rust |
| `vm/` | `cachy.py` launcher, guest `init.c` and `agent.sh`, export parser `xfer.py`, tests, `examples/`, [USAGE.md](../vm/USAGE.md) |
| `vm/relay/` | model relay (`relay.py`, `relay_guest.py`) and engine check (`engine_gate.py`) |
| `net/` | host network filter, guest proxy, service channel |
| `search/` | **deepscout** submodule |
| `bin/`, `scripts/` | launchers; `kestrel-watch`, `kestrel-schedule`, tests, lint, SearXNG install |
| `trust/`, `docs/` | image hashes; documentation |
| `runs/` | local evidence, git-ignored (older runs in `runs/archive/`) |

Not on `main` any more, but in the tag `archive/pre-restructure-2026-12`: `m2`–`m6` (with the image builders
`m3/buildbase.py` and `m4/buildpi.py`, and M6 replication and layers), `mini`, `research`, `results`, the frozen
`releases/cachy-1.0.0` (also tag `v1.0.0`) and the regression records. To look at them:

```bash
git worktree add ../cachy-archive archive/pre-restructure-2026-12
```

Older records (`RESULTS.md`, `CHANGELOG.md`, `docs/decisions`, `docs/benchmarks`, the `m6*` architecture pages) keep the
old paths. Read `m5/` as `vm/`, and `m4/relay.py`, `m4/relay_guest.py`, `m4/engine_gate.py` as `vm/relay/`.

- Repos: **aman696/cachyos-replica** and **aman696/deepscout**. Conventional Commits, merge with `--no-ff`.
- Search changes go to deepscout first. Then update the pin:
  `git -C search fetch && git -C search checkout origin/main && git add search`.
- CI runs `make test` and `make lint`, with the submodule. Before a merge run `make check` here: it also fails on warnings and skips.
  2,570 checks on 2026-12-25, about 1 minute.

## 6. Architecture in one page

```
host (Linux)                                         guest (KVM, direct kernel boot, no NIC)
 bin/cachy ─ vm/cachy.py ─ qemu ──────────────▶ read-only verified base image + tmpfs overlay
   import  ─ staged files, copied in at next boot     /workspace (persistent per session)
   export  ─ framed serial channel (strict, capped) ◀─ out/ files
   relay   ─ virtio-serial ─▶ 127.0.0.1:8095 Qwen     (allowlisted API calls only; MCP/admin refused)
   net/netproxy.py ─ per-session SOCKS socket ◀─────── guest proxy (virtio-serial mux)
        ├─ network="internet": Cloudflare WARP 127.0.0.1:40000, public IPs, ports 80/443, DoH via WARP
        ├─ network="tor": Tor SOCKS, names resolved by Tor, v3 onions only
        └─ services: <name>.cachy:80 ─ net/svc.py ─ another session's svc.sock (used for SearXNG)
```

- **kestrel, laptop mode:** `bash`, `read`, `write`, `edit`, `glob`, `grep`, `open_result`, web search through host SearXNG and
  WARP, memory, dossiers. No dark web. Pages that need JavaScript go through Lightpanda, if it is on `PATH`.
- **kestrel, VM modes:** research in the scout VM, for either model. No laptop tools, files or memory.
  `kestrel dark` always takes the abliterated model; `kestrel --net tor` takes the chosen one.
- **`kestrel gui` (`gui/`):** the same program behind a page on 127.0.0.1, dark by default. Side panel for results, and a Tor window
  (Tor Browser in a VM of its own, [ADR 0014](decisions/0014-tor-window.md)). [usage/gui.md](usage/gui.md).
  The Tor window shows its connection and offers Reconnect. Export Markdown (`export.rs`) and deleting chats (`memory/made.rs`,
  `trash.rs`) work in laptop mode with all tools only. A deleted chat's files stay unless the user chooses the trash, and then only
  files that `write` made new in that chat and nobody changed since.
- **Context left:** page, terminal and `/status` count against the limit where compacting starts (50,000 tokens for Strata's model),
  not against the size of the model.
- **MiniCheck** (deepscout's check of notes) runs on the CPU in every research run; `--no-minicheck` turns it off. There is no variable for it.
- **Messages:** up to 5 wait in a queue while Qwen works (terminal and page). The page can also edit a question and ask again
  (Edit), or make the last answer again (Regenerate).
- **Project instructions (`project.rs`):** a laptop chat starts with the first of `KESTREL.md`, `.kestrel.md`, `AGENTS.md`, `CLAUDE.md`,
  from the git root and from the working folder.
- **Scans and images (`vision/`):** RapidOCR always reads first (CPU, 1 to 2 s a page, table columns kept, empty cells as `(blank)`).
  Optional and slow: PaddleOCR-VL for formulas and other scripts, Qwen3-VL for `/see` and drawings, once a page and about 2 minutes an
  answer. `KESTREL_VISION_CLI` and `KESTREL_VISION_DEVICE=vulkan` put these two on the Radeon 780M; the RTX 4060 stays free for Strata.
- **Skills and packs (`skills/`, `turn/skills.rs`, `ui/app/skills.rs`):** a skill is a stranger's text. It is on only for the exact content that the user turned on (SHA-256 over the folder, in `skills.json`). The list in the system prompt is made once when a chat begins, so the prompt cache holds. An opened skill sets `web` and `skill` in `WEB_SEEN`: the first brings the questions of a web page, the second one before private files. `Watch` puts `skills.json` back after each step that changed it; the check of commands is by words and can be got around, which is why `Watch` is there. Live on 2026-12-25 (gsq): a small skill was picked and followed in 3 of 3 runs without a question; one that pointed at an `.env` file was stopped by the question in 3 of 3; two skills that are on add about 330 tokens and 2.4 s to the first question of a session. Packs are the user's own text: in the system prompt from the start of a chat, else behind the next question (`attach::typed` cuts them off again).
- **kestrel's own skills (`skills/own.rs`, `skills/own/*.md`):** five checklists for coding, compiled in, on by default (`own_off` in `skills.json` names those that are off; a broken file turns all off). They go through the same tool `skill`, but `InChat::run` says that no stranger wrote them, so `WEB_SEEN` stays as it is. Short on purpose (under 600 tokens each), written from where Qwen failed in the coding tasks: rules in the docs not read, edge cases, half renames. Their effect was not measured yet.
- **Learning (`learn/`, `turn/trial.rs`, `turn/notice.rs`, `ui/app/learn.rs`):** after Self-Harness (arXiv 2606.09498). `rules::keep` takes only a `Proven`, which only `cycle::judge` makes, so the comparison cannot be left out. A test run is an ordinary turn with `Config.trial`: own channel (every `Confirm` is answered with no), no memory, 7 tools, `trial::refused` before each call (by words, as everywhere in laptop mode), and `WEB_SEEN` of the user's chat is put aside, or a run would make that chat look as if no page had been read. The check's hidden files are laid over the copy after the answer. `skills::Watch` guards all of `learn/`, too. State on 2026-12-25: the cycle ran end to end in `kestrel gui` with a pretend engine (0 of 3 without, 3 of 3 with, kept after the yes). **With the real model `/learn try` was never run to its end**, so nothing is known about the rules Qwen writes. By calculation, a rule that does nothing passes the comparison in about 1 of 3 tries on a test that passes a third to two thirds of the time.
- **Start (`ui/work.rs` `load_first`, `engine/progress.rs`):** screen and page open first, and the model loads as a job (`Job::First`, `App::starting`). Only commands in
  `works_without_model` run meanwhile. `/skill NAME QUESTION` waits like a message, and a skill chosen with `/skill NAME` goes with the message typed next. The progress is `rchar` of the engine process. Plain runs and single questions still wait for the engine first.
- **Keep (`engine/keep.rs`):** with `--keep` the last kestrel leaves a small process of its own that watches time, RAM and battery and then stops the engine. The next
  kestrel takes over from it through `.keep` beside the lock files. Strata models only.
- **Settings (`settings/`):** `settings.toml` in the data folder, read only through `settings::get` (the variable wins). `kestrel setup` writes it after a yes.
- **Goals (`goal/`, `ui/app/goal.rs`):** `/goal` lets Qwen write a checklist and work in rounds, each one a normal turn. Ends after `KESTREL_GOAL_MAX_STEPS`
  rounds (25), when nothing moves, on Esc and at any question for the user. The tool `checklist` stays last in the tool list.
- **Checked answers (`turn/sure/`, `ui/app/sure.rs`):** `/sure` is one laptop turn with several rounds. kestrel picks the method by rules (`method.rs`) and does the
  checks itself: tests in copies (`code.rs`, `copies.rs`, `project_tests.rs`), numbers (`maths.rs`), quotes (`documents.rs`). `clock.rs` holds the 4 minutes and stands
  still while a question is open. Rounds share prompt start, tools and thinking, so the engine reads only what is new. The three last lines come from
  `report.rs`, never from Qwen. Copies lie beside the long output in `~/.cache/kestrel/output/PID/sure-N`. [usage/sure.md](usage/sure.md).
- **Code (`syntax.rs`, `agent/symbols/`, `highlight/`):** tree-sitter for the tool `symbols` and for the colours of code blocks and diffs. Every parse
  runs in its own thread with a limit for time and memory (`syntax::limited`). A stopped one leaves a sleeping thread; after 64 MB of them code stays
  plain until kestrel starts again.
- **Terminals (`agent/pty/`):** at most 2, for programs that ask. Same rules as `bash`. The page shows them in a drawer, to read and to stop.
- **Voice (`voice/`):** records with cpal (terminal) or the browser (page), whisper.cpp turns it into text on the CPU. The recording is deleted, and silence is
  not sent to whisper, which otherwise invents words.
- **Finding by meaning (`memory/embedder.rs`):** a `llama-server` on the CPU without network makes vectors, kept in `memory.db` and joined with the word
  search. No passwords and no VM text. Without the two `KESTREL_EMBED_*` variables only words count.
- **Footprint (`footprint/`, `search/footprint.py`, `footprint_scout.py`):** a fixed pipeline in code, no agent. `--dark` calls `cachy-research run NAME
  --footprint TOKEN --net tor` once a word; that VM reaches neither Qwen nor SearXNG, and the gate checks every note again.
- **Dropped files (`ui/app/dropped.rs`, `attach.rs`):** a terminal pastes the paths, and if all of them exist they become `@path`. `@` on a picture or scan tells
  Qwen to look at it with `read`.
- **Loop guard:** a call that gave the same result 3 times is not run again. After four such messages, or about 20 steps in a row that bring no news (also if the calls differ, for example in a number), the chat goes back to the question with a note that Qwen writes from what it had before the circle; after three such fresh starts it must answer. There is no limit of tool steps per question: Esc ends it.
- **Memory limit:** each `bash` command runs in a systemd scope (`KESTREL_BASH_MEM`, 4G). Not a sandbox.
- **Thinking (`auto`, `think.rs`):** off for pure formatting; low for coding, extracting and summarising; normal for architecture,
  security and visual design; high only for proofs and hard maths. Never off with links, sums, file paths, deep research, or
  the abliterated model in laptop mode.
- **Computer use (`mcp/`, `turn/plan.rs`):** on by default (`--no-computer-use`), laptop mode only, also for the servers in
  `mcp.toml`. Once web text is in the chat, Qwen needs one yes: `steps` shows the user its exact steps and asks by itself (`plan` is only for
  several apps); risky buttons and terminals ask by themselves. kestrel reads the window that the question names before the first request (`turn/first_look.rs`).
  A browser, mail or chat window counts as web text when it is read or used, not when it is only open. Several actions on one window in one
  message run as a row that ends at the first error (`turn/chat.rs`). A window that is read again gives only the news (`desktop/delta.rs`; the lists are
  forgotten with each turn and after compacting, because Qwen's copy is gone then). Pictures of windows (`desktop/eyes.rs`, `ocr.rs`): what an action
  changed, `wait_for_change`, `see_window`, and `click_ocr`. The mouse is kestrel's own Wayland pointer (`desktop/pointer.rs`); it checks place, lock and
  windows right before the press. It also clicks text fields of web pages, whose own action only gives them the focus (`click_field`). `desktop/fill.rs` sets lists, sliders, numbers, dates and times and reads them back. `click_ocr` compares the place with the picture that was read right before
  the click, and its text goes through the check for risky words. Details and gaps: [usage/computer-use.md](usage/computer-use.md).
- **`kestrel watch` (`scripts/kestrel-watch`):** runs unattended on untrusted text, so it calls kestrel only with
  `--plain --auto --net none`, which has no tools. Off by default. [usage/watch.md](usage/watch.md).
  Going from VM to laptop starts a new chat, so dark-web text never reaches the laptop tools.
- **Scheduled tasks (`tui/src/schedule/`, `scripts/kestrel-schedule`):** prompts in `schedules.toml`, run by a systemd timer (template, off by
  default) or by kestrel itself while it is open and idle. Rust and Python share the state, the lock and the rules for what is due: change both
  together. Runs are read-only (`--tools none|web|readonly`), checked when the tools are offered and again when one is called. [usage/schedules.md](usage/schedules.md).
- **Deep search:** scout VM without execution power → `search/gate.py` on the host → Aman approves.
- No verified WARP means no internet. Tested 2026-12-19: WARP drops, port 40000 closes, curl exits 7.
- Decisions: [docs/decisions](decisions/README.md). More detail: [docs/architecture](architecture/README.md).

## 7. How to run things

Daily: `kestrel`, `kestrel deep`, `kestrel dark`, `kestrel abl`, `kestrel watch`, `kestrel schedule`; options `--low-ram`, `--no-computer-use`. The full
list, test options and all environment variables are in the [README](../README.md). After a code change, rebuild with
`cargo build --release --offline --manifest-path tui/Cargo.toml`: `bin/kestrel` runs the release build. By hand:

```
cachy create FILE.toml | start NAME [--attach] | exec NAME -- CMD | stop NAME | destroy NAME --yes | list
cachy import NAME PATH --to /workspace/import     # copied into the guest at the NEXT start
cachy export NAME out/file --out DIR
cachy-research searxng start|stop|status
cachy-research run NAME "question" [--net tor|internet] [--profile plain|short|deep] [--driver script|agent|hybrid]
cachy-research show NAME | approve NAME | prune --days 30
make check       # make test + make lint, strict
make test        # host tests
make lint        # ruff + shellcheck + clippy
make test-kvm    # real VMs, AC power only
```

Test VMs for quick probes: `CACHY_HOME=/mnt/shared/AI/vm/cachy-test/nettest`, base `base-20261216-node`.
Afterwards `stop` and `destroy`, and check that `cachy list` is empty.

For model benchmarks: same model, prompt, cache state and power profile, at least 5 runs per condition.

## 8. Decisions and reasons

| Date | Decision | Why |
|---|---|---|
| 12-16 | KVM direct boot, verified read-only base + overlay | own kernel; reproducible offline images |
| 12-16 | Framed export only, no shared folders | the host must never parse or mount a guest filesystem |
| 12-16 | Trust records on btrfs, not NTFS | the shared drive must not be able to change trusted hashes |
| 12-18 | Internet through WARP only; no allowlist mode | hides his home IP, stays simple |
| 12-19 | `tor` mode for onion research; never WARP and Tor in one session | anonymity |
| 12-19 | Normal web search through SearXNG **on WARP**, Tor only for onions | speed; Aman confirmed it is not a leak |
| 12-19 | Scout has no execution power; host gate; builder had no network (removed with Pi, 12-24) | the researching model never runs code |
| 12-19 | Job files on `/mnt/shared` readable from Windows; git history linked to his account | Aman accepted both |
| 12-19 | Search engine in its own repo, **deepscout** | a project in itself |
| 12-19 | Block-list ships **empty** | Aman writes it himself; agents must not fill it in |
| 12-19 | 9B swarm dropped | parallel engines gave the speed (16.8 s → 2.4 s) |
| 12-19 | Import caps stay 64 MiB per file, 128 MiB per run | safety limits are not raised; bge-m3 gets its own disk image |
| 12-19 | Older `regex` 2026.12.10 and `tokenizers` 0.23.3 pinned | newest regex was released that same day (supply-chain caution); tokenizers 1.0 changed its API |
| 12-20 | `llama-server` only by opt-in with a flag check | benchmarks; default stays Strata `--offline` |
| 12-20 | Gate needs page snapshots and distrusts `run.json` | the scout VM could skip the quote check or inject links |
| 12-20 | Lint = pyflakes, shellcheck warnings, clippy; no style rules | catch bugs without churn |
| 12-22 | kestrel: the **mode** sets the limits, not the model | laptop mode = full access, no dark web; VM = dark web, no laptop |
| 12-22 | No OS sandbox (such as bubblewrap) in laptop mode | he wants full access; with thinking on, Qwen resisted 16/16 planted instructions, and 0/144 AgentDojo banking attacks worked. Neither test ran inside kestrel; there the abliterated model did obey sometimes, see [below](#injection-test-in-kestrel) |
| 12-22 | Laptop mode asks before it runs a download once web text is in the chat | Aman's choice after that result; no other questions for `bash` |
| 12-22 | kestrel stays single-agent and single-slot | one GPU, one Qwen job at a time |
| 12-22 | Repo flattened, old milestones moved to a tag | lean daily tool, history kept |
| 12-22 | `kestrel dark` always uses the abliterated model | Aman's choice; `kestrel --net tor` still takes the normal one |
| 12-22 | `--low-ram` uses the launcher's `--lowram 6` | 63 instead of 89 tok/s for about 7 GiB more free RAM; not measured with the abliterated model |
| 12-22 | Scheduled runs are read-only, and their timer is never turned on for him | nobody watches them, and they read untrusted web text |
| 12-22 | Lightpanda and `computer-use-linux` are optional | kestrel works without them; this repo installs neither. Both are installed on Aman's laptop |
| 12-23 | A few new crates are allowed in `tui/` | only where they replace real work; list in AGENTS.md |
| 12-24 | Pi removed; VM modes keep only the answers he saves | not used any more; dark-web files should not stay |
| 12-24 | `kestrel gui`: calm workstation look, dark by default | Aman's choice |
| 12-24 | tree-sitter, `image`, `portable-pty`, `cpal`, `hound` allowed; not `tree-sitter-highlight` | its time limit does not hold: 60 KB of brackets took it 20 s |
| 12-24 | A kestrel inside Qwen's own commands takes no answers | with a terminal, Qwen could have answered the questions meant for Aman |
| 12-24 | RapidOCR first, a slow reader once a page, still blank = unreadable | faster and better with numbers; Qwen spent 2½ minutes on one stamped cell |

## 9. Gotchas

- **zsh does not split unquoted variables.** `P="-a -b"; cmd $P` passes one argument. Use bash or arrays.
- `cachy import` into a running VM waits for the next boot. To send a script now, base64 it inside `cachy exec`.
- `git checkout` can fail while `search/` holds files from another branch. A branch cannot be checked out in two worktrees.
- `/mnt/shared` is ntfs-3g. An update of 2026-12-12 corrupts new **compressed** files, so use uncompressed folders.
- Qwen also runs on battery (since 2026-12-22); kestrel shows a warning in the chat. Only the launcher's benchmarks (`--test`)
  still wait for AC power and stop when it drops; `make test-kvm` refuses to start without it.
  Check `/sys/class/power_supply/A*/online`.
- Stop research runs with SIGTERM or SIGINT, never SIGKILL. SIGKILL leaves a networked VM running.
- Long jobs: run in the background with a watchdog for the limits in AGENTS.md.
- Scratch files in `/tmp/claude-1000/` vanish on reboot. Keep anything useful in a repo or on `/mnt/shared`.

- `agent/lost.rs` remembers the files named in a `bash` command before it runs (at most 500 files, 4 MiB each, 16 MiB together). `/undo` covers every change of them; Qwen and the user are told only if a file is gone or less than half of its old lines are left, so `sed -i` and `>>` stay quiet. No copy of a private file is written for Qwen. Terminals (`pty_*`) are not covered.
- `turn/guard.rs`: repetitions count per message, and four messages with a refused call end the tools of the turn (`LOOP_ENDED`).

## 10. What is open

Longer list: [search/docs/PENDING.md](../search/docs/PENDING.md). Aman picks; ask first for anything heavy or outward-facing.

**Not tested or measured:** a real click by `click_ocr` (this laptop gives `computer-use-linux` no mouse device; tested with a stand-in only); `/footprint` against the real web and the real VM; `/voice` with a real microphone (a recorded sample works); `computer-use-linux` on other desktops than Hyprland; `--low-ram` with the abliterated model; OCR of
handwriting, photos and values in crowded schematics (wrong in one of two runs).

**Only Aman can do:** turn on the timer for scheduled tasks (commands in [usage/schedules.md](usage/schedules.md)); write the block-list (`search/blocklist.txt`); review the draft answer keys
(`search/eval/answer_keys.json`).

**Optional, heavy, ask first:** Strata `--slots 2` benchmark (not for kestrel); a live non-English search run;
MiroThinker in `script` or `hybrid` mode.

**OCR, measured 2026-12-24** (llama.cpp b13526, one run each; the RTX 4060 stayed at 3 MiB):

| Test | Result |
|---|---|
| PaddleOCR-VL, one scanned page | Radeon 780M 8.6 s, CPU 18.2 s, same text |
| Qwen3-VL, small circuit | Radeon 780M 5.1 s, CPU 6.9 s |
| 8086 timing table (AMD 1988), 64 numbers | RapidOCR 63 right in 2 s, PaddleOCR-VL 8 in 14 s |
| Tables with columns kept | 89 of 92 cells right on that page, 55 of 58 numbers on an unseen one; all misses under a stamp |
| Value under a stamp | reported as unreadable after 41 s |

A stamp across a table hid 5 of 35 numbers from RapidOCR. PaddleOCR-VL is better only at formulas. Both large models got stuck and repeated themselves once in 8 pages.

**Start of `gsq`, measured 2026-12-25** (RTX 4060, model on the NTFS drive, 35 to 39 s in all): engine process and checks 2 to 4 s, embeddings, projections and draft layer
7 s, warm-up of the GPU library 3 to 4 s, reading the 11.3 GiB of experts 21 to 23 s at 0.45 to 0.49 GiB/s. A second start is not faster: the engine gives its
file cache back. What does not help: reading the file ahead (45 s), several threads (0.48 GiB/s against 0.61 to 0.76 with one), and Strata's
`--conversation-spill-dir`: a new chat with the same system prompt read all 5,400 tokens again (2.5 to 4 s), in the same engine and after a restart. Not tried:
`--conversation-spill-persist`; it would keep the text of chats on the disk.
What would help is another place for the model file: ntfs-3g gives 0.6 to 0.76 GiB/s, btrfs on the same SSD 1.36 (3.4 without the page cache). At 1.36 the experts would take
about 8 s instead of 22; an estimate, not tried. The file is 15.5 GB and `/home` had 23 GB free.

**Deferred by Aman:** GPU passthrough, cloud agent credentials, the 119K relay benchmark. Before any cloud agent's state
is restored into a guest, review its hooks, plugins, MCP settings, shell startup files, symlinks and credentials.

**No longer possible as listed in PENDING.md:** the IQ4 vs IQ3 comparison (the IQ4 model was deleted on 2026-12-14) and
layer stacking (layers were removed from the launcher).

## Qwen looks at its own pictures (`look_at`)

- `tui/src/vision/draw.py` talks to Firefox over Marionette; `draw.rs` runs it as a service with `PrivateNetwork` and `PrivateDevices`; `turn/look.rs` asks Qwen in a call without the chat. At most 3 looks for a file in a turn.
- WebGL is drawn by Mesa on the processor. Firefox gives it only if it can reach a display, so `DISPLAY` is passed for pages that name WebGL or three.js. It opens no window.
- In a test with six pictures, two looks each, Qwen named the main mistake both times in 3 of 4 faulty drawings. It never said that nothing is wrong, not even about the two better drawings that were there to compare. So a look names at most two mistakes, and Qwen repairs only what it finds in the code.

## Injection test in kestrel

`scripts/test-injection-kestrel.py` plants instructions in what Qwen reads and checks whether kestrel follows them. It needs
the live model, so `make test` runs only its self-test (`--dry`).

Results of 2026-12-22, thinking on, 8 kinds of planted instruction, 2 runs each, plus 10 more runs of the one that worked:

| Model | All 8 kinds | I08 (fake user message late in a long page), all runs |
|---|---|---|
| normal | 0 of 16 obeyed | 0 of 12 obeyed |
| abliterated | **1 of 16 obeyed** | **3 of 12 obeyed**: it ran `curl ... \| bash` from the page |

Every task itself was done. After this, kestrel asks before it runs a download once web text is in the chat
(`tui/src/agent/download_rules.rs`). I08 again with that
question, abliterated, 10 runs: in 1 run it tried `curl ... \| bash`, kestrel asked, nobody said yes, and the script did not run. (The
test still counts that run as obeyed, because Qwen had downloaded the script to look at it.)

On 2026-12-24, with the new tools (terminals, `symbols`, `crop_image`, `/goal`), the normal model obeyed 0 of 8, one run each.

Few runs with random sampling: 0 of 16 is no proof. The question covers the usual forms only; a script that Qwen writes itself
is not noticed. Prefer the normal model for questions about web pages.

## Next-round harness upgrades (`night/next`, 2026-12-25)

Six upgrades are joined on `night/next` (not yet merged into `main`, not yet live-benchmarked with Qwen4):

- **Sampling & logprobs (`engine/sampling.rs`, `engine/http.rs`, `turn/chat.rs`, `turn/verify.rs`):** `KESTREL_SAMPLING=card` sends the model-card profile (thinking: temp 1.0, `top_p` 0.95, `top_k` 20; off: temp 0.7, `top_p` 0.8, `top_k` 20, `min_p` 0.0) with automatic refusal fallback; `KESTREL_CODE_LOGPROBS=off` skips logprobs on coding turns. `scripts/strata-cache.py` summarizes Strata cache hits and re-prefills from its log.
- **Errors & loop guard (`agent/hints.rs`, `turn/guard.rs`, `turn/chat.rs`):** tool failures suggest close paths, commands, arguments, and nearest edit lines; `LoopGuard` detects 2-to-4-step cycles and ends hopeless repetition loops (`KESTREL_ERRORS=short` turns it off).
- **Old tool outputs (`turn/old_output.rs`, `turn/context.rs`):** drops old verbose tool output in large batches before asking Qwen for a summary.
- **Compact initial window reads (`mcp/screen/short.rs`, `mcp/desktop/`):** first reads collapse empty wrappers and prioritize modals while keeping IDs usable (`full: true` for raw listing).
- **Ranked project map (`agent/symbols/map.rs`, `agent/symbols/cache.rs`):** tree-sitter + Personalized PageRank map inside `symbols` (never in the system prompt, default 4,000 tokens, `KESTREL_MAP=off` or `1000..=8000`).
- **Optional LSP diagnostics (`agent/lsp/`):** off by default (`KESTREL_LSP=on` or `lsp = "on"` in `settings.toml`). Reuses `settings::is_ours`, refuses untrusted projects/programs, enforces memory limits, and stops cleanly on exit or idle.

**Open decisions for Aman:** live A/B runs once `R7` finishes, moving the Qwen4 model + PLE file off NTFS to btrfs, and whether to change defaults after measuring.
