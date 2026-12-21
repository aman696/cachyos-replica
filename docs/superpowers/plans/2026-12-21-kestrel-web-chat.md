# kestrel web chat — plan
Spec: docs/superpowers/specs/2026-12-21-kestrel-web-chat-design.md. Branch `kestrel-web`. Test: `cd tui && cargo test --offline`.

1. engine.rs — tool calls in streams. `SseItem::ToolCall{index,id,name,args}`; `pub struct ToolCall{id,name,arguments}`;
   `pub fn chat_stream_full(port, body:&str, cancel, on_event) -> Result<(String, Vec<ToolCall>), String>` (old
   `chat_stream` wraps it); `pub fn chat_body_msgs(model, messages:&[Val], tools:Option<&Val>, max_tokens, temp, effort)`.
   Tests: `sse_tool_call_fragments_join`, `stream_returns_tool_calls` (mock server).
2. web.rs — `html_to_text`, `url_allowed`, `parse_searx(json)->Vec<Hit>`, `Pages` store + `find`, `tool_defs()`,
   `Web{search_port, socks}` with `search/open/find` via curl. Tests: `html_text_drops_script_style`,
   `url_rules`, `searx_parse`, `find_ranks_passages`, `open_refuses_when_warp_down`.
3. turn.rs chat mode — `run_chat(cfg, prompt, history, cancel, tx, tools:&mut dyn FnMut(&ToolCall)->(String,String))`
   ≤8 steps; `TurnEvent::Activity(String)`; App/view show activity lines; plain mode prints them; mode default
   chat for normal, auto for abliterated; `/mode chat|auto`. Tests: `chat_tool_loop_then_answer`,
   `chat_step_cap`, `default_mode_by_model`, app renders activity.
4. Lifecycle + docs — `bin/searxng-host start|stop|status`, `scripts/install-searxng-host.sh`; kestrel starts
   SearXNG when chat mode needs it, stops it at exit if it started it; README/CHANGELOG/help; live test with Qwen;
   memory numbers.
Review focus: prompt-injected pages asking to open local/private URLs; WARP down; SearXNG down; very large/binary
pages; tool-call JSON broken or unknown tool; Esc during a curl fetch.
