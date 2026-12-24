# Roadmap

Paths like `m5/` and `m6/` below are from before the restructuring of 2026-12-22. That code is in the tag `archive/pre-restructure-2026-12`; `m5/` lives on as `vm/`, the relay from `m4/` as `vm/relay/`.

## Milestones

| Milestone | Content | Status |
|---|---|---|
| Diskless test | One KVM guest compiles a C program | Done |
| M2 / M2.1 | Export and restore across fresh VMs; publication fix | Done |
| M3 / M3.1 / M3.2 | Offline dev guest from verified packages; correctness; upstream zlib | Done |
| M4.1 / M4.2 / M4.3 | Pi in the guest; live Qwen via relay; hardening | Done (119K benchmark deferred) |
| M5 | `cachy` launcher — **release 1.0.0** | Done |
| M6.1 | Package inventory: ownership, graph, providers, eligibility, mtree verification, diff; boot-core split; fanotify/OverlayFS check | Done (1.1.0-dev) |
| M6.2 | `cachy-trace` discovery guest: tracer, missing-name detection, explained reports, benchmarks | Done |
| M6.3 | Reconstruction: reduced bootable images, tracer-free validation against golden outputs, ≤ 3 rounds | Done (13/13 pass, 2/2 explicit fails; ADR 0010) |
| M6.4 | Configuration policy and secret scanner | Done (`m6/policy.py`, `m6/tests/test_m64_m65.py`) |
| M6.5 | Content-addressed layers, incremental generation, `layers =` in cachy | Done (`m6/layers.py`, `m5/cachy.py`, `m6/tests/test_m64_m65.py`; `cachy-dev gc-layers` never deletes an image a session uses, shared images included). Removed from the branch 2026-12-22, never used in a live VM |
| M6.6 | Deep-search test: short scout run, 1 web + 1 onion query, no builder | Done: 20 verified notes from 4 sources (2 onion), 0 refused, 65 s (`docs/benchmarks/m6.6/`) |
| S1–S5 | Deep search: `network = "tor"`, SearXNG VM + engine plug-ins, scout, gate, `cachy-research` | Done, merged (ADR 0012) |
| S6 | Evaluation, 20 questions, plain vs short | Done 40/40: plain 6.6 / short 9.6 notes per run, 0 refused; answer-key coverage 49% / 46% (`search/docs/benchmarks/`) |
| Search+ | Improve the searcher as a whole: sources, reading, fact checks, both scouts, speed, privacy, tests, ease of use | Moved to its own repo **deepscout** (submodule at `search/`); to-do and v2 plan in `search/docs/` |
| NET | `network = "none" \| "internet"`: no NIC; host filter → Cloudflare WARP; public 80/443 only; fail closed (ADR 0011) | Done: 122 host checks; live VM test 14/14 (`scripts/test-net-vm.sh`); WARP drop fails closed (2026-12-19) |
| Audit | Four audit rounds of both repos + A-to-Z follow-up (2026-12-20): security/parity/perf fixes, lint + CI extended | Done: host 16 suites (incl. `kestrel-tui`, `jsfetch`, `repair`), KVM 11/11 |
| Unified Harness | `kestrel` Rust TUI (streaming, stages, thinking) + router + `/proc` gate + `TaskLedger` + `m5/repair.py` Best-of-N + `MiniCheck-FT5` CPU verifier | Done (`tui/`, `search/verifier.py`); `TaskLedger` and `m5/repair.py` were removed again on 2026-12-22 |
| kestrel 1: open results | `open_result`, `/open`, local server for web projects, all stopped on exit | Done 2026-12-22 (`tui/src/opener.rs`; live: snake game) |
| kestrel 2: lasting memory | Notes and saved chats, `remember`/`recall`/`forget`, `/memory`; VM modes save nothing | Done 2026-12-22 (`tui/src/memory/`; live: preference and code word found in a new session) |
| kestrel 3: compacting | Automatic at 50,000 tokens (90,000 at first), `/compact` | Done 2026-12-22 (`tui/src/compact.rs`; live: detail from the first message used after compacting) |
| Restructuring | `m5/` → `vm/`, relay → `vm/relay/`; old milestones, image builders and the frozen 1.0.0 moved to the archive tag | Done 2026-12-22 |
| kestrel 4: daily use | `deep`, `dark`, `abl`, `watch`; `--low-ram`; `/dossier`; loop guard; memory limit for `bash`; search filters; Lightpanda for JavaScript pages | Done 2026-12-22 |
| kestrel 5: computer use | MCP client (`--no-computer-use` turns it off), asks before acting once web text is in the chat | Done 2026-12-22, on by default. Tested live on Hyprland ([docs/usage/computer-use.md](docs/usage/computer-use.md)) |
| kestrel 6: browser and scans | `kestrel gui` with side panel and Tor window, message queue, Edit and Regenerate; `KESTREL.md`; OCR for scans | Done 2026-12-24 |
| Injection test | `scripts/test-injection-kestrel.py`: planted instructions in kestrel | Results in [docs/HANDOFF.md](docs/HANDOFF.md#injection-test-in-kestrel) |

## Deferred (needs Aman)
- 119K-token relay benchmark retry.
- GPU passthrough.
- Cloud agent credentials.
- Foreign/AUR packages in guests; dotfiles; an allowlist network mode.

State and open points: [docs/HANDOFF.md](docs/HANDOFF.md). M6 design (historical): [docs/architecture/m6-selective-replication.md](docs/architecture/m6-selective-replication.md).
