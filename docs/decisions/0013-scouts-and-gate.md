# ADR 0013: Research Scouts, Harness-Neutral Engine, and Host Gate

**Date:** 2026-12-20  
**Status:** Accepted

## Context

Deep research inside disposable KVM guests (`network = "tor" | "internet"`) needs to extract verifiable evidence from untrusted surface-web and `.onion` pages using a local Qwen4 model, without giving the model arbitrary execution or network access, and without trusting guest output on the host.

## Decision

1. **Three research drivers share one core (`deepscout`):**
   - `script`: program plans searches, prefetches in parallel, reads ranked passages (`FTS5` + `bge-m3-int8`), summarizes, verifies claim support, and synthesizes the report.
   - `agent`: Qwen drives bounded JSON actions (`search`, `open`, `more`, `find`, `note`, `track`, `finish`) with append-only context (KV-cache friendly) and inline claim verification.
   - `hybrid`: runs script breadth first, then hands pages, notes, and discovered links to `AgentScout` for depth and link-following.
2. **Harness-neutral `deepscout/engine/` package:**
   - Exposes `tools.json` schemas (`search, open, read, find, note, verify, track, status, finish`) matching `m4/relay.py`'s `'scout'` `TOOL_PROFILES` allowlist (no `bash`/`write`/`edit`).
   - Orders reasoning fields (`thought`/`evidence`) before action/verdict parameters.
3. **Fail-closed privacy & transport:**
   - Clear-web plaintext `http://` fallback over Tor is removed; clear-web requests must use HTTPS or Wayback CDX.
   - Per-host Tor `IsolateSOCKSAuth` circuits (`net/netproxy.py`) prevent cross-site correlation.
   - Optional sibling `js-fetch` VMs (`docs/research/js-fetch-plan.md`, `net/jsfetch.py`) stay strictly host-orchestrated with `model = false` and `services = []`.
4. **Host gate (`gate.py`) remains the trust boundary:**
   - Enforces file allowlist, size caps, secret/control-char/blocklist checks, optional note metadata validation (`published`, `lang`, `translation`, `tier`), stale-page flagging (`> 2` years), contradiction/negation checks, and independent quote re-verification when `snapshots.jsonl` is exported.
   - Makes all rendered Markdown inert so viewers never auto-fetch images or links from the host's real IP.

## Consequences

- Both native tool calling (via `TOOL_PROFILES['scout']`) and plain-chat JSON actions share one validated contract.
- Unattended model errors cannot leak secrets, execute host code, or downgrade clear-web Tor fetches to plaintext HTTP.
- All approved research dossiers remain explicitly gated by Aman before entering a no-network builder VM (`cachy-research approve` → `build`).
