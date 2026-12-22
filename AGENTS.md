# Notes for AI coding sessions

Read this before changing anything. The owner (Aman) wants short, plain answers with numbers.
Current state, decisions and next steps: [docs/HANDOFF.md](docs/HANDOFF.md) (search engine: `search/HANDOFF.md`).

## Hard rules

- Do not install host packages, read private projects, change GPU bindings or connect accounts without Aman's explicit approval.
- Never run untrusted project code, package scriptlets or project-file parsers on the host. Discovery happens in offline guests.
- Never mount a guest filesystem on the host. Guest data leaves only through the framed export channel.
- Never read or copy `~/.pi/agent/auth.json` or any credential store. Never type tokens, passwords or API keys.
- Never auto-restore plugins, hooks, shell startup files or tokens into a guest.
- Guests have no network card. Internet only with `network = "internet"` (opt-in, approved 2026-12-18; Cloudflare WARP) or `network = "tor"` (onion research, ADR 0012), and only through `net/netproxy.py`: public addresses on ports 80/443, fail closed without verified WARP/Tor (ADR 0011). Never mix WARP and Tor in one session. Never add a direct path, a NIC, LAN access or a non-loopback upstream. Deny `strata_mcp`, remote fetches and admin routes in the relay.
- Ask before any download or new external service. Ask before accessing a real repository.
- GPU passthrough, cloud credentials and the 119K benchmark retry are deferred.
- Keep `~/.local/share/baloo`; never suggest deleting it.
- Stop only processes you started (by PID). Always stop the model engine after a run.

## Resource limits for heavy runs

- AC power only; run with `nice -n 10`.
- Stop if MemAvailable < 1.5 GiB, commit/swap headroom < 2 GiB, or free VRAM < 300 MiB.
- Never retry a failed run size. Ask Aman to close Zen before 512K+ context runs.
- No RAM, firmware, BIOS, power, fan or GPU-tool changes. No quality evals for stock quants.

## Storage

- `/mnt/shared` is NTFS (ntfs-3g). New files there only in **uncompressed** folders (an ntfs-3g update corrupts new compressed files). `/mnt/shared/AI/vm` is uncompressed.
- Large artifacts → `/mnt/shared/AI/vm/…`. M6 layers → `/mnt/shared/AI/vm/cachy-layers/` (30 GiB cap). If `/mnt/shared` is not mounted, fail; never fall back to `/home`.
- Trust records stay on btrfs `/home` in `trust/`.

## Repository

- `releases/cachy-*` are frozen and read-only. Never edit; make a new version.
- `runs/` directories are local evidence (real conversations); never commit them.
- Workflow, commit style and tests: [CONTRIBUTING.md](CONTRIBUTING.md). Architecture: [docs/architecture](docs/architecture/README.md).
- `make test` and `make lint` must stay green and CI-safe (no KVM, images, network, real pacman db or credentials).
- Keep `bin/cachy` (`m5/cachy.py`) working throughout development.
- The search engine is the private **deepscout** repo, a submodule at `search/`. `search/blocklist.txt` is Aman's to write: leave it empty.
