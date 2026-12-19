# Plan: deep search for the local Qwen ("scout → dossier → builder")

Status (2026-12-19): **built.** S1–S6 are done and merged (ADR 0012, RESULTS.md); the engine now lives in the deepscout repo (`search/`, see `search/HANDOFF.md`). Kept as the original plan.

## Goal
Qwen researches a topic deeply, on the clear web via WARP and optionally on onion sites via Tor. Whatever it finds is handed to a separate agent with **no network** that does the actual work. The agent that touches the internet can't run code. The agent that runs code can't touch the internet.

## Architecture

```
            ┌──────────── scout VM (network = "warp" or "tor") ─────────────┐
 Qwen ◀─relay─▶ scout loop: ONLY tools search() fetch() note()  (no shell, no files, no code)
            │      │ search: SearXNG (clear web) / Ahmia + onion engines (Tor)
            │      │ fetch:  GET only, text/html + text/plain (+ PDF→text, optional), no JS, no images/media
            │      └─▶ local index (SQLite FTS5): page text, summary, url, sha256, time
            └─────────────── exports dossier.jsonl via framed export ───────────────┘
                                         │
                          host handoff gate (schema, caps, scanners) ──▶ Aman reviews / approves
                                         │
            ┌──────────── builder VM (network = "none") ─────────────────────┐
 Qwen ◀─relay─▶ Pi with read/bash/edit/write; dossier imported read-only    │
            └──────────── results leave only via cachy export ────────────────┘
```

## Pieces and milestones

| # | Piece | What | Size |
|---|---|---|---|
| S1 | `network = "tor"` | Same filter as WARP mode, upstream = host Tor SOCKS (127.0.0.1:9050):<br>- `.onion` allowed only in this mode;<br>- names resolved by Tor, never locally;<br>- each session gets its own Tor circuit (SOCKS auth isolation);<br>- fails closed if Tor isn't bootstrapped;<br>- WARP and Tor are never mixed in one session. | ~300 lines + tests |
| S2 | Scout agent | A small agent loop in the guest that talks to Qwen through the relay:<br>- the only tools are `search`, `fetch` and `note`. **No bash, no file writes, no package installs.** The model cannot run anything, because no tool exists for it;<br>- extraction uses Trafilatura or a stdlib HTML→text parser, inside the VM;<br>- caps: per-page bytes, pages per round, total time. | ~500 lines |
| S3 | Search backends | **SearXNG** in its own cachy session (`network = "warp"`), ~512 MB RAM, ~300 MB disk, with engines for web, Wikipedia, arXiv, GitHub and Stack Overflow.<br>**Onion:** Ahmia (onion search index) plus SearXNG's onion engines through Tor.<br>Optional paid API (Brave/Exa) later, only with your key, entered by you. | config + 1 image |
| S4 | Deep-research loop | Each round:<br>1. split the question into sub-questions;<br>2. run 3–5 queries for each one, through several engines;<br>3. de-duplicate and rerank (BM25, then Qwen);<br>4. fetch the top pages and summarise each page **separately**, so Qwen's context isn't flooded;<br>5. find the gaps and run the next round.<br>Budgets: rounds (default 4), pages (default 60), bytes, minutes. Every claim in the dossier carries its source URL, hash and quote. | ~600 lines |
| S5 | Handoff gate | Host-side checks on `dossier.jsonl`:<br>- strict schema; text only, size caps;<br>- binary, base64 blobs and ELF/PE/script magic are refused;<br>- the M6.4 secret scanner;<br>- a readable report for your review.<br>`cachy research NAME "question"` → dossier; `cachy build NAME --dossier D` → no-network builder. | ~300 lines |
| S6 | Evaluation | 20 questions: plain single-search vs. deep loop. Measure sources found, correct citations, time and tokens. | bench |

Order: S1 → S2 → S3 → S4 → S5 → S6. Each step comes with host tests and a live VM test, as for the network feature.

## Precautions (Tor and onion)
- **Nothing of yours in the scout VM:** no files, no accounts, no logins, no cookies kept between fetches. Fixed generic User-Agent, UTC clock, English locale.
- **No JavaScript, no browser:** plain HTTP fetches only, so there's no fingerprinting and no browser exploits. GET only: no form posts, no uploads, no sign-ups.
- **No images, video, audio or downloads:** only text content types are kept. This avoids drive-by payloads and keeps illegal media from ever being fetched or stored.
- **Content stop-list:** a page matching child-abuse indicators is dropped unread and its domain is blocked for good. This rule is not configurable.
- **Tor on the host is used only by the filter.** It's never exposed to the LAN, and its SOCKS port is loopback only. Each session gets fresh circuits.
- **The scout VM is destroyed after every research run.** Only the dossier leaves, and only through the gate.
- **The builder never gets network** and never sees raw pages, only gated text from the dossier.
- **Logs** of the queries, URLs and bytes stay in the session's runtime directory.

## Limits (honest)
- **Ahmia only indexes a small, filtered part of onion space.** Onion search is shallow and many sites are offline.
- **Speed:** Tor is slow (~1–5 MB/s, with high latency). Clear-web results through WARP are much faster.
- **Qwen is the bottleneck:** 60 pages at ~1–3 k tokens per summary takes minutes to tens of minutes per question.
- **WARP and Tor protect against different observers.** WARP hides you from sites, not from Cloudflare. Tor hides you from both, but exit nodes can see clear-web traffic unless it's HTTPS.

## What this will not be used for
I'll build the infrastructure. Researching censored topics, privacy, security, leaked-document journalism and threat intelligence are all fine uses. Some limits apply whatever the source: I won't help the builder turn research into weapons, attack malware, drug synthesis or anything involving minors. The stop-list and the gate enforce the parts that can be automated.

## Resources

| Part | RAM | Disk |
|---|---|---|
| Tor | ~50 MB | ~20 MB |
| SearXNG VM | ~0.5–1 GB | ~0.5 GB image |
| Scout VM | 1–2 GB | – |
| Builder VM | 2 GB | – |
| Qwen engine | as now | as now |

Total extra: ~4 GB RAM while a run is active and ~1–2 GB disk on `/mnt/shared`.

## Decisions needed from Aman
1. **Install Tor:** you run `sudo pacman -S tor && sudo systemctl enable --now tor`.
2. **SearXNG location:** in its own cachy VM (recommended, isolated) or in Docker on the host.
3. **PDFs:** allow them in the scout, converted to text in the VM (more sources, more parser risk), or not.
4. **Dossier review:** must you approve every dossier before the builder sees it (recommended), or should the gate decide alone?
