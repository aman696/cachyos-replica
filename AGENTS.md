# Notes for AI coding sessions

Read this before changing anything. The owner (Aman) wants short, plain answers with numbers.
Current state, decisions and next steps: [docs/HANDOFF.md](docs/HANDOFF.md) (search engine: `search/HANDOFF.md`).

## Hard rules

- Do not install host packages, read private projects, change GPU bindings or connect accounts without Aman's explicit approval.
- Never run untrusted project code, package scriptlets or project-file parsers on the host.
- Never mount a guest filesystem on the host. Guest data leaves only through the framed export channel.
- Never read or copy `~/.pi/agent/auth.json` or any credential store. Never type tokens, passwords or API keys.
- Never auto-restore plugins, hooks, shell startup files or tokens into a guest.
- Guests have no network card. Internet only with `network = "internet"` (opt-in, approved 2026-12-18; Cloudflare WARP) or `network = "tor"` (onion research, ADR 0012), and only through `net/netproxy.py`: public addresses on ports 80/443, fail closed without verified WARP/Tor (ADR 0011). Never mix WARP and Tor in one session. Never add a direct path, a NIC, LAN access or a non-loopback upstream. Deny `strata_mcp`, remote fetches and admin routes in the relay.
- Ask before any download or new external service. Ask before accessing a real repository.
- GPU passthrough, cloud credentials and the 119K benchmark retry are deferred.
- Keep `~/.local/share/baloo`; never suggest deleting it.
- Stop only processes you started (by PID). Always stop the model engine after a run.

## kestrel (`tui/`)

