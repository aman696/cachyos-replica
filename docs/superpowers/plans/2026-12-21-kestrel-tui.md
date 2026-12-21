# kestrel TUI Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Rename `cachy-ask` to `kestrel` and rebuild its TUI on ratatui with live token streaming, a visible thinking indicator, per-stage step lines and markdown rendering, without changing routing/research/gate behaviour.

**Architecture:** The worker thread runs one turn (`turn::execute_turn`) and reports everything as `TurnEvent`s over an mpsc channel. Streaming lives in `engine.rs` (pure `SseParser` + `ThinkSplitter`, then `chat_stream`). The UI thread owns a pure state reducer (`ui::app::App::apply`) and a ratatui view (`ui::view::draw`) redrawn at most ~30 fps. Plain/pipe mode consumes the same events and prints tokens as they come.

**Tech Stack:** Rust 1.100 stable, `ratatui` (crossterm backend), `crossterm`, `pulldown-cmark` (default features off), `unicode-width`. std threads + mpsc, no async runtime.

**Spec:** `docs/superpowers/specs/2026-12-21-kestrel-tui-design.md`

## Global Constraints

- Crate/binary name `kestrel`; launcher `bin/kestrel`; `bin/cachy-ask` becomes a shim that prints `cachy-ask is now kestrel` to stderr and execs `bin/kestrel "$@"`. Folder stays `tui/`.
- Idle RSS < ~15 MiB; streaming a long answer < ~25 MiB. No tokio/async runtime.
- Release profile keeps `opt-level = "s"`, `lto = true`, `strip = true`; add `panic = "abort"`. Binary ≤ ~3 MB.
- Engine gate (`engine::verify_port`) still runs before any request; HTTP loopback only (`127.0.0.1`).
- All untrusted text (model output, thinking, notes, research stderr) passes through `sanitize::clean` before display.
- Terminal restored (raw mode off, cursor shown, alternate screen left) on normal exit, panic, SIGTERM, SIGHUP.
- Respect `NO_COLOR` (any non-empty value → no colours, keep bold/dim).
- `cargo test --offline` must pass (crates present in the local cargo cache after the one-time fetch).
- Do not change routing, research, gate, ledger or engine-gate logic.
- Commit identity: `git -c user.name=aman696 -c user.email=76240260+aman696@users.noreply.github.com commit …`, Conventional Commits, trailer lines from the session reminder.

## Review Focus

- Inline `<think>` tags split across SSE chunks (e.g. `<thi` + `nk>`) must still be routed to thinking, never shown as answer text → test in Task 2.
- A server that sends no reasoning at all (thinking off) must show no thinking line and stream tokens normally → test in Task 2.
- Terminal escape sequences inside a web note or model reply (`\x1b]0;pwned\x07`, `\x1b[2J`) must render as inert text → test in Task 1, used by Tasks 4 and 5.
- `Esc` during research must SIGTERM the `cachy-research` child (its own handler stops the VM), and the turn must end with a "stopped" stage, not hang → test in Task 3.
- Terminal resize mid-stream and very long answers (5 000+ lines) must not panic and must keep auto-scroll pinned to the bottom unless the user scrolled up → test in Task 5.

---

### Task 1: Crates, rename, and sanitizer

**Files:**
- Modify: `tui/Cargo.toml` (package/bin name `kestrel`, deps, `panic = "abort"`)
- Create: `tui/src/sanitize.rs`
- Modify: `tui/src/main.rs` (`mod sanitize;`, help text and messages say `kestrel`)
- Create: `bin/kestrel`; Modify: `bin/cachy-ask` (shim)
- Modify: `scripts/test-host.sh` (label `kestrel-tui` instead of `rust-tui`)

**Interfaces:**
- Produces: `pub fn clean(s: &str) -> String` — removes ESC/CSI/OSC/DCS sequences and C0/C1 controls except `\n` and `\t`; bidi overrides U+202A–U+202E, U+2066–U+2069 removed.

