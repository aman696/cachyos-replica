# Usage

For daily use you only need `kestrel`; `kestrel deep`, `kestrel dark`, `kestrel abl`, `kestrel gui`, `kestrel watch` and `kestrel schedule` are shortcuts. More: [kestrel gui](gui.md) (the chat in a browser page), [kestrel watch](watch.md) (news and releases digest), [scheduled tasks](schedules.md) (prompts that run by themselves, read-only), [/sure](sure.md) (a checked answer), [switching models](models.md), [skills and packs](skills.md) (instructions for special tasks, and your own notes), [learning](learn.md) (rules from failures, kept only if a test proves that they help), [computer use](computer-use.md) (on by default; `--no-computer-use` turns it off). The complete guide for the VMs is [`vm/USAGE.md`](../../vm/USAGE.md).

| Task | Command |
|---|---|
| Create from manifest | `bin/cachy create vm/examples/c-dev.toml` |
| Start / shell / stop | `bin/cachy start NAME`, `bin/cachy shell NAME` (Ctrl-] detaches), `bin/cachy stop NAME` |
| Run a command | `bin/cachy exec NAME -- make test` |
| Checkpoint / rollback | `bin/cachy checkpoint NAME`, `bin/cachy rollback NAME ID` |
| Import / export | `bin/cachy import NAME PATH…`, `bin/cachy export NAME PATH… --out DIR` |
| Inspect | `bin/cachy list`, `bin/cachy status NAME --measure`, `bin/cachy history NAME` |
| Remove | `bin/cachy destroy NAME` |

Example manifests: `vm/examples/`.

## Network, search and kestrel

| Task | Command / manifest key |
|---|---|
| Internet through WARP | `network = "internet"` (needs Cloudflare WARP in proxy mode on 127.0.0.1:40000) |
| Onion research through Tor | `network = "tor"` (needs the local Tor service) |
| Reach another session's service | `services = ["searxng"]` → `http://searxng.cachy/` inside the guest |
| Deep search | `cachy-research run NAME "question" [--net tor\|internet] [--profile plain\|short\|deep] [--driver script\|agent\|hybrid] [--extras on\|off] [--model ID]`, then `cachy-research show NAME` (or read `/mnt/shared/AI/vm/cachy-research-jobs/NAME/gate.md`), `cachy-research approve NAME`; old job files: `cachy-research prune --days 30 [--dry-run]` |
| SearXNG VM | `cachy-research searxng start\|stop\|status` |
| Daily use | `kestrel`, `kestrel deep`, `kestrel dark` (abliterated model, Tor VM), `kestrel abl` (abliterated model, laptop mode), `kestrel gui`, `kestrel watch`, `kestrel schedule`; options `--low-ram`, `--no-computer-use` (see `kestrel --help`) |

kestrel starts and stops Qwen by itself. For `cachy-research` by hand, start it first (`kestrel engine` or `kestrel engine --abliterated`) and stop it afterwards with `kestrel stop`.
