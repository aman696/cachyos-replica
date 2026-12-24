# Installation

## Host requirements (as tested)

| Item | Tested value |
|---|---|
| OS / kernel | CachyOS, `linux-cachyos` 7.3.8 (`/boot/vmlinuz-linux-cachyos`, matching `overlay.ko.zst`) |
| QEMU | `qemu-base` 11.1.4, user access to `/dev/kvm` |
| Python | 3.14 (≥ 3.11 for `tomllib`) |
| Tools | `gcc` (static init), `e2fsprogs` (`mkfs.ext4 -d`), `cpio`/`gzip` optional, systemd user session |
| Rust | `cargo`, to build kestrel; also `alsa-lib` with its headers (Debian, Ubuntu: `libasound2-dev`), for `/voice` |
| Tests (optional) | `node` 22 or newer and `pdftotext` for all of `make check` |
| Lint (optional) | `ruff` 0.17 and `shellcheck` 0.12 for `make lint` (installed with `uv tool install ruff` and `uv tool install shellcheck-py`; pacman's shellcheck pulls ~300 MB of Haskell libraries) |
| Storage | `/mnt/shared` NTFS mounted with `nocompression`; `/mnt/shared/AI/vm` uncompressed |

No root is needed after QEMU is installed.

Optional, only for the network modes, deep search and kestrel (installed by Aman, 2026-12-18/19):

| Item | Used by |
|---|---|
| `cloudflare-warp-bin`, WARP in proxy mode (SOCKS 127.0.0.1:40000) | `network = "internet"`, the SearXNG VM |
| Tor service (SOCKS 127.0.0.1:9050) | `network = "tor"` |
| Search extras in `/mnt/shared/AI/vm/deepscout-deps` (hashes in `search/deps/deps.lock`) | page cleaner + reranker (`--extras off` works without) |
| Local Qwen on 127.0.0.1:8095 | the model relay and all search runs |

## Setup

```bash
git clone https://github.com/aman696/cachyos-replica.git ~/cachyos-replica
cd ~/cachyos-replica
git submodule update --init                                 # search/ = the deepscout repo
cargo build --release --manifest-path tui/Cargo.toml        # kestrel; the first build downloads its crates
make test                                                   # host-only checks
```

Web search in kestrel's laptop mode needs SearXNG on the host, once: `scripts/install-searxng-host.sh` (downloads from GitHub and PyPI).

## Building images

cachy boots trusted images from `/mnt/shared/AI/vm/cachy-m3/`. On Aman's laptop they already exist, so skip this. The builders are not on this branch. They are in the tag `archive/pre-restructure-2026-12`:

```bash
cd ~/cachyos-replica
git worktree add ../cachy-archive archive/pre-restructure-2026-12
```

| Script (in `../cachy-archive`) | Builds |
|---|---|
| `m3/buildbase.py OUTDIR PKG...` | A base image from installed pacman packages. Only files that match the package's sha256 go in. Nothing is downloaded |

`OUTDIR` must not exist yet. Its name is the image name, and base images must start with `base-`. Example with the packages of `base-20261216`:

```bash
cp trust/base-images.json ../cachy-archive/trust/           # skip if you have no records yet
cd ../cachy-archive
nice -n 10 python3 -I -B m3/buildbase.py /mnt/shared/AI/vm/cachy-m3/base-YYYYMMDD \
  bash coreutils gcc make git python pacman grep sed findutils diffutils tar gzip which filesystem
```

The builder writes the hash to `trust/base-images.json` **inside the archive worktree**. cachy reads the one in `~/cachyos-replica/trust/`, so check the new record and copy it back:

```bash
install -m 444 trust/base-images.json ~/cachyos-replica/trust/base-images.json
```

When you are done: `git -C ~/cachyos-replica worktree remove ../cachy-archive` (it refuses if files changed there; look first). Record format: [`trust/base-images.example.json`](../../trust/base-images.example.json).

Then follow [../usage](../usage/README.md).
