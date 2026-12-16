# 0008: Trace discovery with a fanotify filesystem mark on each read-only lower layer

**Context.** M6.2 plans to record which package files a build touches by watching the guest's read-only lower filesystem. Overlayfs opens lower files internally (backing files), so it wasn't certain that a mark on the lower filesystem sees accesses made through the overlay, or what paths it reports.

**Experiment (2026-12-16; `m6/probe/`, evidence in `m6/runs/m6.1-fanotify`, not in Git).**
- **Setup:** a cachy 1.0 guest (2 CPU, 2 GiB, base-20261216, kernel 7.3.8). A static probe built from our own source opened three fanotify groups (FAN_OPEN, FAN_OPEN_EXEC, FAN_ACCESS):
  - g1: FAN_MARK_FILESYSTEM on a second read-only mount of the base disk (same ext4 superblock as the overlay's lower layer)
  - g2: FAN_MARK_FILESYSTEM on the overlay
  - g3: FAN_MARK_MOUNT on the overlay root
- **Workload:** 15 known accesses.

| Case | g1 lower fs | g2 overlay fs | g3 overlay mount |
|---|---|---|---|
| cat read, exec, gcc (header, cc1, as, ld, libc), Python import, mmap, shebang interpreter | seen | seen | seen |
| dlopen `libz.so.1` | seen as resolved target `libz.so.1.3.1.zlib-ng` | same | same |
| stat only, O_PATH, missing file | not seen (expected) | not seen | not seen |
| copy-up then read | open of the lower copy only | open + read of the upper copy | same as g2 |
| Totals | 1007 events, 151 paths, 0 overflow | 883 / 151 / 0 | 830 / 151 / 0 |

- **Paths:** all three groups reported identical path sets, in overlay terms (`/usr/...`), not lower-mount terms.
- **Host check:** the host resolved the 151 paths with the M6.1 index: 23 packages accepted, 2 refused by policy (`/etc/passwd`, `/etc/group`, which are generated), 0 unknown. The closure was 83 packages.

**Decision.**
- `cachy-trace` uses **FAN_MARK_FILESYSTEM on each read-only lower layer's superblock**, one mark per layer once layers are stacked. Reasons:
  - It sees overlay accesses.
  - It reports usable paths.
  - It never reports the workspace, the tmpfs upper or `/tmp`.
- Missing files and commands are found by the planned `command_not_found_handle` hook and error recognisers. stat-only and O_PATH accesses are a known gap; closures and untraced validation cover it.
- The host maps resolved paths through the index: the owner of the target, plus the closure.

**Consequences.**
- Copy-up hides later reads from the lower mark; a copied-up file is still attributed to its package by the first open.
- The tracer needs CAP_SYS_ADMIN in the guest, which guest root has. It never runs on the host.
