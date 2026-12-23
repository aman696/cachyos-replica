# cachy: disposable CachyOS sessions for agents

`cachy` runs each project in its own KVM virtual machine.

- **Reset at every stop:** the operating system. Anything an agent installs or breaks is gone after the next stop.
- **Kept:** the project workspace, the files you chose to import, checkpoints, and the conversation history.

The VM never has a network card, a GPU, your home folder or any shared folder. Internet is off unless you turn it on, and then only through a filter on the host. Model access, if you turn it on, goes only through a restricted relay to a local Qwen engine that has been verified to run offline.

## Setup

Requirements, all already present on this machine:
- QEMU 11 with KVM
- the trusted images in `/mnt/shared/AI/vm/cachy-m3`
- their hash records in `~/cachyos-replica/trust/base-images.json`

To build new images, see [docs/installation](../docs/installation/README.md#building-images).

Run it as `~/cachyos-replica/bin/cachy`. Optionally, add it to your PATH in fish:

```fish
fish_add_path ~/cachyos-replica/bin
```

## Quick start

```fish
cp ~/cachyos-replica/vm/examples/c-dev.toml ~/myproj.toml   # edit name, limits, imports
cachy create ~/myproj.toml
cachy start c-dev --attach        # boots in ~2 s and opens a terminal; Ctrl-] detaches
cachy stop c-dev
```

## Manifest (one per project)

```toml
name = "c-dev"                  # a-z, 0-9, '-'; up to 24 characters
base = "base-20261216"          # a trusted base image (see trust/base-images.json)
disks = []                      # extra trusted read-only images, e.g. ["pi-0.73.1"] → /opt/pi-0.73.1
cpus = 2                        # 1 .. host cores - 1
memory = "1536M"                # 256M .. half of host RAM
storage = "4G"                  # persistent /workspace, hard limit (64M .. 64G)
os_overlay = "1024M"            # room for OS changes; discarded at every stop
model = false                   # true = Qwen via the relay (needs a pi-* disk)
setup = ["git config --global init.defaultBranch main"]   # runs at every start (the OS is fresh each time)

[import]                        # copied once at the next start; never shared live
files = ["~/projects/myproj/src", "~/projects/myproj/Makefile"]
to = "/workspace/import"

[env]
EDITOR = "nano"
```

Limits apply in two places:
- **Inside the guest:** CPU count, RAM, workspace disk size, OS overlay size.
- **On the host:** a systemd user scope sets MemoryMax (RAM + 768 MiB), turns swap off, sets CPUQuota (cpus × 100%) and TasksMax, and QEMU runs with its seccomp sandbox.

## Commands

| Command | What it does |
|---|---|
| `cachy create FILE.toml` | Check the manifest, create the workspace disk, stage any imports |
| `cachy start NAME [--attach]` | Boot (checks image hashes first). `--attach` opens the terminal |
| `cachy shell NAME` | Interactive terminal. **Ctrl-]** detaches; the session keeps running |
| `cachy resume NAME` | Start if stopped, then open the terminal |
| `cachy exec NAME -- CMD` | Run a command in `/workspace` and print its output and exit code |
| `cachy stop NAME [--force]` | Clean stop: saves the conversation history and unmounts the workspace. `--force` kills it instead (history since the last stop or checkpoint is lost); it refuses if the saved PID is no longer this session's QEMU |
| `cachy checkpoint NAME [-m LABEL]` | Save the workspace and history. Works while running (pauses writes for ~1–2 s) |
| `cachy rollback NAME ID [--history]` | Restore a checkpoint; the session must be stopped. The current state is saved as a new checkpoint first. History is kept unless you pass `--history` |
| `cachy import NAME PATH... [--to DIR]` | Stage host files or folders you choose; applied at the next start |
| `cachy export NAME PATH... --out DIR [--force]` | Copy workspace files out. Works when stopped too, through a read-only helper VM |
| `cachy list` | All sessions with state, limits, checkpoints, conversations and disk use |
| `cachy status NAME [--measure 60] [--json]` | State, storage, idle CPU and RAM |
| `cachy history NAME [--transcript]` | The host copy of the conversation history |
| `cachy destroy NAME [--yes] [--force]` | Delete the session. Asks you to type the name unless you pass `--yes` |

