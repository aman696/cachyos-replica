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
- `m6/host_check.py` (acceptance on the real pacman db) and `m6/tests/test_inventory.py` (59 host-only tests).
- fanotify-over-OverlayFS probe (`m6/probe/`), run inside a cachy guest.
- ADR 0007 (boot core of 55 packages vs. legacy 134) and ADR 0008 (lower-filesystem fanotify mark).

### Changed
- M6.3 acceptance: zlib minimal image ≤ boot core ∪ C closure (94 packages today) instead of ≤ 83.

### Fixed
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
