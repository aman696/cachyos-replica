# Usage

The complete user guide for cachy 1.0 is [`m5/USAGE.md`](../../m5/USAGE.md) (also frozen in `releases/cachy-1.0.0/m5/USAGE.md`).

| Task | Command |
|---|---|
| Create from manifest | `bin/cachy create m5/examples/c-dev.toml` |
| Start / shell / stop | `bin/cachy start NAME`, `bin/cachy shell NAME` (Ctrl-] detaches), `bin/cachy stop NAME` |
| Run a command | `bin/cachy exec NAME -- make test` |
| Checkpoint / rollback | `bin/cachy checkpoint NAME`, `bin/cachy rollback NAME ID` |
| Import / export | `bin/cachy import NAME PATH…`, `bin/cachy export NAME PATH… --out DIR` |
| Inspect | `bin/cachy list`, `bin/cachy status NAME --measure`, `bin/cachy history NAME` |
| Remove | `bin/cachy destroy NAME` |

Example manifests: `m5/examples/`.
