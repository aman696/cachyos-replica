# m6: selective environment replication (in development, 1.1.0-dev)

| File | Purpose |
|---|---|
| `inventory.py` | M6.1 package inventory: ownership, graph, providers, eligibility, mtree verification, diff (library + CLI) |
| `tests/test_inventory.py` | Host-only unit tests on a synthetic pacman db (run by `make test`, CI-safe) |
| `host_check.py` | M6.1 acceptance + benchmarks on the real pacman db (local only; read-only) |
| `probe/` | fanotify-over-OverlayFS probe, run **inside a cachy guest only** |

```bash
python3 -I -B m6/inventory.py build                 # index -> /mnt/shared/AI/vm/cachy-index/inventory.sqlite
python3 -I -B m6/inventory.py owner /usr/bin/gcc
python3 -I -B m6/inventory.py closure gcc make
python3 -I -B m6/inventory.py which zlib.h
python3 -I -B m6/inventory.py stats
nice -n 10 python3 -I -B m6/host_check.py m6/runs/m6.1-X   # acceptance (AC power)
```

Probe build: `gcc -static -O2 -Wall -Wextra -o fanotify_probe m6/probe/fanotify_probe.c`; import it with `run.sh` and `workload.sh` into a cachy session and run `bash run.sh` there.

Design: `docs/architecture/m6.1-inventory.md`; decisions 0007, 0008.
