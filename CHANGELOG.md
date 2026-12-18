# Changelog

All notable changes are recorded here. Format: [Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Versioning: [Semantic Versioning](https://semver.org/).

Released versions are never edited after tagging; corrections go in a later entry.

## [Unreleased] — target 1.1.0

### Added
- Git repository, `.gitignore`, project documentation (`README`, `ROADMAP`, `CONTRIBUTING`, `SECURITY`, `AGENTS`, `docs/`).
- `m3/make-fixture.sh`: rebuilds the nested fixture repository reproducibly (hash pinned in `m3/PIN`).
- `make test` (host-only) and `make test-kvm` (local KVM regression); CI workflow for host-only tests.
- `trust/base-images.example.json` for tests that need a trust file but no images.
- M6.1 package inventory (`m6/inventory.py`): ownership index, dependency graph with versioned dependencies, virtual
  providers and optional edges, pacman-compatible `vercmp`, package and path eligibility, discovery-suggestion filter,
  mtree verification, incremental updates and inventory diff with stale-layer detection.
- `m6/host_check.py` (acceptance on the real pacman db) and `m6/tests/test_inventory.py` (70 host-only tests).
- fanotify-over-OverlayFS probe (`m6/probe/`), run inside a cachy guest.
- ADR 0007 (boot core of 55 packages vs. legacy 134) and ADR 0008 (lower-filesystem fanotify mark).
- Inventory integrity record: the index is hashed in tmpfs before publishing and the sha256 is kept in `trust/inventory.json` (read-only, Linux filesystem). `Inventory.load` and incremental builds verify it from one in-memory read; a mismatch refuses use or forces a full rebuild.
- Private GitHub remote `aman696/cachyos-replica`; README, installation and security docs updated.

- M6.2 discovery: `m6/trace/cachy-trace.c` (guest-only fanotify tracer with overflow invalidation), guest toolkit
  (`trace-run.sh`, missing-command hook, recognisers), `m6/discover.py` (strict parsing of guest exports, explained
  `report.json`), `m6/bench_m62.py`, 9 workloads with expectations, 56 new host-only tests, ADR 0009.
- Inventory: offline symlink resolution, reverse symlink lookup and missing-name candidates.
- Network scope (ADR 0011): manifest key `network = "none" | "internet"` in the dev launcher (`bin/cachy-dev`).
  Internet mode keeps `-nic none` and adds a framed virtio channel to a host filter (`net/`) that allows only public
  addresses on ports 80/443, resolves names over DoH through Cloudflare WARP, dials only WARP's loopback SOCKS port,
  and refuses to start or resets connections when WARP is not verified. 99 host-only tests (`net/test_net.py`).

### Changed
- M6.3 acceptance: zlib minimal image ≤ boot core ∪ C closure (94 packages today) instead of ≤ 83.
- Ambiguity is never resolved by picking the first candidate: a path with several owners, or a dependency with several
  providers, is accepted only through other evidence (`selected`) or an explicit `prefer`; otherwise it is refused and reported.

### Fixed
- CI: cachy unit suites need ≥ 3 cores and are skipped with a reason on the 2-core runner.
- `bin/cachy-1.0` symlink pointed at a missing path.
- `bin/cachy` no longer hard-codes the checkout path.

## [1.0.0] — 2026-12-16

First working release of the `cachy` launcher (milestone M5). Frozen in `releases/cachy-1.0.0`; see its `RELEASE-NOTES.md`.

### Added
- `cachy` CLI: create, start, stop, resume, shell, exec, checkpoint, rollback, import, export, list, status, history, destroy.
- TOML project manifests with CPU, RAM, storage and overlay limits; explicit imports with credential refusals.
- Persistent workspace disk; live checkpoints (fsfreeze); conversation history stored outside the guest OS.
- Model relay with engine MCP gate (M4.3); independent verifier VM before publishing Pi-generated code.

### Known limitations
- No live import into a running session; one interactive terminal per session.
- Guest kernel is taken from the host; a kernel update needs a re-test.
- 119K-token relay benchmark incomplete: stopped by the commit-headroom guard (deferred).