## What persists where

| Item | Location | Survives stop | Rolled back by `rollback` |
|---|---|---|---|
| OS changes (packages, /etc, …) | tmpfs layer in the guest | no | n/a |
| `/workspace` | `SESSION/workspace.img` (ext4, sparse) | yes | yes |
| Conversation history | `SESSION/history/` on the host | yes | only with `--history` |
| Checkpoints | `SESSION/checkpoints/NNNN/` | yes | n/a |

Sessions are stored in `/mnt/shared/AI/vm/cachy-sessions` (an uncompressed NTFS folder). Set `CACHY_HOME` to use another folder. Runtime sockets live in `/run/user/1000/cachy`.

## Imports and exports

**Imports** are copies of paths you name, made once.

- **Refused:** symlinks, device files, and anything that looks like credentials or system state:
  - `~/.ssh`, `~/.gnupg`, `~/.aws`, `~/.config/gh`, `~/.netrc`
  - `.env`, `*.key`, `*.pem`, `id_*`
  - Pi `auth.json`, `~/.claude`, `~/.codex`
  - browser profiles, keyrings
  - `/proc`, `/sys`, `/etc/shadow`
- **Limits:** 64 MiB per file, 128 MiB per start, 2000 files.
- **Check:** the guest verifies each file's sha256.

**Exports** go only to the folder you pick. Paths outside `/workspace` and symlinks are refused in the guest and checked again on the host. The host never follows a symlink and never overwrites a file without `--force`.

## Agents and the model

```fish
qwen --no-web                                   # start Strata WITHOUT web fetch/MCP
cachy create ~/cachyos-replica/vm/examples/pi-agent.toml
cachy start pi-agent --attach
# inside:  pi-agent            (new conversation)
#          pi-agent -c         (continue the last conversation, even after stop/start or a workspace rollback)
```

Before forwarding each request, the relay re-checks the engine on port 8095. It must be a Strata server with `--offline`, no MCP configuration, variables or processes, and listening only on loopback. Otherwise the guest gets HTTP 503.

**Plain `qwen` enables web fetch through MCP, so the relay refuses it. Use `qwen --no-web`.**

The relay also refuses:
- other models and admin routes
- MCP fields
- non-text content
- tools other than read, bash, edit and write
- malformed tool schemas

It caps `max_tokens` at 32768.

## Costs (measured 2026-12-16)

- **Boot:** about 2 s, half of which is the full sha256 check of the base image.
- **Idle:** QEMU 1.3–2.0% of one CPU, PSS ≈ 222 MiB (1 GiB guest), ≈ 546 MiB with Pi.
- **Supervisor:** about 32 MiB RAM.
- **Storage:** a new 1 GiB workspace takes about 17 MiB on disk; a checkpoint about 1–2 MiB; history about 8 KiB per conversation.

## Not supported

- GPU passthrough and cloud credentials (deferred)
- live import into a running session (stop and start instead)
- more than one terminal attached at a time
- automatic environment replication and layer disks (M6; the code is in the tag `archive/pre-restructure-2026-12`)

## Troubleshooting

- `failed to start`: see `/run/user/1000/cachy/NAME/supervisor.log` and the console log in `SESSION/logs/`.
- `relay: model engine failed verification`: the engine is missing, or was started with web/MCP. Start it with `qwen --no-web`.
- A stuck session: `cachy stop NAME --force`.

## Internet access (`network = "internet"`)

The default is `network = "none"`. With `network = "internet"` in the manifest, `bin/cachy` gives the guest an HTTP(S) proxy:
- The guest has no network card; the proxy's only exit is a filter on the host.
- The filter allows public sites on ports 80 and 443 only. It never allows your LAN, router, laptop or Tailscale addresses.
- Every connection goes through Cloudflare WARP, so sites see a Cloudflare IP instead of yours.
- If WARP is off, the session refuses to start. If WARP drops while running, all connections stop until it is back. Your real connection is never used directly.

