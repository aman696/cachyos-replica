# cachyos-replica

Disposable, task-specific CachyOS KVM guests for AI coding agents (Claude Code, Codex CLI, Pi with local Qwen).

The agent gets **root inside the guest** and nothing outside it: no personal files, credentials, devices, GPU or network card. Internet is opt-in and goes only through a host filter: `network = "internet"` exits via Cloudflare WARP, `network = "tor"` via Tor for onion research; public sites only, never your LAN or real IP ([ADR 0011](docs/decisions/0011-network-scope.md), [ADR 0012](docs/decisions/0012-tor-network-mode.md)). Approved work and conversations survive; the guest OS is thrown away.

**Deep search** (`cachy-research`): a scout VM with no execution power researches the web and onion sites, a host gate checks every note (word-for-word quotes), and a builder VM with no network gets only the approved notes. The engine is the private [deepscout](https://github.com/aman696/deepscout) repo, a submodule at `search/`.

Status (2026-12-21): **cachy 1.0.0** is the stable release (tag `v1.0.0`, frozen copy in `releases/cachy-1.0.0`). **1.1.0-dev** (`bin/cachy-dev`) adds network modes, services, deep search, **`kestrel`, the Rust agent TUI** (`tui/`: streaming answers, live thinking and research stages), and M6.1–M6.5 (inventory, discovery, reduced images, config policy and secret scanner, content-addressed layers with `cachy gc-layers`). Host tests: 16 suites; KVM regression: 11/11 groups (2026-12-20). Current state for agents: [docs/HANDOFF.md](docs/HANDOFF.md).

## What it does

| Piece | What |
|---|---|
| Guest | Host kernel booted directly by QEMU/KVM (q35, `-nic none`, `-nodefaults`, seccomp), static C init, read-only ext4 base built from pacman-verified files, tmpfs or disk overlay |
| Data in | Explicit import only. Credential-like paths (`.ssh`, `.env`, `auth.json`, …) are refused |
| Data out | Framed, hashed, size-capped export over virtio-serial. The host never mounts a guest filesystem |
| Model | Optional relay: guest `127.0.0.1:8095` → virtio-serial → host relay with allowlist, schema checks and a fail-closed engine MCP gate (Strata `--offline`; opt-in loopback-only `llama-server` with `CACHY_ALLOW_LLAMA_SERVER=1`) |
| Launcher | `cachy` CLI: create, start, stop, resume, shell, exec, checkpoint, rollback, import, export, list, status, history, destroy |
| Dev launcher | `cachy-dev` (1.1.0-dev): same commands plus `network = "none" \| "internet" \| "tor"`, `services = [...]`, `layers = [...]` and `gc-layers` |
| Search | `cachy-research run / show / approve / build / prune` (`--minicheck`, `--js-fallback`, `--tools native`, `--use-library`), `cachy-research searxng start\|stop\|status` |
| kestrel TUI | `kestrel [--start] [--abliterated] [--chat\|--auto] [--plain] [PROMPT]`: normal Qwen runs in **chat mode** as a full-access agent on the laptop (Qwen itself runs `bash`/`read`/`write`/`edit` in the current folder with no confirmation, and `search`/`open`/`find` on the host: our SearXNG on 127.0.0.1:8890 plus page fetches through WARP; no VM; install once with `scripts/install-searxng-host.sh`); `--abliterated` keeps auto mode (router, scout VM, dark web). Also: Rust TUI/CLI (`tui/`, ratatui, ~1.2 MB, ~4 MiB RSS) with `/proc` engine gate, Qwen router (`direct`/`web`/`dark`/`code`), word-by-word streaming, `✻ Thinking…` (ctrl-t shows it), per-stage lines (route → scout VM → gate → answer), markdown answers, Esc to stop. `cachy-ask` is a one-release shim |
| Help | `cachy-help [vm\|qwen\|net\|search\|test\|files]`: cheat sheet of every command |

## Quick start

Requirements and setup: [docs/installation](docs/installation/README.md). Full guide: [m5/USAGE.md](m5/USAGE.md).

```bash
bin/cachy --version                       # cachy 1.0.0 (frozen release)
bin/cachy create m5/examples/c-dev.toml
bin/cachy start c-dev && bin/cachy shell c-dev
bin/cachy stop c-dev
```

## Tests

```bash
make test        # host-only unit tests (no KVM, no images, no credentials) — also run in CI
make test-kvm    # local KVM regression suite (needs images on /mnt/shared, trust records and AC power)
make lint        # ruff (pyflakes) + shellcheck on the live code — also run in CI
```

See [CONTRIBUTING.md](CONTRIBUTING.md).

## Layout

| Path | Content |
|---|---|
| `mini/`, `results/` | First diskless KVM trial (original handoff bundle, patched launcher) |
| `m2/` | Export/restore across fresh VMs, strict export parser |
| `m3/` | Offline dev guest, base image builder, zlib build (`m3/zlib`) |
| `m4/` | Pi in the guest, model relay, engine MCP gate, benchmarks |
| `m5/` | `cachy` launcher (development copy of 1.0.0) |
| `m6/` | Selective environment replication (M6.1–M6.5 done) |
| `net/` | Network filter (WARP / Tor), guest proxy, service channel |
| `bin/`, `scripts/` | Launchers (`cachy`, `cachy-dev`, `cachy-research`, `cachy-help`); test runners |
| `releases/cachy-1.0.0/` | Frozen 1.0.0, read-only, `SHA256SUMS` |
| `research/` | Original research study and evidence (root `SHA256SUMS`) |
| `docs/` | Architecture, decisions, research notes, benchmarks, installation, usage; **[HANDOFF.md](docs/HANDOFF.md)** for the next agent |
| `search/` | Deep search engine: the private **deepscout** repo as a git submodule (`git submodule update --init`) |
| `RESULTS.md` | Milestone log with measured results |

Not in the repository (see `.gitignore`): `runs/` evidence (real agent conversations, serial logs, checkpoints), VM images and layers (on `/mnt/shared/AI/vm`), machine trust records (`trust/*.json`), caches.

## Security

Threat model and reporting: [SECURITY.md](SECURITY.md). Notes for AI coding sessions: [AGENTS.md](AGENTS.md).

## Repository

Hosted privately on GitHub: `https://github.com/aman696/cachyos-replica` (visibility **private**, confirmed 2026-12-16 with `gh repo view`). Do not make it public or add a license without the owner's decision.

CI: GitHub Actions `host-tests` runs `make test` and `make lint` on every push (no secrets, KVM or images). On the 2-core runner the cachy unit suites run under a 4-CPU fixture. The search tests are skipped there (CI cannot read the private deepscout submodule without a token); deepscout runs them in its own CI. Locally `make test` runs all 13 suites.

## License

None chosen yet. All rights reserved until the owner decides.
