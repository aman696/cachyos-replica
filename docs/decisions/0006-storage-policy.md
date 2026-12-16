# 0006 — Large artifacts on /mnt/shared/AI/vm, no silent fallback

**Context.** `/` and `/home` share a 70 GiB btrfs partition (32 GiB free on 2026-12-16). `/mnt/shared` is a 736 GiB NTFS partition (225 GiB free). An ntfs-3g update corrupts newly written *compressed* files.

**Decision.**
- Linux: source, git metadata, docs, small trust records.
- `/mnt/shared/AI/vm/` (uncompressed folders): images, layers (`cachy-layers/`, 30 GiB cap, allocated on demand), package archives, persistent workspaces, checkpoints, large benchmark artifacts.
- Tools check that `/mnt/shared` is a mounted NTFS volume and the target folder is not compressed; otherwise they stop. They never fall back to `/home`.
- Temporary build data uses bounded tmpfs.
- Layers referenced by any existing session are never garbage-collected.
- Disk usage per partition is reported after each milestone.

**Consequences.** Image builds stage in tmpfs, hash there, then copy to NTFS; the trust hash never depends on the Windows volume.
