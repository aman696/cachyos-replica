# cachyos-replica

Disposable, task-specific CachyOS KVM guests for AI coding agents (Claude Code, Codex CLI, Pi with local Qwen).

The agent gets **root inside the guest** and nothing outside it: no personal files, credentials, devices, GPU or network card. Internet is opt-in (`network = "internet"`) and goes only through a host filter and Cloudflare WARP: public sites, never your LAN or real IP ([ADR 0011](docs/decisions/0011-network-scope.md)). Approved work and conversations survive; the guest OS is thrown away.

Status: **cachy 1.0.0** is the stable release (tag `v1.0.0`, frozen copy in `releases/cachy-1.0.0`). M6 (automatic selective environment replication) is in development as **1.1.0-dev**.

## What it does

| Piece | What |
|---|---|
| Guest | Host kernel booted directly by QEMU/KVM (q35, `-nic none`, `-nodefaults`, seccomp), static C init, read-only ext4 base built from pacman-verified files, tmpfs or disk overlay |
| Data in | Explicit import only. Credential-like paths (`.ssh`, `.env`, `auth.json`, …) are refused |
| Data out | Framed, hashed, size-capped export over virtio-serial. The host never mounts a guest filesystem |
| Model | Optional relay: guest `127.0.0.1:8095` → virtio-serial → host relay with allowlist, schema checks and a fail-closed engine MCP gate |
| Launcher | `cachy` CLI: create, start, stop, resume, shell, exec, checkpoint, rollback, import, export, list, status, history, destroy |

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
make test-kvm    # local KVM regression suite (needs images on /mnt/shared and trust records)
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
| `m6/` | Selective environment replication (in development) |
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

CI: GitHub Actions `host-tests` runs `make test` on every push (no secrets, KVM or images). On the 2-core private runner the cachy unit suites are skipped with a printed reason; they run locally.

## License

None chosen yet. All rights reserved until the owner decides.
