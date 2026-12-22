# Architecture

| Document | Scope |
|---|---|
| This page | How the VM launcher works |
| [net-scope.md](net-scope.md) | Network modes (WARP, Tor), filter, service channel |
| [../HANDOFF.md](../HANDOFF.md) | Current overall picture, incl. deep search (engine docs in `search/`) |

Historical, from M6 selective replication: [proposal](m6-selective-replication.md), [M6.1 inventory](m6.1-inventory.md), [M6.2 discovery](m6.2-discovery.md), [M6.3 reconstruction](m6.3-reconstruction.md). That code is no longer on this branch; it is in the tag `archive/pre-restructure-2026-12`.

Older pages use the old folder names: `m5/` is now `vm/`, and the relay and engine gate from `m4/` are in `vm/relay/`.

## The parts

| Path | Role |
|---|---|
| `tui/` | `kestrel`, the daily agent. Laptop mode runs directly on the host with full access; VM modes send research to the scout VM |
| `vm/cachy.py` | VM launcher and supervisor; `vm/init.c` and `vm/agent.sh` run in the guest |
| `vm/relay/` | Model relay (`relay.py` on the host, `relay_guest.py` in the guest) and engine check (`engine_gate.py`) |
| `net/` | Host network filter (WARP or Tor), guest proxy, service channel |
| `search/` | Deep search: scout, host gate (`gate.py`), builder |

## The VM launcher at a glance

```
host (aman, no root)                                  guest (KVM, no NIC)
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
- **Base images** are built from installed package files whose sha256 matches pacman's mtree (`m3/buildbase.py` in the archive tag, see [installation](../installation/README.md#building-images)), with generated `/etc` identity files; no scriptlets run.
- **Exports** use the framed protocol (`XFER v1` header, `FILE name size sha256`, base64, `ENDFILE`, `END n m`); refusals are explicit; writes use `O_NOFOLLOW` and atomic rename.
- **Checkpoints** freeze the workspace (fsfreeze), copy it sparsely, thaw; metadata carries sha256.
- **History** (agent conversations) is stored by the host outside the guest OS and restored at boot.

Decision records: [../decisions](../decisions/README.md).
