# Contributing

## Workflow

1. Branch from `main`: `feature/<topic>`, `fix/…`, `docs/…`, `chore/…`.
2. Write the design and acceptance criteria first (`docs/architecture/` or `docs/decisions/`).
3. Implement; keep commits atomic.
4. Run `make check`, plus `make test-kvm` when guest, launcher or image code changed.
5. Update `CHANGELOG.md`, `RESULTS.md` and docs.
6. Audit the diff (`git diff --cached`; no secrets, personal data, images or `runs/`).
7. Merge to `main` only when the acceptance criteria pass. Tag releases only after the regression suite passes.
8. Search changes go to the **deepscout** repo first (its own tests and CI); then bump the submodule here:
   `git -C search fetch && git -C search checkout origin/main && git add search`.

## Commits

[Conventional Commits](https://www.conventionalcommits.org/): `feat(kestrel): …`, `fix(vm): …`, `docs: …`, `test: …`, `build: …`, `chore: …`. The body says why, and what was verified.

## Versions

Semantic Versioning. `main` carries the latest stable release plus merged, tested work. Development version is in `VERSION` (currently `1.1.0-dev`). Releases are git tags (`v1.0.0`) and never change; a fix produces a new version.

## Tests

| Command | Needs | Runs in CI |
|---|---|---|
| `make check` | everything that `make test` and `make lint` can use | no (CI runs the two) |
| `make test` | Python ≥ 3.11, Linux `/proc`; also `cargo`, `node` ≥ 22, `pdftotext` and `search/`, else their tests are skipped | yes |
| `make test-kvm` | KVM, QEMU 11, images in `/mnt/shared/AI/vm`, `trust/*.json`, AC power | no (local only) |
| `make lint` | `ruff` and `shellcheck` on PATH (here: `uv tool install ruff` and `uv tool install shellcheck-py`, no sudo) | yes |

`make test` shows what it skipped (`SKIP`) and warnings of tests that pass (`WARN`), and counts both in its last line. `make check` runs tests and lint and fails on either. One skip is known and allowed: a part of the self-test of `test-injection-kestrel.py` no longer builds.

Not in `make test`:

| Test | Needs |
|---|---|
| `vm/test_e2e.py` (in `make test-kvm`) | KVM, images |
| `scripts/test-net-vm.sh` | KVM, images, WARP or Tor |
| `scripts/test-tor-window.py` | KVM, the Tor image, Tor |
| `scripts/test-injection-kestrel.py` without `--dry` | the live model |
| 6 ignored tests in `tui/` | the desktop, the model or the internet; some only measure |

`make lint` checks pyflakes errors, shellcheck warnings and, when cargo has it, clippy for `tui/` (no style rules). It skips `search/`: deepscout lints itself.

New crates in `tui/` are allowed but should be few (rules in [AGENTS.md](AGENTS.md)); `cargo test --offline` and `cargo clippy --offline … -- -D warnings` must pass.

Host-only tests must not need KVM, images, the network, the real pacman database or credentials.

## Safety limits (unchanged, apply to every heavy run)

AC power only; `nice -n 10`; stop if MemAvailable < 1.5 GiB, commit/swap headroom < 2 GiB or free VRAM < 300 MiB; never retry a failed run size; stop only processes you started. Details: [AGENTS.md](AGENTS.md).

## Storage

Source, git and small trust records on Linux (`~/cachyos-replica`). Images, archives, persistent workspaces, checkpoints and large benchmark outputs under `/mnt/shared/AI/vm/`, in uncompressed NTFS folders. Never fall back to the Linux disk if `/mnt/shared` is missing.