- [ ] **Step 1:** STOP and ask Aman to approve downloading `ratatui`, `crossterm`, `pulldown-cmark`, `unicode-width` from crates.io (one-time `cargo fetch`). Do not continue without a yes.
- [ ] **Step 2: Write failing tests** in `sanitize.rs`:
  `clean("a\x1b]0;pwned\x07b") == "ab"`, `clean("x\x1b[2Jy") == "xy"`, `clean("p\x9bq") == "pq"`, `clean("l1\nl2\tz") == "l1\nl2\tz"`, `clean("ok\u{202e}rev") == "okrev"`, `clean("héllo 日本") == "héllo 日本"`.
- [ ] **Step 3:** Run `cargo test --offline sanitize` → FAIL (not defined).
- [ ] **Step 4:** Implement `clean` as a small char state machine (Normal / Esc / Csi / Osc-until-BEL-or-ST).
- [ ] **Step 5:** Update `Cargo.toml` name/bin to `kestrel`, add deps (default-features off where offered; ratatui with `crossterm` feature only), `cargo fetch`, then `cargo test --offline` → all PASS (existing 12 + new).
- [ ] **Step 6:** Write `bin/kestrel` (the current `bin/cachy-ask` body, binary path `tui/target/release/kestrel`); turn `bin/cachy-ask` into the shim; `shellcheck -S warning bin/kestrel bin/cachy-ask` → clean.
- [ ] **Step 7:** Commit `feat(kestrel): rename cachy-ask to kestrel, add sanitizer and TUI crates`.

### Task 2: Streaming client

**Files:**
- Modify: `tui/src/engine.rs`

**Interfaces:**
- Produces:
  - `pub enum StreamEvent { Thinking(String), Token(String), Done { prompt_tokens: u64, completion_tokens: u64, secs: f64 } }`
  - `pub struct SseParser` with `fn new() -> Self` and `fn feed(&mut self, bytes: &[u8]) -> Vec<SseItem>` where `pub enum SseItem { Delta { reasoning: Option<String>, content: Option<String> }, Usage { prompt: u64, completion: u64 }, End }` (handles `data: [DONE]`, CRLF, events split across reads, chunked transfer encoding decoded before feeding).
  - `pub struct ThinkSplitter` with `fn push(&mut self, content: &str) -> Vec<StreamEvent>` splitting inline `<think>…</think>` into `Thinking`/`Token`, buffering partial tags.
  - `pub fn chat_stream(port: u16, model: &str, messages: &[(String, String)], max_tokens: u64, temperature: f64, reasoning_effort: &str, cancel: &AtomicBool, on_event: &mut dyn FnMut(StreamEvent)) -> Result<String, String>` — sends `"stream": true` and `"stream_options": {"include_usage": true}`; returns the full answer text (thinking excluded); returns `Err("stopped")` when `cancel` is set (checked between reads; socket read timeout 250 ms loop, overall 300 s).
  - `chat_completions` keeps its signature and calls `chat_stream` with a no-op callback.

- [ ] **Step 1: Write failing tests:**
  - `sse_split_across_reads`: feed `b"data: {\"choices\":[{\"delta\":{\"content\":\"He"` then `b"llo\"}}]}\n\ndata: [DONE]\n\n"` → items `[Delta{content:Some("Hello")}, End]`.
  - `sse_reasoning_field`: delta with `reasoning_content:"plan"` → `Delta{reasoning:Some("plan"), content:None}`.
  - `sse_usage_chunk`: `{"choices":[],"usage":{"prompt_tokens":5,"completion_tokens":7}}` → `Usage{prompt:5, completion:7}`.
  - `think_tags_split`: pushes `"<thi"`, `"nk>idea</th"`, `"ink>Answer"` → `[Thinking("idea"), Token("Answer")]` (concatenate adjacent same-kind events before asserting).
  - `no_reasoning_plain_tokens`: pushes `"Hi "`, `"there"` → only `Token` events, no `Thinking`.
  - `stream_cancel_returns_stopped`: local `TcpListener` mock writes headers + one chunk then sleeps 2 s; with `cancel` set after first token, `chat_stream` returns `Err("stopped")` within 1 s.
  - `stream_against_mock_collects_answer`: mock streams reasoning "r", content "A","B", usage, `[DONE]` → returns `Ok("AB")`, callback saw `Thinking("r")`, `Token("A")`, `Token("B")`, `Done{completion_tokens:2,..}`.
