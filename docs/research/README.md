# Research record

| Source | What |
|---|---|
| [`research/CachyOS-MicroVM-Study.md`](../../research/CachyOS-MicroVM-Study.md) | Original study: namespaces vs micro-VMs for agent isolation (checksums in `research/SHA256SUMS`) |
| [`research/Evidence.csv`](../../research/Evidence.csv) | Evidence index for the study |
| [`Claude-CachyOS-Handoff.md`](../../Claude-CachyOS-Handoff.md) | Handoff that started this repository (root `SHA256SUMS`) |
| [`RESULTS.md`](../../RESULTS.md) | Milestone log with every measured result |
| `final-regression-*/` | Regression summaries |
| `*/runs/` (local only, not in Git) | Raw evidence: serial logs, exports, checkpoints, real agent conversations |

## Failed approaches and what they taught

| Where | What failed | Lesson / fix |
|---|---|---|
| Diskless test | Kernel `quiet` hid early boot failures | Removed `quiet`; `loglevel=7` for debugging |
| M2 | Checkpoint publish could expose an incomplete export (Codex review) | M2.1: staging + fsync + atomic rename + `LATEST` swap; killed export refused |
| M3 | Package cache held only 40 archives | Build images from installed files verified against mtree, not from archives |
| M4.2-a | MCP check missed the daemonised engine | Walk all `/proc` descendants (ADR 0004) |
| M4.3 | Gate parser crashed on a blank `/proc/net/tcp` line, so every test "failed closed" for the wrong reason | Skip short lines; each negative test must fail for its own reason |
| M4.3 | Two relay tests passed only via the message-count limit | Added same-count variants |
| M4.3 | 119K relay run tripped the commit-headroom guard (1.7 < 2 GiB) | Not retried (rule); deferred |
| NET / S2 | Mozilla CA bundle missing in network VMs (copied only on another branch) | Moved back; Python TLS live check in the VM test |
| M6.6 | Planner forgot to write queries | Re-ask once, then keyword fallback (logged) |
| S5 | Curly apostrophes made true quotes fail the verbatim check | Typographic quotes, dashes and spaces normalised before matching |
| S6 | Bench script overwrote its results folder variable with the child's stdout | Renamed; run restarted |
| Search+ | trafilatura dropped the SecureDrop directory's list | Cleaned text used only if it keeps ≥ 30% of the page |
| M5 | Imports doubled their path; `hostname` absent in guest; login banner polluted `exec`; rows/cols swapped | Fixed before 1.0.0; covered by the E2E test |

## Known limitations and unresolved risks

- Guest kernel = host kernel package; kernel updates need a regression run.
- Discovery (M6) only sees exercised code paths; mitigated by closures, pins and untraced validation.
- 24 locally modified config files have no pristine copy offline.
- 20 foreign/AUR packages have no signature provenance (excluded).