- **Laptop mode has full access to the laptop and no OS sandbox.** This is Aman's decision. Do not add bubblewrap or another sandbox.
- **The VM is only for dark-web and Tor quarantine.** Never weaken it: no host mounts, export only over the framed serial channel, every result checked on the host by `search/gate.py`, no Tor in laptop mode, and a new chat when going from VM to laptop.
- The mode sets the limits, not the model. Both models follow the same rules. `kestrel dark` always uses the abliterated model; `kestrel --net tor` uses the chosen one.
- **Computer use (`tui/src/mcp/`, on by default, `--no-computer-use`) only in laptop mode**, never with the VM or Tor. That includes every server in `mcp.toml`.
- **Once web text is in the chat, every changing computer-use action needs the user's yes:** one for its list of steps or a plan that names its apps, and one each for risky buttons, terminals and the developer tools of a browser (`tui/src/turn/plan.rs`, Aman's choice). Reading or using a browser, mail or chat window counts as web text; one that is only listed by `list_windows` does not. Do not weaken this further or add tools to the list that never asks. The same goes for the question before `bash` runs a download (`tui/src/agent/download_rules.rs`).
- **Once a chat holds local text and text from strangers, kestrel also asks before `bash` sends something out and before `open` gets an address that Qwen made up** (`tui/src/agent/network_rules.rs`, `may_leak` in `tui/src/turn/consent.rs`). A PDF or a window counts as text from strangers here, and a resumed chat as both. It is a word check, not a sandbox.
- **`scripts/kestrel-watch` must stay without tools.** Nobody watches it and it reads untrusted text: call kestrel only with `--plain --auto --net none`, fetch only through WARP.
- **Scheduled runs (`scripts/kestrel-schedule`, `tui/src/schedule/`) stay read-only.** Nobody watches them: only `--tools none`, `web` or `readonly`, never `bash`, `write`, `edit`, `open_result`, `remember`, `forget`, schedule tools, MCP servers or computer use. Any other value is an error, never a fallback to more. Never install or enable their timer for Aman.
- **`kestrel gui` (`tui/src/gui/`) controls the laptop, so its checks stay:** only 127.0.0.1, the key on every `/api` request, the checks of Host, Origin and Sec-Fetch-Site, previews only from the second port and in a sandbox, no script, link or HTML of a VM page in the browser, and a yes only for the question that is open. Refusals come from the same functions as those of the slash commands (`tui/src/ui/app/rules.rs`).
- The memory limit of `bash` (`KESTREL_BASH_MEM`) stops runaway commands. It is not a sandbox; do not turn it into one.
- kestrel stays **single-agent and single-slot**: no multi-agent Qwen, no `--slots 2`.
- **Every parse with tree-sitter goes through `syntax::limited` (`tui/src/syntax.rs`).** 20 KB of broken text can take over 2 GB in one step that no time limit stops; this froze Aman's laptop twice. No tree or query may be made inside and kept.
- **`look_at` draws what Qwen made in a hidden browser (`tui/src/vision/draw.rs`)**: only as a service without network and without device files, with an empty profile, never with the user's. Nothing falls back to a browser with fewer limits.
- **`/goal` (`tui/src/goal/`) never approves anything.** Its rounds are normal turns: every question waits for the user, and the row of rounds stops there. Keep the budget and the stall check.
- **What Qwen types into a terminal (`tui/src/agent/pty/`) passes the same checks as `bash`**, together with the unfinished line before it.
- **A kestrel that Qwen starts itself shows no screen or page and takes no answers** (`tui/src/agent/inside.rs`); else Qwen could answer the questions meant for the user.
- **kestrel's own skills (`tui/src/skills/own/`) are the only ones that are on by default and not a stranger's text.** They are compiled in. Read every word before a text goes in there, copy none unread from the web, and name the source and licence in `SOURCES.md`. `find.rs` refuses their names for folders.
- **A skill (`tui/src/skills/`) is a stranger's text.** Off until the user turns it on, off again after any change, never in VM or dark web modes, scheduled runs, kestrel-watch or limited tools. Opened, it counts as web text and brings the question before private files. Only commands of the user write `skills.json`.
- **A rule of `/learn` (`tui/src/learn/`) needs both a better test and the user's yes.** `rules::keep` takes only what `cycle::judge` made: no other way into `rules.json`, no command that writes a rule by hand, no setting that skips the runs. Test runs answer every question with no. Qwen cannot start `/learn`; laptop mode with all tools only, never plain mode, scheduled runs, VM or dark web.
- **`/footprint` (`tui/src/footprint/`, `search/footprint*.py`) is only for the user's own check, or that of somebody who agreed.** It asks before every run; Qwen, `/goal` and scheduled tasks cannot start it. No logins, no leaked passwords, one word per dark web query and never the name, results only in `footprints/` (0600), never in the repo, the memory or embeddings.
- Voice, embeddings, OCR and image models never use the NVIDIA card.
- New crates are allowed in `tui/Cargo.toml` (Aman's decision, 2026-12-23): few, and only where they replace real work. Also allowed since 2026-12-24: `tree-sitter` and the grammars for Rust, Python, C, C++, JavaScript and TypeScript, `image`, `portable-pty`, `cpal` and `hound`. Not `tokio`, `reqwest`, `serde`, `toml` or vector/ONNX crates as direct dependencies. `json.rs`, `mcp/config.rs`, `schedule/config/parse.rs`, `settings/file.rs` and the HTTP server of `kestrel gui` stay hand-written. Commit `Cargo.lock`; after `cargo fetch`, builds and tests must work with `--offline`.

## Resource limits for heavy runs

- AC power only; run with `nice -n 10`.
- Stop if MemAvailable < 1.5 GiB, commit/swap headroom < 2 GiB, or free VRAM < 300 MiB.
- Never retry a failed run size. Ask Aman to close Zen before 512K+ context runs.
- No RAM, firmware, BIOS, power, fan or GPU-tool changes. No quality evals for stock quants.

## Storage

- `/mnt/shared` is NTFS (ntfs-3g). New files there only in **uncompressed** folders (an ntfs-3g update corrupts new compressed files). `/mnt/shared/AI/vm` is uncompressed.
- Large artifacts → `/mnt/shared/AI/vm/…`. If `/mnt/shared` is not mounted, fail; never fall back to `/home`.
- Trust records stay on btrfs `/home` in `trust/`.

## Repository

- `vm/` is the VM launcher, `vm/relay/` the model relay and engine check, `net/` the network filter, `tui/` kestrel.
- Keep `bin/cachy` (`vm/cachy.py`) and `bin/kestrel` working throughout development.
- Old milestones, the image builders and release 1.0.0 are in the tags `archive/pre-restructure-2026-12` and `v1.0.0`. Keep these tags: that code is on no current branch.
- `runs/` directories are local evidence (real conversations); never commit them. Never commit VM images, credentials, trust JSON or caches.
- Workflow, commit style and tests: [CONTRIBUTING.md](CONTRIBUTING.md). Architecture: [docs/architecture](docs/architecture/README.md).
- `make test` and `make lint` must stay green and CI-safe (no KVM, images, network, real pacman db or credentials).
- The search engine is the public **deepscout** repo, a submodule at `search/`. `search/blocklist.txt` is Aman's to write: leave it empty.
