# Network scope: `network = "internet"`

```
guest (no NIC)                          host                                           internet
 tool ──HTTP proxy──▶ net_guest.py ──virtio port net0──▶ netproxy.py ──SOCKS5──▶ WARP (127.0.0.1:40000) ──▶ public site
       127.0.0.1:3128      (frames: OPEN/OK/FAIL/DATA/EOF/RST/CREDIT)   policy, DoH via WARP, logs
```

| Piece | File | Runs on |
|---|---|---|
| Framing, credit flow control, socket↔stream bridge | `net/netmux.py` | both |
| Guest HTTP proxy (CONNECT and absolute `http://`) | `net/net_guest.py` | guest |
| Filter, DoH resolver, WARP check, limits, log | `net/netproxy.py` | host (cachy supervisor) |
| Manifest key, QEMU port, guest env | `m5/cachy.py`, `m5/agent.sh` | host / guest |
| 99 host-only checks with a fake WARP and fake sites | `net/test_net.py` | host, CI |

**Frame:** `type(1) | stream(4) | len(4) | payload ≤ 64 KiB`.
- Only the guest sends OPEN (`"host port"`); only the host sends OK or FAIL.
- Each direction may have 64 DATA frames in flight (4 MiB); a CREDIT frame returns one slot.
- Stream ids must increase.

**Guest environment:** `http_proxy`, `https_proxy` (and the upper-case forms) and `npm_config_*proxy` = `http://127.0.0.1:3128`. `no_proxy=127.0.0.1,localhost`, so the model relay on :8095 stays direct. pacman, pip, npm, git and curl honour these. Tools that do their own DNS, or use non-HTTP protocols (git://, ssh), do not work; use https URLs.

**Errors the agent sees:**
- 403: the filter refused (private address, port, local name, too many connections).
- 502: upstream failed (WARP down, DNS error, connect error).
- 504: the host did not answer in 40 s.

**Logs:** `$XDG_RUNTIME_DIR/cachy/<session>/net.log`. `cachy-dev status NAME` shows the connection count, bytes and refusals.

Decision record: [ADR 0011](../decisions/0011-network-scope.md).
