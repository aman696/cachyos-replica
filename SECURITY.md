# Security

## Threat model

The agent in the guest is assumed hostile: it knows it is virtualised and runs arbitrary code as guest root. The project code it works on is also untrusted. The design is judged by what the guest can **read, change, export and recover**.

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

Private GitHub repository (`aman696/cachyos-replica`). Report issues directly to the owner or as private issues there; never publish exploit details. Keep the repository private; publishing needs the owner's decision.
