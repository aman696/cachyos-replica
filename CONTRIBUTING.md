# Contributing

## Workflow (per milestone)

1. Branch from `main`: `feature/<milestone>-<topic>` (e.g. `feature/m6.1-inventory`), `fix/…`, `docs/…`, `chore/…`.
2. Write the design and acceptance criteria first (`docs/architecture/` or `docs/decisions/`).
3. Implement; keep commits atomic.
4. Run `make test` and `make lint`, plus `make test-kvm` when guest, launcher or image code changed.
5. Update `CHANGELOG.md`, `RESULTS.md` and docs.
6. Audit the diff (`git diff --cached`; no secrets, personal data, images or `runs/`).
7. Merge to `main` only when the acceptance criteria pass. Tag releases only after the regression suite passes.
8. Search changes go to the **deepscout** repo first (its own tests and CI); then bump the submodule here:
   `git -C search fetch && git -C search checkout origin/main && git add search`.

## Commits

[Conventional Commits](https://www.conventionalcommits.org/): `feat(m6): …`, `fix(m5): …`, `docs: …`, `test: …`, `build: …`, `chore: …`. The body says why, and what was verified.

## Versions

Semantic Versioning. `main` carries the latest stable release plus merged, tested work. Development version is in `VERSION` (currently `1.1.0-dev`). Frozen releases in `releases/` are never modified; a fix produces a new version.

## Tests

| Command | Needs | Runs in CI |
|---|---|---|
| `make test` | Python ≥ 3.11, Linux `/proc` | yes |
| `make test-kvm` | KVM, QEMU 11, images in `/mnt/shared/AI/vm`, `trust/*.json`, AC power | no (local only) |
| `make lint` | `ruff` and `shellcheck` on PATH (here: `uv tool install ruff` and `uv tool install shellcheck-py`, no sudo) | yes |

`make lint` checks pyflakes errors and shellcheck warnings only (no style rules). It skips the milestone records (`m2/`, `m3/`, `mini/`, `m4/*.sh`), `releases/`, `search/` (deepscout lints itself) and the discovery fixtures in `m6/workloads/`.

Host-only tests must not need KVM, images, the network, the real pacman database or credentials. Tests that read the real pacman database are separate and skip when it is absent.

## Safety limits (unchanged, apply to every heavy run)

AC power only; `nice -n 10`; stop if MemAvailable < 1.5 GiB, commit/swap headroom < 2 GiB or free VRAM < 300 MiB; never retry a failed run size; stop only processes you started. Details: [AGENTS.md](AGENTS.md).

## Storage

Source, git and small trust records on Linux (`~/cachyos-replica`). Images, layers, archives, persistent workspaces, checkpoints and large benchmark outputs under `/mnt/shared/AI/vm/`, in uncompressed NTFS folders. Never fall back to the Linux disk if `/mnt/shared` is missing.
