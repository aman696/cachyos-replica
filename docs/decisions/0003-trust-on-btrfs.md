# 0003 — Image trust records on btrfs /home, images on NTFS

**Context.** Images are large (0.3–1.4 GiB) and the Linux partition is small, so they live on the shared NTFS partition, which Windows can also write.

**Decision.** Every image's sha256 and size are recorded in `~/cachyos-replica/trust/*.json` (read-only files on btrfs), computed from the build copy before it is written to NTFS. Each boot re-hashes the image (≈ 0.9 s for 1.2 GiB) and refuses on mismatch.

**Consequences.** Tampering on the NTFS side is detected. Trust files are machine-specific and not committed; `trust/*.example.json` documents the format for tests.
