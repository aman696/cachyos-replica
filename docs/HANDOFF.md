# Handoff for the next agent

Written 2026-12-19 by Claude (Claude Code session) for whoever continues this work; status, CI, commands and next
steps updated 2026-12-20 after the audit. Read this, then
[AGENTS.md](../AGENTS.md) (hard rules), then [ROADMAP.md](../ROADMAP.md). The search engine has its own handoff:
[search/HANDOFF.md](../search/HANDOFF.md). `Claude-CachyOS-Handoff.md` in the repo root is the **original** brief from
2026-12-16 (history, not current state).

---

## 1. What this project is, and why

Aman wants AI coding agents (Claude Code, Codex CLI, Pi with his local Qwen model) to work **freely as root** inside
disposable machines, while his own files, credentials, chats, devices and host control stay out of reach. The design
assumes the agent knows it is in a VM and will try anything as guest root; safety comes from what the guest can read,
change, export and reach, not from hiding.

So: KVM guests with **no network card**, built from **verified packages**, with work leaving only through a **framed
export channel**, a narrow **relay** to the local model, and (opt-in) internet only through a **host-side filter**.
On top of that sits **deep search**: a scout VM that researches the web and onion sites with no execution power, a
host gate that checks everything it brings back, and a builder VM with no network that gets only the approved notes.

## 2. Working with Aman

- Electronics student. Wants **short, plain answers with numbers**. No jargon walls, no long option surveys:
  recommend one thing.
- He decides scope; ask before anything outward-facing, any download, any new external service, any push.
  Approval for one thing does not carry over to the next.
- In auto mode, end approval requests with the question in its own paragraph.
- He uses the **fish** shell; Claude Code's own shell here is **zsh** (see gotchas).
- His email is private: never put it in commits, requests or files. Commits use the GitHub noreply identity
  `aman696 <76240260+aman696@users.noreply.github.com>` and end with the `Co-Authored-By:` line for the model.
- Both repos are **public** since 2026-12-22 (his decision): never commit private data. License: MIT.

## 3. Rules that must not be broken (summary; full list in AGENTS.md)

- No host package installs, private-project reads, GPU binding changes, account connections or credential access
  without explicit approval. Never read `~/.pi/agent/auth.json`. Never type tokens/passwords.
- Never run untrusted code on the host; never mount guest filesystems on the host.
- Guests: no NIC. Internet only via `net/netproxy.py` (modes `none` / `internet` = WARP / `tor`). Never add a direct
  path, LAN access or a non-loopback upstream.
- Heavy runs (Qwen): AC power only, `nice -n 10`; stop if MemAvailable < 1.5 GiB, commit headroom < 2 GiB or free
  VRAM < 300 MiB; never retry a failed run size; stop only PIDs you started; always stop the model afterwards.
- Storage: big files on `/mnt/shared` (NTFS) **only in uncompressed folders** (`/mnt/shared/AI/vm` is fine);
  integrity records (hashes, trust) stay on the Linux disk. If `/mnt/shared` is missing, fail, never fall back to
  `/home`. 30 GiB cap for layers; never garbage-collect layers used by sessions.
- `releases/cachy-1.0.0` is frozen. Never edit a release; keep `bin/cachy` (`m5/cachy.py`) working.
- Never commit `runs/` (real conversations), VM images, credentials, trust JSON or caches.
- Keep `~/.local/share/baloo`. Deferred by Aman: GPU passthrough, cloud credentials, the 119K relay benchmark.
- Content limits for search: the child-abuse stop-list is fixed and not configurable; no help with weapons, attack
  malware, drug synthesis or anything involving minors.

## 4. The machine