- [ ] **Step 2:** `cargo test --offline sse_ think_ stream_ no_reasoning` → FAIL.
- [ ] **Step 3:** Implement the types and `chat_stream` (reuse `decode_chunked_bytes` logic incrementally; keep `json::parse` for each `data:` payload).
- [ ] **Step 4:** Tests → PASS; existing tests still PASS.
- [ ] **Step 5:** Commit `feat(kestrel): stream Qwen replies (SSE, reasoning, inline think tags, cancel)`.

### Task 3: Turn events, stage parsing, cancel

**Files:**
- Create: `tui/src/turn.rs` (move `execute_turn`, `answer_inline` out of `main.rs`)
- Modify: `tui/src/harness.rs` (`run_cachy_research` takes `cancel: &AtomicBool` and reports the child PID; replace `.lines().flatten()` with `.lines().map_while(Result::ok)`)
- Modify: `tui/src/main.rs`

**Interfaces:**
- Consumes: `engine::chat_stream`, `engine::StreamEvent` (Task 2).
- Produces:
  - `pub enum StageState { Running, Done, Failed, Stopped }`
  - `pub enum TurnEvent { Stage { id: &'static str, label: String, state: StageState }, Log(String), Thinking(String), Token(String), Usage { prompt_tokens: u64, completion_tokens: u64, secs: f64 }, Confirm(String, Sender<bool>), Finished { route: RouteDecision, answer: String } , Error(String) }`
  - Stage ids: `"route"`, `"scout"`, `"gate"`, `"answer"`, `"builder"`.
  - `pub fn execute_turn(cfg: &Config, prompt: &str, history: &[Turn], cancel: &AtomicBool, tx: &Sender<TurnEvent>)` — same decisions as today; synthesis and direct/inline answers use `chat_stream` and forward `Thinking`/`Token`; the router stays non-streamed.
  - `pub fn parse_research_line(line: &str) -> Option<(&'static str, String)>` mapping `cachy-research [Ns]: create …` → `("scout","Preparing scout VM")`, `import` → `("scout","Staging scout files")`, `start` → `("scout","Scout VM searching (network=<net>)")`, `export` → `("scout","Exporting notes")`; any other line → `None` (sent as `Log`).
  - `Config` moves to `turn.rs` as `pub struct Config` (same fields).

- [ ] **Step 1: Write failing tests:**
  - `research_line_mapping`: the four lines above map as listed; `"cachy-research: extras on"` → `None`.
  - `direct_turn_streams_tokens`: fake `Config` pointing at a mock streaming server (reuse Task 2 mock helper, route reply `{"route":"direct",...}` first, then stream "A","B") → events contain `Stage{id:"route",state:Done}`, `Token("A")`, `Token("B")`, `Finished{answer:"AB"}` in that order.
  - `cancel_kills_research_child`: `run_cachy_research` with `repo_root` pointing at a temp dir whose `bin/cachy-research` is a bash script `trap 'echo stopped >&2; exit 130' TERM; echo "cachy-research [0.1s]: start x" >&2; sleep 30` ; set `cancel` after first status line → returns within 3 s and the script's `stopped` line was observed.
- [ ] **Step 2:** `cargo test --offline research_line direct_turn cancel_kills` → FAIL.
- [ ] **Step 3:** Implement: research child spawned as today; a watcher loop polls `cancel` every 200 ms and sends `libc`-free `kill(pid, SIGTERM)` via the existing `extern "C"` block; after kill emit `Stage{id:"scout",state:Stopped}`.
- [ ] **Step 4:** Tests → PASS; all old tests PASS (update imports).
- [ ] **Step 5:** Commit `refactor(kestrel): turn events, research stage lines, Esc cancel`.

### Task 4: Markdown rendering

**Files:**
- Create: `tui/src/markdown.rs`

