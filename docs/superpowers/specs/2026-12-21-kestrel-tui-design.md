# kestrel: TUI redesign of cachy-ask (design)

Date: 2026-12-21 · Status: approved by Aman (approach A, layout sketch below)

## Intent

`cachy-ask` works but looks bare: a coloured header bar, plain text, a blue status bar and an `ask>` line,
built from hand-written ANSI codes. Qwen's answer appears as one block after a long silent wait,
because the client never streams and throws the thinking text away. Aman wants it to look and feel like
modern agent TUIs (Claude Code, Codex CLI): you see Qwen think and type, and you always know which stage
is running. The tool is also renamed to **kestrel**.

## Goals

- Rename: binary and launcher become `kestrel` (`bin/kestrel`, crate `kestrel`, folder `tui/` stays).
  `bin/cachy-ask` stays one release as a 3-line shim that prints a rename notice and execs `bin/kestrel`.
- Live streaming: request `"stream": true`, parse SSE `data:` lines, render answer tokens as they arrive,
  with a cursor at the end.
- Thinking visible: show `✻ Thinking… (Ns)` while reasoning tokens arrive (SSE `delta.reasoning_content`,
  or text inside `<think>…</think>` if the server inlines it). `ctrl-t` expands/collapses the thinking text
  (dim, below the line). Thinking is never added to history.
- Stages as steps: routing, scout VM, gate, MiniCheck, synthesis, builder each get one line with a marker
  (`●` running / `✓` done / `✗` failed) and short counts, under the turn they belong to.
- Markdown rendering of answers: headings, bold/italic, lists, inline code, fenced code blocks (one accent
  colour, no syntax-highlighting engine), `[nN]` citations coloured, `[verifier-flag]` in warning colour.
- Header: name, model, `offline ✓` (engine gate result), mode, context size, tokens/s of the last reply.
- Input: rounded box at the bottom, multi-line growth up to 5 lines, history Up/Down, `/help` hints.
- Keys: `Esc` stops the current reply or stage (cancels the stream; for research, stops `cachy-research`
  child by its PID, which stops its throwaway VM), `ctrl-t` thinking, PgUp/PgDn scroll, `ctrl-d` quit.
- Approval: a small framed prompt `Approve N notes? [y/N]` instead of the status-bar text.
- `--plain` and non-TTY (pipe) modes keep working; they print streamed tokens to stdout as they come.

## Non-goals

- No new features in routing, research, gate, ledger or engine-gate logic (behaviour stays identical).
- No mouse support, themes, or config files.
- No syntax highlighting engine (syntect is heavy on memory).

## Anti-goals

- Higher memory: idle RSS must stay under ~15 MiB and under ~25 MiB while streaming a long answer
  (current binary: ~4 MiB idle). No async runtime (no tokio); std threads + channels as today.
- Weaker safety: the engine gate still runs before any request; HTTP stays loopback-only;
  untrusted text (notes, web content, model output) is stripped of terminal control sequences before
  drawing, so a page cannot move the cursor or retitle the terminal.

## Constraints

- Rust stable 1.100, Linux only. Crates allowed (Aman: library-free not required, keep memory low):
  `ratatui` (crossterm backend), `crossterm`, `pulldown-cmark` (default features off),
  `unicode-width`. Optionally `serde_json` to replace the hand-written `json.rs`. `sha2` may replace
  the hand-written SHA-256. Each pulled with default features off where possible.
  Downloading these crates from crates.io is a new download: confirm with Aman before the first `cargo fetch`.
- Release profile keeps `opt-level = "s"`, `lto`, `strip`; `panic = "abort"` allowed. Binary may grow to ~3 MB.
- Terminal must be restored on panic, SIGTERM, SIGHUP (raw mode off, cursor shown, alt screen left).
- Existing tests keep passing; `scripts/test-host.sh` runs `cargo test --offline`
  (so crates must be vendored or present in the local cargo cache before CI/host tests).

## Approaches

- **A. ratatui + crossterm (picked).** Standard Rust TUI stack (used by Codex CLI). Real layout,
  wrapping, scrolling and styled spans; much less hand-written terminal code. Cost: ~2.5 MB more binary,
  a few MiB RSS.
- B. Keep library-free and hand-draw boxes, markdown, wrapping. Rejected: roughly double the code and
  more display bugs, the over-engineering already flagged in the audit.
- C. Ship a Node/Python TUI (e.g. Ink, Textual). Rejected: far more memory and a runtime dependency.

## Layout

```
 kestrel  qwen4-35b · offline ✓ · auto                          ctx 3.1k · 42 tok/s
─────────────────────────────────────────────────────────────────────────────────────
 › what changed in linux 6.19?

 ● Routing → web · short · "linux 6.19 changes"
   ⎿ ✓ Scout VM (WARP) · 12 searches · 6 pages · 9 notes
   ⎿ ✓ Gate OK · 9 kept · 0 refused · MiniCheck 1 flagged

 ✻ Thinking… (7s)                                               [ctrl-t to show]

 ● Linux 6.19 adds **sched_ext** improvements [n1] and a new NTFS driver [n3]▌
─────────────────────────────────────────────────────────────────────────────────────
╭───────────────────────────────────────────────────────────────────────────────────╮
│ > ask anything…                                                                   │
╰───────────────────────────────────────────────────────────────────────────────────╯
  esc stop · ctrl-t thinking · pgup/pgdn scroll · /help
```

## Decided how

- Streaming lives in `engine.rs` as `chat_stream(…, on_event)` emitting `Thinking(String)`,
  `Token(String)`, `Done{usage}`; `chat_completions` becomes a thin wrapper that collects tokens
  (router and other non-UI callers keep their API).
- The worker thread sends `UiEvent::{Stage, StageDone, Thinking, Token, Done, Confirm, Err}` over the
  existing channel; the UI thread redraws at most ~30 fps (coalesce tokens between frames).
- Stage lines come from `execute_turn` calls plus parsing well-known `cachy-research` stderr lines;
  unknown lines go to a dim log line under the current stage (last one only).
- Cancel: an `AtomicBool` checked between SSE chunks (stream socket is dropped), and for research the
  child PID is killed with SIGTERM, then the existing `_stop_scout` path cleans up the VM.

## Left to the builder

- Exact colours (pick a calm palette that works on dark and light terminals; respect `NO_COLOR`).
- Whether to replace `json.rs`/SHA-256 with crates now or later (only if it saves code without
  raising memory).
- Exact list of recognised `cachy-research` stderr lines for stage parsing.
- Doc updates: README, `bin/cachy-help`, CHANGELOG, ROADMAP mention `kestrel` instead of `cachy-ask`.