HP OMEN 16 (AMD, RTX 4060 Laptop 8 GB VRAM, ~30 GiB RAM), CachyOS, kernel 7.x. Local model: **Qwen4-35B-A3B**
(UD-IQ3_XXS, Strata engine, ~90 tok/s), API on `127.0.0.1:8095`. Two variants, same model id
`qwen4-35b-a3b-ud-iq3_xxs`: start with `qwen --no-web` or `qwen --abliterated --no-web` (Aman prefers abliterated for
search runs), stop with `qwen --stop`. The relay refuses engines with MCP, hence `--no-web`.
A Qwen3.8-9B exists (`/mnt/shared/AI/models/qwen3.8-9b-llamacpp`); Aman dropped the "9B swarm" idea on 2026-12-19.
Since 2026-12-20 there is a Linux `llama-server` (b13526, CUDA) at `/mnt/shared/AI/tools/llama-b13526/` and
MiroThinker-v1.5-30B at `/mnt/shared/AI/models/mirothinker-v1.5-30b/` (launcher `/mnt/shared/AI/models/run-mirothinker.sh`).
The relay accepts it only with `CACHY_ALLOW_LLAMA_SERVER=1` (loopback, `--no-webui`, `--no-webui-mcp-proxy`, no
tools/agent/MCP/media/static-file flags); the default stays Strata `--offline`.

| Where | What |
|---|---|
| `~/cachyos-replica` | this repo (main checkout, branch `main`) |
| `~/deepscout` | working clone of the search engine repo (also checked out as submodule `search/`) |
| `/mnt/shared/AI/vm/` | VM images, sessions (`cachy-sessions`), layers (`cachy-layers`), index, search jobs (`cachy-research-jobs`), search VMs (`cachy-research`), test homes (`cachy-test/…`) |
| `/mnt/shared/AI/vm/deepscout-deps/` | search extras: 19 wheels + 2 reranker models (hashes in `search/deps/deps.lock`) |
| `/mnt/shared/AI/qwen4/` | Qwen4/Strata project (own docs: `docs/LINUX-HANDOFF.md`, `FINDINGS*.md`) |
| `trust/` (this repo, btrfs) | trusted image hashes; JSON git-ignored |

## 5. Repositories, branches, CI

- **aman696/cachyos-replica** (public): VMs, network filter, relay, M2–M6, `bin/*`. Default branch `main`;
  feature branches per milestone; Conventional Commits; merge with `--no-ff`. Tag `v1.0.0`. `VERSION` = 1.1.0-dev.
- **aman696/deepscout** (public, created 2026-12-19): the search engine, history split out of `search/` with
  `git subtree split`. Used here as a **git submodule at `search/`**, pinned to a commit. To update the pin:
  `git -C search fetch && git -C search checkout origin/main && git add search && git commit`.
- CI: `make test` on GitHub for cachy; the cachy CI does not check out the submodule, so
  `scripts/test-host.sh` prints `SKIP search-unit` there. deepscout has its own CI (171 search + 32 upgrade checks,
  plus `./lint.sh`). Locally `make test` runs everything (13 suites, 772 checks). Both CIs also run lint
  (ruff pyflakes + shellcheck; locally `make lint`, tools installed with `uv tool install`, no sudo).
- Clone fresh with `git clone … && git submodule update --init`.

## 6. Architecture in one page

```
host (Linux)                                         guest (KVM, direct kernel boot, no NIC)
 bin/cachy ─ m5/cachy.py ─ qemu ───────────────▶ read-only verified base image + tmpfs overlay
   import  ─ staged files, copied in at next boot     /workspace (persistent per session)
   export  ─ framed serial channel (strict, capped) ◀─ out/ files
   relay   ─ virtio-serial ─▶ 127.0.0.1:8095 Qwen     (allowlisted API calls only; MCP/admin refused)
   net/netproxy.py ─ per-session SOCKS socket ◀─────── guest proxy (no NIC; virtio-serial mux)
        ├─ network="internet": Cloudflare WARP SOCKS 127.0.0.1:40000, public IPs, ports 80/443, DoH via WARP
        ├─ network="tor": Tor SOCKS, names sent to Tor (no local DNS), v3 onions only
        └─ services: <name>.cachy:80 ─ net/svc.py ─ another session's svc.sock (used for SearXNG)
```

- Fail-closed: no verified WARP → no internet. WARP drop tested 2026-12-19: port 40000 closes, curl exit 7.
- Exit IPs seen: Tor 185.220.101.110 (IsTor true); WARP 104.28.232.97 (colo BOM).
- ADRs in `docs/decisions/` (0001 direct boot … 0011 network scope, 0012 Tor mode, 0013 scouts and gate). Architecture notes in
  `docs/architecture/`.

## 7. Status (2026-12-20)

