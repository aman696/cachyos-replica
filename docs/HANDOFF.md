# Handoff for the next agent

Written 2026-12-19 by Claude (Claude Code session) for whoever continues this work. Read this, then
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
- Repos are **private**. Do not make anything public or choose a license without him.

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
- `releases/cachy-1.0.0` is frozen. Never edit a release; keep `bin/cachy` (M5) working.
- Never commit `runs/` (real conversations), VM images, credentials, trust JSON or caches.
- Keep `~/.local/share/baloo`. Deferred by Aman: GPU passthrough, cloud credentials, the 119K relay benchmark.
- Content limits for search: the child-abuse stop-list is fixed and not configurable; no help with weapons, attack
  malware, drug synthesis or anything involving minors.

## 4. The machine

HP OMEN 16 (AMD, RTX 4060 Laptop 8 GB VRAM, ~30 GiB RAM), CachyOS, kernel 7.x. Local model: **Qwen4-35B-A3B**
(UD-IQ3_XXS, Strata engine, ~90 tok/s), API on `127.0.0.1:8095`. Two variants, same model id
`qwen4-35b-a3b-ud-iq3_xxs`: start with `qwen --no-web` or `qwen --abliterated --no-web` (Aman prefers abliterated for
search runs), stop with `qwen --stop`. The relay refuses engines with MCP, hence `--no-web`.
A Qwen3.8-9B exists (`/mnt/shared/AI/models/qwen3.8-9b-llamacpp`) but there is no Linux llama.cpp; Aman dropped the
"9B swarm" idea on 2026-12-19.

| Where | What |
|---|---|
| `~/cachyos-replica` | this repo (main checkout, branch `main`) |
| `~/deepscout` | working clone of the search engine repo (also checked out as submodule `search/`) |
| `/mnt/shared/AI/vm/` | VM images, sessions (`cachy-sessions`), layers (`cachy-layers`), index, search jobs (`cachy-research-jobs`), search VMs (`cachy-research`), test homes (`cachy-test/…`) |
| `/mnt/shared/AI/vm/deepscout-deps/` | search extras: 19 wheels + 2 reranker models (hashes in `search/deps/deps.lock`) |
| `/mnt/shared/AI/qwen4/` | Qwen4/Strata project (own docs: `docs/LINUX-HANDOFF.md`, `FINDINGS*.md`) |
| `trust/` (this repo, btrfs) | trusted image hashes; JSON git-ignored |

## 5. Repositories, branches, CI

- **aman696/cachyos-replica** (private): VMs, network filter, relay, M2–M6, `bin/*`. Default branch `main`;
  feature branches per milestone; Conventional Commits; merge with `--no-ff`. Tag `v1.0.0`. `VERSION` = 1.1.0-dev.
- **aman696/deepscout** (private, created 2026-12-19): the search engine, history split out of `search/` with
  `git subtree split`. Used here as a **git submodule at `search/`**, pinned to a commit. To update the pin:
  `git -C search fetch && git -C search checkout origin/main && git add search && git commit`.
- CI: `make test` on GitHub for cachy; the cachy CI **cannot read the private submodule** (no token, on purpose), so
  `scripts/test-host.sh` prints `SKIP search-unit` there. deepscout has its own CI (same 134 search checks).
  Locally `make test` runs everything (12 suites).
- Clone fresh with `git clone … && git submodule update --init`.

## 6. Architecture in one page

```
host (Linux)                                         guest (KVM, direct kernel boot, no NIC)
 bin/cachy-dev ─ m5/cachy.py ─ qemu ───────────────▶ read-only verified base image + tmpfs overlay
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
- ADRs in `docs/decisions/` (0001 direct boot … 0011 network scope, 0012 Tor mode). Architecture notes in
  `docs/architecture/`.

## 7. Status (2026-12-19)

| Area | State |
|---|---|
| M2–M5 | Done; **cachy 1.0.0 frozen** (`releases/cachy-1.0.0`, `bin/cachy`) |
| M6.1–M6.3 | Done (inventory, discovery tracer, reduced images: 13/13 pass) |
| M6.4 config policy + secret scanner | **Not started** — Aman: later |
| M6.5 content-addressed layers → release 1.1.0 | **Not started** — Aman: later |
| NET (WARP) + Tor mode | Done, live-tested |
| Deep search S1–S6 | Done; S6 40/40 runs (plain 6.6 notes/run, short 9.6, 72 onion notes, 0 refused) |
| Search+ | Ongoing in deepscout (see its HANDOFF and `search/docs/search-todo.md`: 18 done, 37 open) |

Assessment given to Aman (2026-12-19): about 90% ready for his personal use, ~60% for research use, ~40% for other people
(missing: M6.4/M6.5, docs, the builder step tested live, his block-list).

## 8. How to run things

`cachy-help` prints the cheat sheet (sections: vm, qwen, net, search, test, files). `~/cachyos-replica/bin` is on
fish's PATH.

```
cachy-dev create FILE.toml | start NAME [--attach] | exec --timeout N NAME -- 'CMD' | stop | destroy NAME --yes | list
cachy-dev import NAME DIR --to /workspace/import      # staged; copied into the guest at the NEXT start
cachy-dev export NAME out/file … --out DIR
cachy-research searxng start|stop|status
cachy-research run NAME "question" [--net tor|internet] [--profile plain|short|deep] [--driver script|agent] [--extras on|off]
cachy-research approve NAME ; cachy-research build NAME
python3 search/bench_s6.py OUT --limit=N --profiles=plain,short --driver=script    # evaluation (resumable)
python3 search/eval/score.py OUT                                                    # answer-key coverage
make test                                                                           # all host suites
```

Test VMs for ad-hoc probes: `CACHY_HOME=/mnt/shared/AI/vm/cachy-test/nettest`, base `base-20261216-node`, small
manifest with `network = "tor"`. Always `stop` + `destroy` afterwards and check `cachy-dev list` is empty.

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

## 10. Gotchas learned the hard way

- **zsh does not split unquoted variables.** `P="-a -b"; cmd $P` passes ONE argument. Use bash (`bash -c '…'`) or
  arrays. This sent pip downloads to the wrong folder once.
- `cachy-dev import` into a running VM is only staged for the next boot. To send a script to a running VM, base64 it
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

In order of value (Aman picks; ask first for anything heavy or outward-facing):

1. **Re-run the 40-question evaluation** with the new engines, prefetch, cleaner and reranker; compare with the
   baseline (49% plain / 46% short of answer-key facts). Heavy run (~45 min, 35B on AC). Ask first.
2. Ask Aman to **review the draft answer keys** (`search/eval/answer_keys.json`) and to write his **block-list**.
3. Search to-do items (see `search/docs/search-todo.md`): engine health check, archive fallback, query variety and
   local languages, page dates, contradiction flags, host-side quote re-check, hybrid scout mode.
4. **Run the builder step live once** (approve → build → Pi in a no-network VM); only unit-tested so far.
5. Docs: ADR for the scouts and the gate, USAGE and CHANGELOG entries.
6. **M6.4** (config policy + secret scanner) and **M6.5** (layers, release 1.1.0) when Aman says go.

Needs Aman: block-list content; answer-key review; the multilingual reranker disk image; native tool calling for the
agent scout (a second relay tool set); fetching Tor-blocking pages over WARP (would break the no-mixing rule); any
public release or license.
