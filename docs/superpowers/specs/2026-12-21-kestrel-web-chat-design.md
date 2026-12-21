# kestrel: normal chat with Qwen-controlled web search (host)

## Intent
Aman wants plain `kestrel` (normal Qwen) to behave like a normal chat assistant that can use the internet when it
needs to, using our own search engine (SearXNG, surface web only), running directly on the laptop with no VM.
Qwen itself decides when to search and what to open (tool calls), not a fixed script.
`kestrel --abliterated` keeps today's behaviour: auto routing, scout VM, Tor/dark web, host gate.

## Goals
- Normal model → chat mode by default: messages go straight to Qwen, no router, no VM, no gate.
- Qwen gets 3 tools: `search(q)` (host SearXNG), `open(url)` (fetch + clean a page), `find(q, page?)` (best passages).
- Live activity lines: `⌕ search "…"`, `↗ open host/path`, `⌕ find "…"`, then streamed answer with source links.
- Normal limits: answer up to 8192 tokens, default thinking, last 12 turns in full.
- Memory stays low (kestrel a few MiB; SearXNG ~100 MiB while running).

## Non-goals / anti-goals
- No Tor, no onion engines, no VM, no quote gate/ledger in chat mode.
- No new Rust crates for HTTPS: page fetches use the system `curl`.
- Never a direct-from-laptop fetch when WARP is down: `open` fails with a clear message instead.

## Approaches considered
- A (picked): Qwen tool calls (search/open/find) executed by kestrel on the host. Small talk stays instant.
- B: always search and paste top pages each message. Rejected: slow for every message, fills context.
- C: let Qwen hit DuckDuckGo directly without SearXNG. Rejected: not our engine, weaker results.

## Decided how
- SearXNG installed on host at `/mnt/shared/AI/searxng-host` (git clone + venv --copies; NTFS-illegal template files
  skipped by sparse checkout), settings from `search/searxng/settings.yml` with port 8890, bind 127.0.0.1, outgoing
  proxy `socks5h://127.0.0.1:40000` (WARP). `bin/searxng-host start|stop|status`; kestrel starts it if needed and stops
  it at exit only if it started it.
- `open`: http/https only, refuses localhost, `.local/.lan/.internal/.cachy`, `.onion`, and non-public IP literals;
  `curl --socks5-hostname 127.0.0.1:40000`, 20 s, 3 MiB cap, ≤5 redirects, http/https protocols only; HTML → text in
  Rust; text sanitized; ≤10 pages kept per turn; first 6000 chars returned to Qwen with a page id.
- Loop: ≤8 tool steps per message, then Qwen must answer. System prompt gives today's UTC date and asks for [n] cites
  with a Sources list.
- Mode: normal → `chat`, abliterated → `auto` (old router). `/mode chat|auto|direct|web|dark` stays.

## Left to the builder
Exact system prompt wording, HTML-to-text details, passage scoring, UI glyph colours.
