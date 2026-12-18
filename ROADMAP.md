# Roadmap

| Milestone | Content | Status |
|---|---|---|
| Diskless test | One KVM guest compiles a C program | Done |
| M2 / M2.1 | Export and restore across fresh VMs; publication fix | Done |
| M3 / M3.1 / M3.2 | Offline dev guest from verified packages; correctness; upstream zlib | Done |
| M4.1 / M4.2 / M4.3 | Pi in the guest; live Qwen via relay; hardening | Done (119K benchmark deferred) |
| M5 | `cachy` launcher — **release 1.0.0** | Done |
| M6.1 | Package inventory: ownership, graph, providers, eligibility, mtree verification, diff; boot-core split; fanotify/OverlayFS check | Done on `feature/m6.1-inventory` (1.1.0-dev) |
| M6.2 | `cachy-trace` discovery guest: tracer, missing-name detection, explained reports, benchmarks | Done |
| M6.3 | Reconstruction: reduced bootable images, tracer-free validation against golden outputs, ≤ 3 rounds | Done (13/13 pass, 2/2 explicit fails; ADR 0010) |
| M6.4 | Configuration policy and secret scanner | Planned |
| M6.5 | Content-addressed layers, incremental generation, `layers =` in cachy | Planned — target release 1.1.0 |
| M6.6 | Pilot on a real project | Needs Aman's choice of project |

## Deferred (needs Aman)
- 119K-token relay benchmark retry.
- GPU passthrough.
- Cloud agent credentials.
- Network access of any kind; foreign/AUR packages; dotfiles.

Design: [docs/architecture/m6-selective-replication.md](docs/architecture/m6-selective-replication.md).