**Interfaces:**
- Consumes: `sanitize::clean` (Task 1).
- Produces: `pub fn render(md: &str, width: u16, theme: &Theme) -> Vec<ratatui::text::Line<'static>>` and `pub struct Theme { pub color: bool }` with `fn from_env() -> Theme` (`NO_COLOR` → `color:false`). Styles: headings bold (+accent), `**bold**`, `*italic*`, inline code accent fg, fenced code blocks indented 2 with a dim left bar `│`, list bullets `•`, numbered lists keep numbers, `[nN]` citations accent colour, `[verifier-flag…]` and `[removed]` warning colour. Links render as text only (never as hyperlinks/OSC 8).

- [ ] **Step 1: Write failing tests** (compare plain text of spans + chosen modifiers):
  - `md_heading_bold`: `"# Title"` → one line, text `"Title"`, BOLD.
  - `md_list_and_code`: `"- a\n- b\n\n```\nx=1\n```"` → lines `"• a"`, `"• b"`, `""`, `"│ x=1"`.
  - `md_citation_colored`: `"see [n3]"` → a span `"[n3]"` with fg set when `color:true`, no fg when `color:false`.
  - `md_escape_inert`: `"hi \x1b[2J"` → text `"hi "` (sanitized).
  - `md_wraps_to_width`: 30-word paragraph at width 20 → every line's `unicode_width` ≤ 20.
- [ ] **Step 2:** `cargo test --offline md_` → FAIL.
- [ ] **Step 3:** Implement with `pulldown_cmark::Parser` events → styled spans → word-wrap by `unicode-width` (re-render the streaming answer each frame; cap re-render to the last answer block only).
- [ ] **Step 4:** Tests → PASS.
- [ ] **Step 5:** Commit `feat(kestrel): markdown rendering for answers`.

### Task 5: App state and view

**Files:**
- Create: `tui/src/ui/mod.rs` (`pub mod app; pub mod view; pub fn run(cfg: Config) -> io::Result<()>`)
- Create: `tui/src/ui/app.rs`, `tui/src/ui/view.rs`
- Modify: `tui/src/main.rs` (delete hand-written termios/ANSI TUI: `RawGuard`, `draw`, `handle_key`, `wrap_*`, `next_key_event`, `push_padded`, related tests replaced below)

**Interfaces:**
- Consumes: `TurnEvent`, `StageState`, `execute_turn` (Task 3), `markdown::render`, `Theme` (Task 4), `sanitize::clean`.
- Produces:
  - `pub struct App` with `fn new(cfg: Config) -> Self`, `fn apply(&mut self, ev: TurnEvent)`, `fn on_key(&mut self, key: crossterm::event::KeyEvent) -> Action`, where `pub enum Action { None, Submit(String), Cancel, Quit, Confirm(bool) }`.
  - Transcript model: `Vec<Block>` with `pub enum Block { User(String), Stage { id: &'static str, label: String, state: StageState }, Log(String), Thinking { text: String, started: Instant, secs: Option<f64> }, Answer(String), Error(String), Meta(String) }`; at most 200 blocks (drop oldest), thinking text capped at 64 KiB per block.
  - `pub fn draw(f: &mut ratatui::Frame, app: &App)` producing the spec layout: header line (`kestrel  <model> · offline ✓ · <mode>` left, `ctx <prompt_tokens/1000>k · <completion_tokens/secs> tok/s` right, from the last `TurnEvent::Usage`), transcript, rounded input box (grows to 5 lines), hint line `esc stop · ctrl-t thinking · pgup/pgdn scroll · /help`. Running stage shows a spinner `⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏` (100 ms), done `✓`, failed `✗`, stopped `■`. Thinking line `✻ Thinking… (Ns)` while running, `✻ Thought for Ns` after; `ctrl-t` toggles showing its text dim. Streaming answer ends with `▌`. Approval shows a framed popup `Approve N notes? [y/N]` over the transcript.
  - Keys: Enter submit, Shift-Enter/Alt-Enter newline, Up/Down history (when input empty or single-line), PgUp/PgDn scroll, Esc → `Cancel` while busy (else clear input), Ctrl-T toggle thinking, Ctrl-D/Ctrl-C quit when idle (Ctrl-C while busy = Cancel), `y`/`n` when confirming.
  - Slash commands keep today's set (`/help`, `/clear`, `/net`, `/profile`, `/quit`, …) — port `run_slash` as is.

