# 0002 — Framed export channel; never mount guest filesystems

**Context.** Mounting a guest disk on the host exposes the host kernel's filesystem code to attacker-controlled images and makes partial writes look valid.

**Decision.** Guest data leaves only through a serial/virtio-serial stream: header with a per-VM session nonce, `FILE name size sha256`, base64 lines, `ENDFILE`, `END n`. The host parser is strict (allowlisted names, caps, exact counts, no data after END). Publication is atomic (staging, fsync, rename, `LATEST` swap). Any error rejects the whole export.

**Consequences.** Killed or truncated exports are refused (M2.1 case C). Exporting from a stopped session needs a helper VM. Throughput is limited (64 MiB/file, 256 MiB per export in cachy 1.0).

**Failed approach.** M2's first publisher could leave `LATEST` pointing at an incomplete checkpoint; fixed in M2.1 after the Codex review.