One-time WARP setup (you run these; WARP is an AUR package):

    paru -S cloudflare-warp-bin            # or yay -S
    sudo systemctl enable --now warp-svc
    warp-cli registration new              # accept the terms; no account needed
    warp-cli mode proxy                    # only programs that use the proxy go through WARP
    warp-cli proxy port 40000
    warp-cli connect
    curl -s -x socks5h://127.0.0.1:40000 https://www.cloudflare.com/cdn-cgi/trace | grep warp    # must print warp=on

Then:

    network = "internet"                   # in the manifest
    bin/cachy create my.toml && bin/cachy start my
    bin/cachy status my                # connections, bytes, refusals; log path

Inside the guest, `pacman -Sy`, `pip install`, `npm install`, `git clone https://…` and `curl` work. ssh, `git://` and UDP do not.

Limits:
- WARP hides your IP from websites, not from Cloudflare.
- Anything you imported into the VM could be uploaded by the agent.

## Tor (`network = "tor"`)

The same filter as internet mode, but traffic goes through the local Tor service instead of WARP:
- `.onion` sites work, v3 addresses only.
- Names are resolved by Tor, so there is no local DNS.
- Each session gets its own Tor circuits.

If Tor isn't running and connected, the session refuses to start.

One-time setup (you run it):

    sudo pacman -S tor && sudo systemctl enable --now tor
    curl -s -x socks5h://127.0.0.1:9050 https://check.torproject.org/api/ip    # must say "IsTor":true

Test: `scripts/test-net-vm.sh tor`. Use https:// for clear-web sites (Tor exits can read plain http).

## Tor window (`bin/cachy-tor`)

`bin/cachy-tor` runs the real Tor Browser in a throwaway VM and gives its screen to one local program, normally `kestrel gui`, through a private Unix socket. You do not need to call it yourself.

- **The VM:** 2 CPUs, 2 GiB RAM, no network card, Tor only, no files in or out, no clipboard, no logs of addresses. Its files are only in memory (`$XDG_RUNTIME_DIR/cachy-tor`). It is deleted when the window closes. After a crash, the next start removes what is left.
- **Defaults:** security level Safest (no scripts) and no pictures. "Scripts" sets the level Safer: scripts run on https and onion sites, without the fast compilers. A changed switch starts a new browser in the same VM, with the last address that was opened from outside. Pages you went to inside the browser are not remembered.
- **Downloads** stay in the VM's memory (64 MiB) and are gone with it.
- **Start is refused** if less than 1.5 GiB of memory would stay free, if Tor is not verified, or if another Tor window is open.

    bin/cachy-tor check        # {"ready": true}, or why not
    bin/cachy-tor run          # commands as JSON lines on stdin, states on stdout (see the top of vm/cachy_tor.py)

Measured on 2026-12-24: ready in 3.4–4 s (once 13 s, when Tor was slow to answer), first page after about 6 s, a switch 3–5 s, end 0.1 s, about 1.1 GiB of RAM in use.

**Image.** Put Tor Browser, its `.asc` and the signing key as `tor.key` in `/mnt/shared/AI/vm/tor-browser/downloads`, then:

    nice -n 10 python3 -I -B vm/images/build_tor_image.py       # about 1 minute; downloads about 150 MB of Arch packages the first time

It adds its record to `trust/base-images.json` of the checkout it runs in. cachy reads the one in `~/cachyos-replica/trust/`. The browser in the image never updates itself. For a new version change `VERSION` and `BROWSER_SHA256` in the script and `BASE` in `vm/cachy_tor.py`, compare `LEVEL_PREFS` in `vm/torwin/guest.py` with the browser's `SecurityLevel.sys.mjs`, and build again.

Live test (opens only check.torproject.org and the Tor Project's onion site): `nice -n 10 scripts/test-tor-window.py FOLDER`.
