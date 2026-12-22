# Security

## Threat model

The agent in the guest is assumed hostile: it knows it is virtualised and runs arbitrary code as guest root. The project code it works on is also untrusted. The design is judged by what the guest can **read, change, export and recover**.

The table is about the **VMs**. `kestrel` in laptop mode is different by decision: see below.

| Boundary | Enforcement |
|---|---|
| Host files | No shared folders, 9p or virtiofs. Data enters only by explicit import; credential-like paths are refused |
| Host execution | Project code, package scriptlets and project-file parsers never run on the host |
| Exports | Framed protocol with session nonce, per-file sha256, size and count caps, strict parser, atomic publish; the host never mounts guest filesystems |
| Network | `-nic none` always. Default: the model relay is the only channel, allowlisted per route, model and field. Opt-in `network = "internet"`: an HTTP proxy whose only exit is the host filter → Cloudflare WARP; public IPs on ports 80/443 only, never LAN or host, DNS over HTTPS through WARP, fails closed (ADR 0011). Opt-in `network = "tor"`: same filter, exit via the local Tor service, names resolved by Tor, v3 onions only (ADR 0012). Services between sessions only as `<name>.cachy:80` through `net/svc.py` |
| Deep search | The scout VM has no execution tools and is untrusted; the host gate re-checks schema, sizes, text, the stop-list and block-list, re-checks every quote against the exported page snapshots (missing snapshots, dossier or run.json = refused), and makes reports inert (no images, HTML, links, bare URLs, control or bidi characters). The builder VM has no network and gets only approved notes |
| Model engine | Engine MCP gate checks the engine process tree, arguments, environment and listening sockets before every request; fails closed. Default: Strata `--offline` only. Opt-in `CACHY_ALLOW_LLAMA_SERVER=1`: a `llama-server` bound to 127.0.0.1 with `--no-webui` and `--no-webui-mcp-proxy` and no tools, agent, MCP, media or static-file flags or variables |
| Devices | No GPU, USB or host devices; `-nodefaults` |
| Resources | systemd scope: MemoryMax, MemorySwapMax=0, CPUQuota, TasksMax; QEMU `-sandbox` seccomp |
| Image trust | sha256 records on btrfs `/home` (`trust/`), checked at every boot; images on NTFS are not trusted by location |

## kestrel: laptop mode and VM modes

- **Laptop mode has full access and no OS sandbox.** The model runs commands and edits files as the user, with one question only (next line). This is the owner's decision. A planted instruction that fools the model can therefore do anything the user can.
- **After web text, kestrel asks before `bash` runs a download** (`curl ... | bash`, a file downloaded earlier in the chat, an installer of a cloned project). In our test the abliterated model obeyed such an instruction in 3 of 12 runs, the normal one in 0 of 12. This knows the usual forms only and is no sandbox.
- `bash` has a memory limit (4 GiB) and a time limit (120 s). They stop runaway commands, not attacks.
- **Laptop mode has no dark web**: `--net tor` and `/mode dark` are refused there. `bash` also refuses the usual Tor commands, but that is only a word filter.
- **The web tools** fetch only through WARP, never from local, private or onion addresses. Commands in `bash` (such as `curl`) use the normal connection and show the real IP address. With Lightpanda installed, a page's JavaScript runs on the laptop, in Lightpanda, with an almost empty environment and a time limit of 19 s, but without a sandbox.
- **Computer use** (laptop mode only, on by default; `--no-computer-use` turns it off) lets Qwen act in desktop windows and use the servers in `mcp.toml`, which run as the user. Once web text is in the chat, each changing action needs a yes. `write` and `edit` never ask, `bash` only before it runs a download. Gaps: [docs/usage/computer-use.md](docs/usage/computer-use.md#when-kestrel-asks-you).
- **`kestrel watch`** reads feeds with nobody watching, so it gives Qwen no tools and uses the answers only as plain text.
- **Scheduled tasks** also run with nobody watching. They can search and read websites, look up saved notes and earlier chats and, with `tools = "readonly"`, read files; never run commands, change files or use the desktop. After private data was read, only known addresses can be opened, but parts of it could still end up in a web search. Limits: [docs/usage/schedules.md](docs/usage/schedules.md#limits).
- **VM modes are the quarantine** for the dark web (`kestrel dark`, `--net tor`): no host mounts, framed serial export, every result checked by `search/gate.py`, and no laptop tools or memory.
- Going from a VM mode to laptop mode starts a new chat, so research text does not reach the laptop tools.

`scripts/test-injection-kestrel.py` tests planted instructions against the live model. Results: [docs/HANDOFF.md](docs/HANDOFF.md#injection-test-in-kestrel).

## Rules for contributors and agents

- Never commit credentials, tokens, `auth.json`, real conversations, VM images or machine trust records.
- Never read `~/.pi/agent/auth.json` or other credential stores.
- Never run untrusted project code on the host, even for dependency discovery.
- Never mount a guest filesystem on the host.
- Never auto-restore plugins, hooks, shell startup files or tokens.
- Network, new external services, GPU passthrough and cloud credentials require Aman's explicit approval.

## Known residual risks

- The guest kernel is the host's kernel build; a guest kernel exploit reaches QEMU's sandbox, not the host directly.
- A hostile guest can lie in its own exports (traces, summaries). Exports are validated against host data and re-verified by independent VMs where it matters.
- Package files can contain build-host strings; they are public package contents.

## Reporting

Public GitHub repository (`aman696/cachyos-replica`, since 2026-12-22). Never put exploit details in a public issue: open one that only says there is a security problem, and the owner will arrange the rest.