| Area | State |
|---|---|
| M2–M5 | Done; **cachy 1.0.0 frozen** (`releases/cachy-1.0.0`) |
| M6.1–M6.3 | Done (inventory, discovery tracer, reduced images: 13/13 pass) |
| M6.4 config policy + secret scanner | Done (`m6/policy.py`) |
| M6.5 content-addressed layers → release 1.1.0 | Done (`m6/layers.py`, `layers =`, `cachy gc-layers`); guest `layer-N` mount not yet tried in a live VM |
| Audit 2026-12-20 | Four rounds, 11 findings fixed; KVM regression 11/11 on AC |
| NET (WARP) + Tor mode | Done, live-tested |
| Deep search S1–S6 | Done; S6 40/40 runs (plain 6.6 notes/run, short 9.6, 72 onion notes, 0 refused) |
| Search+ | Mostly done in deepscout: hybrid driver, live deep/agent/hybrid runs, builder step live, Search+ rerun (plain 49%, short 61% answer-key coverage). Remaining list: `search/docs/PENDING.md` |

Assessment given to Aman (2026-12-19): about 90% ready for his personal use, ~60% for research use, ~40% for other people.
Since then M6.4/M6.5, the docs and the live builder step are done; still missing: his block-list and answer-key review,
and cloud agents (only Pi with local Qwen runs in the guests).

## 8. How to run things

Daily use is `kestrel` (normal Qwen on the laptop) and `kestrel --abliterated` (search in the VM). Since 2026-12-22 the mode
sets the limits, not the model (his decision): `--abliterated --chat` is allowed, and the dark web is VM-only for both. The commands below
are for work by hand. `~/cachyos-replica/bin` is on fish's PATH.

```
cachy create FILE.toml | start NAME [--attach] | exec --timeout N NAME -- 'CMD' | stop | destroy NAME --yes | list
cachy import NAME DIR --to /workspace/import      # staged; copied into the guest at the NEXT start
cachy export NAME out/file … --out DIR
cachy-research searxng start|stop|status
cachy-research run NAME "question" [--net tor|internet] [--profile plain|short|deep] [--driver script|agent] [--extras on|off]
cachy-research show NAME ; cachy-research approve NAME ; cachy-research build NAME ; cachy-research prune --days 30
cachy gc-layers [--budget 30G] [--yes]                                          # free layer space (dry run by default)
python3 search/bench_s6.py OUT --limit=N --profiles=plain,short --driver=script    # evaluation (resumable)
python3 search/eval/score.py OUT                                                    # answer-key coverage
make test                                                                           # all host suites
make lint                                                                           # ruff + shellcheck
make test-kvm                                                                       # VM regression (AC power only)
```

Test VMs for ad-hoc probes: `CACHY_HOME=/mnt/shared/AI/vm/cachy-test/nettest`, base `base-20261216-node`, small
manifest with `network = "tor"`. Always `stop` + `destroy` afterwards and check `cachy list` is empty.

## 9. Decisions and the reasons behind them

| Date | Decision | Why |
|---|---|---|
| 12-16 | KVM direct boot, verified read-only base + overlay | real kernel isolation; reproducible offline images |
| 12-16 | Framed export only, no shared folders | guest data must never be parsed or mounted by the host |
| 12-16 | Trust records on btrfs, not NTFS | the Windows volume must not be able to change trusted hashes |
| 12-18 | Internet via WARP, exactly two modes (`none`/`internet`); no allowlist mode | Aman's choice: hide his home IP, keep it simple |
| 12-19 | `tor` mode for onion research (ADR 0012); never mix WARP and Tor in one session | anonymity for journalism/privacy research |
| 12-19 | Surface search through SearXNG **on WARP**, Tor only for onion searches/pages | speed; Aman confirmed it is intended, not a leak |
| 12-19 | Scout has **no execution power**; gate on the host; builder has **no network** | a researching model never gets to run code, and a coding model never gets the internet |
| 12-19 | Job files on `/mnt/shared` readable from Windows: OK; git history linked to his account: OK | Aman's call during the audit |
| 12-19 | Search engine moved to private repo **deepscout** (submodule) | it is a project in itself; Aman will build his own harness on it (Pi is just the current harness) |
| 12-19 | Block-list file shipped **empty** | Aman writes it himself; agents must not fill it in |
| 12-19 | 9B swarm dropped | he only wanted faster search; parallel engines gave that (16.8 s → 2.4 s) |
| 12-19 | Search extras: trafilatura + MiniLM-L-6 reranker; bge-m3 downloaded but **not imported** | import cap is 64 MiB/file, 128 MiB/run and safety limits are not raised; bge-m3 needs its own disk image |
| 12-19 | Older `regex` (2026.12.10) and `tokenizers` (0.23.3) pinned | newest regex was released the same day (supply-chain caution); tokenizers 1.0 changed its API |
| 12-20 | `llama-server` allowed only as an opt-in (`CACHY_ALLOW_LLAMA_SERVER=1`) with a strict flag check | MiroThinker benchmarking; the default engine stays Strata `--offline` |
| 12-20 | Gate requires page snapshots and treats run.json as untrusted | the scout VM could skip the quote re-check or inject links into gate.md |
| 12-20 | Lint = pyflakes + shellcheck warnings only, milestone records not linted | catch bugs without style churn; old milestone scripts are evidence and stay as run |

