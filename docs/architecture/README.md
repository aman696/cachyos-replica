# Architecture

| Document | Scope |
|---|---|
| This page | How cachy 1.0 works |
| [m6-selective-replication.md](m6-selective-replication.md) | M6 proposal (approved 2026-12-16 with §11 defaults) |
| [m6.1-inventory.md](m6.1-inventory.md) | M6.1 design, acceptance criteria and results |
| [m6.2-discovery.md](m6.2-discovery.md) | M6.2 cachy-trace design, acceptance criteria and results |
| [m6.3-reconstruction.md](m6.3-reconstruction.md) | M6.3 reduced images, validation and convergence |
| [net-scope.md](net-scope.md) | Network modes (WARP, Tor), filter, service channel |
| [../HANDOFF.md](../HANDOFF.md) | Current overall picture, incl. deep search (engine docs in `search/`) |

## cachy 1.0 at a glance

```
host (aman, no root)                                  guest (KVM, offline)
──────────────────────────────────────────────        ──────────────────────────────────────
cachy CLI ── sup.sock ── supervisor                   static init (PID 1)
  manifest (TOML, strict)   │                           base disk  (ro ext4, trusted sha256)
  trust/base-images.json ───┤ verify before boot        work disk  → /workspace (rw)
                            │                           ro-<name>  → /opt/<name>
  systemd-run --user scope ─┤ MemoryMax, CPUQuota,      tmpfs overlay as root
                            │ TasksMax, swap 0          agent.sh: ctl / xfer / relay0 ports
  qemu -sandbox -nic none ──┘ -nodefaults               hvc0: interactive shell
     virtio-serial: ctl, xfer, relay0, console
host relay (optional) ◄──── relay0 ──── guest 127.0.0.1:8095 (Pi / agents)
  allowlist + schema checks + engine MCP gate
```

Key mechanisms:
- **Base images** are built from installed package files whose sha256 matches pacman's mtree (`m3/buildbase.py`), with generated `/etc` identity files; no scriptlets run.
- **Exports** use the framed protocol (`XFER v1` header, `FILE name size sha256`, base64, `ENDFILE`, `END n m`); refusals are explicit; writes use `O_NOFOLLOW` and atomic rename.
- **Checkpoints** freeze the workspace (fsfreeze), copy it sparsely, thaw; metadata carries sha256.
- **History** (agent conversations) is stored by the host outside the guest OS and restored at boot.

Decision records: [../decisions](../decisions/README.md).
