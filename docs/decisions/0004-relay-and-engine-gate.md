# 0004 — Model access only through an allowlisting relay with a fail-closed engine gate

**Context.** Pi in the guest needs a model. The local engine (Strata, Qwen) also exposes admin routes and could be started with MCP or web tools that reach the host.

**Decision.** The guest has no network. Pi talks to `127.0.0.1:8095` in the guest; a guest helper forwards to virtio-serial port `relay0`; the host relay rebuilds each request from allowlisted fields, validates nested messages and tool schemas (≤ 4 tools: read, bash, edit, write) and pins the model. Before every request the engine gate inspects `/proc`: exactly one server, `--offline`, loopback-only sockets, no MCP flags, env or processes. Any doubt → 503, and the runner aborts (exit 3).

**Consequences.** Native and relay throughput are equal within noise (15K: TTFT 6.96 vs 6.88 s). Tool calls not offered in the request are refused. An impersonating server on the port gets 503.

**Failed approach.** The M4.2 MCP check only looked at direct children; the launcher daemonises the server, so it found nothing. Fixed by walking all descendants.
