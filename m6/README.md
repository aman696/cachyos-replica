# m6: selective environment replication (in development, 1.1.0-dev)

| File | Purpose |
|---|---|
| `inventory.py` | M6.1 package inventory (ownership, graph, eligibility, mtree, diff, integrity record, symlink resolution, missing-name candidates) |
| `discover.py` | M6.2 host side: stage workload, run a fresh discovery VM via frozen cachy 1.0, parse exports as untrusted data, `report.json` |
| `trace/` | **Guest-only** toolkit: `cachy-trace.c` (fanotify tracer), `trace-run.sh`, `hooks.sh`, `recognize.py` |
| `workloads/` | Discovery workloads with hand-written expectations (`workload.json`) |
| `reconstruct.py` | M6.3: plan (reasons for every package and rejection), deterministic image build into the layer store, tracer-free validation, ≤ 3-round convergence |
| `bench_m63.py` | M6.3 benchmark: 15 chains, full-image reference, cold/warm boots, memory, success rates; `--analyze` |
| `bench_m62.py` | M6.2 benchmark (overhead, coverage, repeatability, held-out, missing, overflow); `--analyze` re-scores saved `raw.json` |
| `host_check.py` | M6.1 acceptance on the real pacman db |
| `tests/` | Host-only unit tests (run by `make test`, CI-safe) |
| `probe/` | M6.1 fanotify-over-OverlayFS probe (guest only) |

```bash
python3 -I -B m6/inventory.py build                       # index + trust record
nice -n 10 python3 -I -B m6/discover.py run zlib          # one discovery VM -> m6/runs/discover-zlib-*/report.json
nice -n 10 python3 -I -B m6/bench_m62.py m6/runs/m6.2-X   # full benchmark (AC power, ~5 min, 4 VMs)
```

Design: `docs/architecture/m6.1-inventory.md`, `docs/architecture/m6.2-discovery.md`, `docs/architecture/m6.3-reconstruction.md`; ADRs 0007–0010. M6.4 config policy + secret scanner (`policy.py`) and M6.5 content-addressed layers (`layers.py`, `cachy-dev gc-layers`) are done; tests in `tests/test_m64_m65.py`.
