# Installation

## Host requirements (as tested)

| Item | Tested value |
|---|---|
| OS / kernel | CachyOS, `linux-cachyos` 7.3.8 (`/boot/vmlinuz-linux-cachyos`, matching `overlay.ko.zst`) |
| QEMU | `qemu-base` 11.1.4, user access to `/dev/kvm` |
| Python | 3.14 (≥ 3.11 for `tomllib`) |
| Tools | `gcc` (static init), `e2fsprogs` (`mkfs.ext4 -d`), `cpio`/`gzip` optional, systemd user session |
| Lint (optional) | `ruff` 0.17 and `shellcheck` 0.12 for `make lint` (installed with `uv tool install ruff` and `uv tool install shellcheck-py`; pacman's shellcheck pulls ~300 MB of Haskell libraries) |
| Storage | `/mnt/shared` NTFS mounted with `nocompression`; `/mnt/shared/AI/vm` uncompressed |

No root is needed after QEMU is installed.

Optional, only for the 1.1.0-dev network modes and deep search (installed by Aman, 2026-12-18/19):

| Item | Used by |
|---|---|
| `cloudflare-warp-bin`, WARP in proxy mode (SOCKS 127.0.0.1:40000) | `network = "internet"`, the SearXNG VM |
| Tor service (SOCKS 127.0.0.1:9050) | `network = "tor"` |
| Search extras in `/mnt/shared/AI/vm/deepscout-deps` (hashes in `search/deps/deps.lock`) | page cleaner + reranker (`--extras off` works without) |
| Local Qwen on 127.0.0.1:8095 | the model relay and all search runs |

## Setup

```bash
git clone https://github.com/aman696/cachyos-replica.git ~/cachyos-replica   # private; needs gh auth
cd ~/cachyos-replica
git submodule update --init                       # search/ = private deepscout repo
make test                                         # host-only checks
m3/make-fixture.sh                                # recreate m3/fixture.git (hash-pinned)
```

Base images are built locally from installed, mtree-verified packages (see `m3/buildbase.py`, `m4/buildpi.py`) into `/mnt/shared/AI/vm/cachy-m3/`. Their sha256 records go into `trust/base-images.json` (format: `trust/base-images.example.json`); make the file read-only.

Then follow [../usage](../usage/README.md).
