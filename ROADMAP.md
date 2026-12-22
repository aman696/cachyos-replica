# Roadmap

## Next: kestrel (Aman's priorities, 2026-12-22, in this order)

### 1. Open what it makes
When Qwen finishes a page, app, document or image, it opens on the screen, as cloud assistants do.
- Today: Qwen writes files and could run `xdg-open` through `bash`, but nothing tells it to and the result is only a path in the chat.
- Build: an `open_result` tool. Files open in their default app; a web project gets a local server and opens in the browser. The chat shows the path, and `/open` opens the last result again.
- Rules: only files made in this session and `127.0.0.1` addresses. Servers it started stop when kestrel exits. Normal Qwen only: output of the abliterated model is never opened or run on the laptop.
- Done when: "make me a snake game" ends with the game open and playable, and nothing is left running after exit.

### 2. Memory that lasts
Qwen remembers facts, preferences and projects between sessions, and can look them up.
- Today: nothing is saved. Closing kestrel or `/clear` forgets everything.
- Build: plain Markdown files on the Linux disk (`~/.local/share/kestrel/memory/`), one fact per file, with a short index given to Qwen at the start. Tools `remember`, `recall` (word search) and `forget`; `/memory` lists, shows and deletes. Finished chats are saved too, so `recall` can find old conversations.
- Rules: never save passwords, keys or tokens. Text from web pages is never saved as a memory by itself, or a hostile page could plant instructions. Normal and abliterated Qwen keep separate memories.
- Done when: a preference told in one session is used in the next, and "what did we do about X last week?" finds the right chat.

### 3. Automatic compacting
Long chats continue without losing the thread or overflowing the 131,072-token context.
- Today: only the newest turns are sent (`CHAT_HISTORY_TURNS`), and old tool output is dropped above 240,000 characters. Older turns are lost without a summary.
- Build: when the engine's own token count passes about 70% (~90,000 tokens), Qwen summarises the older part: goal, decisions, files changed, open tasks. The last few turns stay word for word. The chat shows one line saying it happened; `/compact` does it by hand.
- Rules: the full chat stays on disk (see 2), so nothing is really lost. If the summary fails, fall back to today's trimming.
- Done when: a task started before compacting is finished correctly after it, including a detail mentioned only at the beginning.

2 and 3 share the saved-chat file, so its format is decided in 2.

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
| M6.5 | Content-addressed layers, incremental generation, `layers =` in cachy | Done (`m6/layers.py`, `m5/cachy.py`, `m6/tests/test_m64_m65.py`; `cachy-dev gc-layers` never deletes an image a session uses, shared images included; guest `layer-N` disk mount pending live VM) |
| M6.6 | Deep-search test: short scout run, 1 web + 1 onion query, no builder | Done: 20 verified notes from 4 sources (2 onion), 0 refused, 65 s (`docs/benchmarks/m6.6/`) |
| S1–S5 | Deep search: `network = "tor"`, SearXNG VM + engine plug-ins, scout, gate, `cachy-research` | Done, merged (ADR 0012) |
| S6 | Evaluation, 20 questions, plain vs short | Done 40/40: plain 6.6 / short 9.6 notes per run, 0 refused; answer-key coverage 49% / 46% (`search/docs/benchmarks/`) |
| Search+ | Improve the searcher as a whole: sources, reading, fact checks, both scouts, speed, privacy, tests, ease of use | Moved to its own private repo **deepscout** (submodule at `search/`); to-do and v2 plan in `search/docs/` |
| NET | `network = "none" \| "internet"`: no NIC; host filter → Cloudflare WARP; public 80/443 only; fail closed (ADR 0011) | Done: 122 host checks; live VM test 14/14 (`scripts/test-net-vm.sh`); WARP drop fails closed (2026-12-19) |

| Audit | Four audit rounds of both repos + A-to-Z follow-up (2026-12-20): security/parity/perf fixes, lint + CI extended | Done: host 16 suites (incl. `kestrel-tui`, `jsfetch`, `repair`), KVM 11/11 |
| Unified Harness | `kestrel` Rust TUI (streaming, stages, thinking) + router + `/proc` gate + `TaskLedger` + `m5/repair.py` Best-of-N + `MiniCheck-FT5` CPU verifier | Done (`tui/`, `m5/repair.py`, `search/verifier.py`) |

## Deferred (needs Aman)
- 119K-token relay benchmark retry.
- GPU passthrough.
- Cloud agent credentials.
- Foreign/AUR packages in guests; dotfiles; an allowlist network mode.

Design: [docs/architecture/m6-selective-replication.md](docs/architecture/m6-selective-replication.md).
