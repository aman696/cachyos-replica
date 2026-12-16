# Installation

## Host requirements (as tested)

| Item | Tested value |
|---|---|
| OS / kernel | CachyOS, `linux-cachyos` 7.3.8 (`/boot/vmlinuz-linux-cachyos`, matching `overlay.ko.zst`) |
| QEMU | `qemu-base` 11.1.4, user access to `/dev/kvm` |
| Python | 3.14 (≥ 3.11 for `tomllib`) |
| Tools | `gcc` (static init), `e2fsprogs` (`mkfs.ext4 -d`), `cpio`/`gzip` optional, systemd user session |
| Storage | `/mnt/shared` NTFS mounted with `nocompression`; `/mnt/shared/AI/vm` uncompressed |

No root is needed after QEMU is installed. Nothing else is installed on the host.

## Setup

```bash
git clone https://github.com/aman696/cachyos-replica.git ~/cachyos-replica   # private; needs gh auth
cd ~/cachyos-replica
make test                                         # host-only checks
m3/make-fixture.sh                                # recreate m3/fixture.git (hash-pinned)
```

Base images are built locally from installed, mtree-verified packages (see `m3/buildbase.py`, `m4/buildpi.py`) into `/mnt/shared/AI/vm/cachy-m3/`. Their sha256 records go into `trust/base-images.json` (format: `trust/base-images.example.json`); make the file read-only.

Then follow [../usage](../usage/README.md).