- [ ] **Step 1: Write failing tests** (use `ratatui::backend::TestBackend`):
  - `app_tokens_append_to_answer`: apply `Token("Hel")`, `Token("lo")` → last block `Answer("Hello")`.
  - `app_thinking_then_answer`: `Thinking("x")` then `Token("A")` → Thinking block has `secs: Some(_)`, then `Answer("A")`.
  - `app_stage_updates_in_place`: `Stage{id:"scout",Running}` then `Stage{id:"scout",label:"Exporting notes",Running}` then `Done` → one Stage block for `scout`, state Done, latest label.
  - `app_autoscroll_and_manual_scroll`: 5 000 `Token("line\n")` events on an 80×24 TestBackend → bottom row shows the newest text; after PgUp the view stays put when 10 more tokens arrive.
  - `view_resize_no_panic`: draw at 80×24, then 20×5, then 200×60 → no panic; at 20×5 renders the header text truncated.
  - `view_header_and_hint`: rendered buffer contains `kestrel`, `offline ✓`, `esc stop`.
  - `view_escape_inert`: `Answer("\x1b]0;pwned\x07ok")` → buffer contains `ok` and no `\x1b`.
  - `keys_esc_cancels_when_busy`: busy app, Esc → `Action::Cancel`; idle app, Esc → clears input, `Action::None`.
- [ ] **Step 2:** `cargo test --offline app_ view_ keys_` → FAIL.
- [ ] **Step 3:** Implement `App`, `draw`, and `run`: alternate screen + raw mode via crossterm, a panic hook and SIGTERM/SIGHUP flag that restore the terminal, a loop of `event::poll(33 ms)` → keys/resize, drain the `TurnEvent` channel, redraw only when something changed or a spinner tick is due. Worker thread per turn as today, with a shared `Arc<AtomicBool>` cancel flag reset per turn.
- [ ] **Step 4:** Tests → PASS; remove obsolete tests of deleted functions (`key_event_buffering_and_chunked_utf8` keeps only its chunked-UTF-8 half, moved to engine tests; `tui_wrap_scroll_and_slash` replaced by the app tests).
- [ ] **Step 5:** Commit `feat(kestrel): ratatui TUI with stages, thinking, streaming answers`.

### Task 6: Plain mode, docs, memory check

**Files:**
- Modify: `tui/src/main.rs` (plain REPL and one-shot prompt consume `TurnEvent`s: stages to stderr as `● label` / `✓ label`, thinking to stderr as one `✻ Thinking… done (Ns)` line, tokens to stdout as they arrive)
- Modify: `README.md`, `bin/cachy-help`, `CHANGELOG.md`, `ROADMAP.md`, `docs/usage*` mentions of `cachy-ask` → `kestrel` (CHANGELOG keeps history; add an entry)
- Modify: `.gitignore` if needed (`tui/target/` already ignored)

**Interfaces:**
- Consumes: everything above.

- [ ] **Step 1: Write failing test** `plain_mode_prints_tokens_incrementally`: run `print_events` (the plain consumer, `fn print_events(rx: Receiver<TurnEvent>, out: &mut dyn Write, err: &mut dyn Write)`) with events `Stage(route,Done)`, `Token("A")`, `Token("B")`, `Finished` → `out == "AB\n"`, `err` contains `✓`.
- [ ] **Step 2:** Run → FAIL; implement; run → PASS.
- [ ] **Step 3:** `cargo build --release` → binary ≤ ~3 MB (`ls -l tui/target/release/kestrel`).
- [ ] **Step 4: Memory check** (needs Qwen running; skip with a note if it isn't): start `bin/kestrel`, idle 10 s, read `VmRSS` from `/proc/<pid>/status` → < 15 MiB; ask a long direct question, read peak `VmHWM` → < 25 MiB. Record both numbers in CHANGELOG.
- [ ] **Step 5:** `make test` and `make lint` → PASS; `cargo clippy --all-targets` → no new warnings beyond `too_many_arguments` / `type_complexity`.
- [ ] **Step 6:** Update docs (`git grep -n cachy-ask` returns only CHANGELOG history lines and the shim).
- [ ] **Step 7:** Commit `docs(kestrel): rename in docs, plain-mode streaming, memory numbers`.
