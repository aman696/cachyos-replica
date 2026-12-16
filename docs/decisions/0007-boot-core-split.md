# 0007: Split the 134-package base into a boot core and toolchain layers

**Context.** The M6 proposal called the M3 base (134 packages) "core", yet set the M6.3 target for zlib at "≤ 83 packages", the C toolchain closure. Those can't both hold. The base's roots were `filesystem bash coreutils gcc make git python pacman grep sed findutils diffutils tar gzip which`, so it already contains a C toolchain, git, pacman and Python.

**Measured (M6.1 inventory, 2026-12-16):**

| Set | Roots | Closure | Size | Beyond boot core |
|---|---|---|---|---|
| boot-core-min | filesystem bash coreutils util-linux gawk | 50 | 0.21 GiB | — |
| **boot-core** | + python | **55** | **0.30 GiB** | — |
| c | gcc make | 85 | 0.56 GiB | 39 (0.39 GiB) |
| c-full | c + binutils pkgconf grep sed findutils diffutils tar gzip which | 93 | 0.57 GiB | 47 |
| python-dev | python python-pip python-setuptools | 53 | 0.26 GiB | 16 |
| node | nodejs npm | 54 | 0.30 GiB | 22 |
| git | git | 73 | 0.32 GiB | 26 |
| pacman | pacman | 109 | 0.49 GiB | 57 |

The legacy 134 breaks down as 55 boot core + 37 C toolchain + 42 others, mostly from git (perl, gnupg) and pacman (systemd, gpgme, libarchive, cryptsetup).

**Decision.**
- **boot core** = closure of `filesystem bash coreutils util-linux gawk python`, 55 packages. This is exactly what the cachy guest runtime needs: init plus `agent.sh` (bash, coreutils, util-linux for setsid/fsfreeze/fstrim, awk) and `xfer.py`/`relay_guest.py` (python).
- Toolchains are separate layers: `c`, `python-dev`, `node`, and `git` and `pacman` when a project needs them. Each package lives in exactly one layer.
- M6.3 acceptance changes from "≤ 83" to: **the zlib minimal image ≤ |boot core ∪ C closure| = 94 packages, which is below the legacy 134**. Recomputed when the host changes.
- The M3/M5 base images stay as they are. cachy 1.0 keeps using them.

**Consequences.** A pure-C project's image is about 0.69 GiB, not 1.24 GiB. Python is in the core only because of the cachy agent; rewriting `xfer.py` and `relay_guest.py` in C would shrink the core to 50 packages and 0.21 GiB. That's a later option, not planned yet.
