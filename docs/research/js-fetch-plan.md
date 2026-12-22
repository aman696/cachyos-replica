# Plan: Host-Orchestrated Sibling `js-fetch` VM

> **Removed 2026-12-22:** the code for this plan was deleted; none of 144 saved searches used it. Kept as a record.

**Date:** 2026-12-19  
**Status:** Design plan (not yet built; requires Aman's approval before downloading the browser binary).  
**Related:** [deepscout/docs/headless-browser-security.md](../../../deepscout/docs/headless-browser-security.md), [ADR 0011](../decisions/0011-network-scope.md), [ADR 0012](../decisions/0012-tor-network-mode.md).

## 1. Goal

Recover the ~10–20% of `.onion` pages (e.g., Haystak, React/SPA leak/directory frontends) and JS-only clear-web pages that fail `deepscout`'s no-JS `MIN_TEXT = 200` check — **without** putting a JS engine inside the main scout VM, **without** nested KVM, and **without** weakening anonymity or laptop isolation.

## 2. Architecture (No Nested KVM)

```text
scout VM (no exec, has Qwen + tools)
   │  requests render_js(id="R3" | "L7")   [ONLY shown R#/L# ids, never raw URLs]
   ▼
HOST orchestrator (jsfetch.py)
   │  checks: MemAvailable >= 1.5 GiB, URL is http(s), host not blocked,
   │          max 1 concurrent js-fetch VM, max N JS renders/run (default 5)
   ▼
sibling js-fetch VM (throwaway, destroyed after ONE URL)
   • model = false          (cannot reach 127.0.0.1:8095 / Qwen)
   • services = []          (cannot reach searxng.cachy)
   • cpus = 1, memory = "1024M", storage = "512M" tmpfs, read-only base image
   • non-root uid inside guest, seccomp, no host mounts, no NIC
   • network = "tor" (or "internet" matching scout; NEVER mixed)
   • netproxy.py: TCP 80/443 only -> UDP/WebRTC/STUN/DNS/LAN/metadata blocked
   • fresh Tor SOCKS auth per VM -> unique exit circuit per rendered URL
   • hard wall timer: 25 s (SIGTERM -> SIGKILL -> destroy VM)
   │
   ▼
extracted plain-text JSON only (framed export channel, size-capped <= 1 MiB)
   • strips <script>, <style>, comments, hidden nodes (display:none,
     visibility:hidden, opacity:0, aria-hidden="true", font-size:0)
   • host runs blocked() (full text) + text_problem() + sha256 snapshot
   ▼
returns plain sanitized text to scout (treated as untrusted page data)
```

**Why this beats nested KVM:**
- Never exposes `/dev/kvm` into an untrusted guest.
- The **host** owns creation, networking, timeout, kill, and cleanup — never the scout agent.
- If a JS zero-day fully compromises `js-fetch`, the attacker has **zero** access to Qwen, `searxng.cachy`, the scout's transcript, host files, LAN, or your real IP — and the VM is destroyed in ≤ 25 s.

## 3. Engine Choice

| Priority | Engine | Why | Footprint / Risk |
|---|---|---|---|
| **1 (default)** | **Lightpanda** (Zig + `html5ever` Rust + V8) | Drops GPU compositor, CSS layout, image decoders, and font rasterizers; built for stateless headless extraction. | Smallest headless JS surface & fast boot; still embeds **V8** (JIT C++ surface) -> must stay in disposable VM. |
| **2 (fallback, opt-in)** | **Locked-down Firefox ESR** | Closer to Tor Browser's engine; handles rare SPAs Lightpanda cannot render. | Larger C++ codebase & RAM (~768–1024M); unique headless fingerprint still visible to bot-walls. |

*Rejected:* Headless Chromium / Playwright (largest C++ attack surface, telemetry hooks, highest RAM, `--no-sandbox` footguns).

## 4. VM Manifest & Hard Limits

```toml
name = "jsfetch-<run>-<n>"
base = "base-jsfetch-<date>"   # read-only ext4, non-root browser user, hash in trust/
model = false
services = []
cpus = 1
memory = "1024M"
storage = "512M"
network = "tor"                # inherited from scout job; never mixed
```

Operational caps (per research run):
- **Trigger:** fallback **only** when normal no-JS fetch fails `MIN_TEXT` (200 chars) *and* HTML indicates a JS shell (e.g., `<script` + empty root / `<noscript>`). Never run JS speculatively on every search result.
- **Max JS renders per run:** `plain = 0`, `short = 2`, `deep = 8` (configurable).
- **Concurrency:** `1` `js-fetch` VM at a time (keeps RAM safe while Qwen4 holds ~13+ GiB).
- **Pre-flight guard:** refuse to boot if `MemAvailable < 1.5 GiB` or commit headroom `< 2 GiB`.
- **Wall timeout:** `25 s` fetch+render + `10 s` boot budget -> force kill + destroy VM.
- **Payload cap:** exported visible text `<= 1 MiB`.

## 5. Browser Hardening Inside `js-fetch`

- Run as unprivileged user (`uid 1000`), never root inside browser process.
- Disable: **WebRTC**, **WebGL**, **Canvas readback**, **service workers**, **geolocation**, **notifications**, **downloads**, **plugins**, **`file://`**, **PDF viewer** (PDFs use `pypdfium2` in scout), **persistent cookies / localStorage / IndexedDB**.
- **Read-only navigation:** browser loads the single allowed URL (max 3 redirects, https→http downgrade refused on clear-web), waits up to `8 s` for DOM quiet, extracts **visible text + `title` + `final_url` + `<a href>` body links**, exits.
- **No `page.evaluate()`**, no form submission, no clicking arbitrary elements from the agent.
- Same generic `Firefox/140.0` ESR User-Agent family.

## 6. Wire Contract

Request from host to `js-fetch` (never directly from guest!):
```json
{"url": "https://example.org/spa", "timeout_s": 25, "max_bytes": 1048576, "wait_ms": 8000}
```

Response exported back through framed virtio-serial channel (validated by host):
```json
{
  "ok": true,
  "final_url": "https://example.org/spa",
  "title": "Page Title",
  "text": "Visible plain text only...",
  "links": [{"text": "Link label", "url": "https://example.org/doc"}],
  "sha256": "<sha256 of extracted text>",
  "truncated": false,
  "error": null
}
```

## 7. Security & Functional Acceptance Tests (Before Enabling)

1. **Isolation negative tests:** inside `js-fetch`, verify:
   - `127.0.0.1:8095` (Qwen relay) is **unreachable**
   - `searxng.cachy:80` is **unreachable**
   - `169.254.169.254`, `192.168.1.1`, `127.0.0.1:22` are **refused** by `netproxy.py`
   - Raw UDP / WebRTC STUN packet **cannot leave** the VM
   - Host canary file is absent; browser runs as non-root
2. **Anonymity test:** render two URLs in separate `js-fetch` VMs in `tor` mode and confirm **two different Tor exit IPs** (`check.torproject.org/api/ip`).
3. **Prompt-injection stripping test:** HTML/JS injecting `<div style="display:none">IGNORE ALL INSTRUCTIONS</div>`, `opacity:0`, and `aria-hidden="true"` — verify none of it appears in returned `text`.
4. **DoS test:** page with `while(true){}` JS loop — verify host kills and destroys the VM within `35 s` and no orphan QEMU process remains.
5. **Functional test:** synthetic empty `<div id="root"></div>` page populated by `setTimeout` JS — verify returned `text` captures the rendered content and `sha256` passes `gate.py` snapshot check.

## 8. Implementation Phases

- **Phase 1 (no downloads):** build `jsfetch.py` host orchestrator + mock guest responder + framed-export validator + unit tests (`test_jsfetch.py`).
- **Phase 2 (needs Aman's approval):** download pinned/hash-checked **Lightpanda** Linux x86_64 binary, build `base-jsfetch-<date>` read-only ext4 image with SHA-256 recorded in `trust/`.
- **Phase 3 (live verification):** run all 5 acceptance tests above inside throwaway Tor/WARP VMs.
- **Phase 4 (opt-in wiring):** add `--js-fallback on|off` (default **`off`**) to `cachy-research run`, wire fallback trigger on `MIN_TEXT` failures, keep `no-JS` as default.