## 10. Gotchas learned the hard way

- **zsh does not split unquoted variables.** `P="-a -b"; cmd $P` passes ONE argument. Use bash (`bash -c '…'`) or
  arrays. This sent pip downloads to the wrong folder once.
- `cachy import` into a running VM is only staged for the next boot. To send a script to a running VM, base64 it
  inside the `exec` command.
- `git checkout main` fails while `search/` holds the submodule's files from another branch; and a branch can't be
  checked out in two worktrees. Fast-forward with `git branch -f` or remove the worktree first.
- `/mnt/shared` is ntfs-3g; new files only in uncompressed folders (an ntfs-3g update corrupts compressed ones).
- The Qwen launcher refuses to start if AC power flickers ("AC power disconnected"); check
  `/sys/class/power_supply/A*/online` and retry once AC is back.
- Kill research runs with SIGTERM/SIGINT, not SIGKILL: `research.py` turns SIGTERM/SIGHUP into cleanup (stop +
  destroy the scout VM). SIGKILL would leave a networked VM running.
- Long jobs: run in the background with a watchdog for the resource limits (example used for S6: AC, MemAvailable,
  commit headroom, VRAM checked every 3 s, SIGTERM to the process group on breach).
- `sha256sum -c SHA256SUMS` reports `mini/replica.py: FAILED`. Expected: it was patched on purpose (RESULTS.md, line 5;
  original kept as `mini/replica.orig.py`). `Claude-CachyOS-Handoff.md` is checksummed too: never edit it.
- Earlier sessions' scratch files live in the session scratchpad (`/tmp/claude-1000/...`) and vanish on reboot;
  anything worth keeping goes in a repo or on `/mnt/shared`.

## 11. What to do next

In order of value (Aman picks; ask first for anything heavy or outward-facing). Full list with sizes:
`search/docs/PENDING.md`.

1. Ask Aman to write his **block-list** (`search/blocklist.txt`) and review the **draft answer keys**
   (`search/eval/answer_keys.json`). Nobody else may fill these in.
2. Try **layer stacking in a live VM** (`layers = [...]`, guest `layer-N` mounts); only unit-tested so far. Layer
   `last_used` is set at creation and never updated on boot, so `gc-layers` is oldest-created-first, not true LRU.
3. Optional benchmarks (heavy, AC power, ask first): Strata IQ4-MTP vs UD-IQ3_XXS A/B, Strata `--slots 2`, a live
   non-English search run, MiroThinker in `script`/`hybrid` mode (in `agent` mode it emits two JSON objects per turn).
4. Release **1.1.0** (freeze `releases/cachy-1.1.0`, tag) once Aman is happy with the above.

Done since the 2026-12-19 version of this list: Search+ re-run and scoring, builder step live, ADR 0013, CHANGELOG/USAGE
entries, M6.4, M6.5, the 2026-12-20 audit.

Needs Aman: block-list content; answer-key review; native tool calling for the agent scout (a second relay tool set);
fetching Tor-blocking pages over WARP (would break the no-mixing rule); cloud agents (credentials).
