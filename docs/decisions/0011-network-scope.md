# 0011: Opt-in internet for guests, only through a host filter and Cloudflare WARP

**Context.** Agents need package mirrors, git hosts and the web. Aman approved network access (2026-12-18) with two modes, `none` and `internet`, and asked that the real network never be exposed: the VM must not see the LAN or the host, and sites must not see the real IP. (ADR 0010 is reserved for M6.3 reconstruction.)

**Decision.**
- **Modes:** `network = "none"` is the default. `network = "internet"` is opt-in per manifest. No other modes exist.
- **No network card in either mode:** QEMU keeps `-nic none`. Internet mode adds one virtio-serial port, `net0`, carrying a framed multiplexer (`net/netmux.py`). The guest sees an HTTP proxy at 127.0.0.1:3128 and nothing else. Raw sockets, UDP, ICMP and DNS have no path out.
- **Host filter (`net/netproxy.py`), for every connection:**
  - ports 80 and 443 only;
  - names that are local by convention are refused (`.lan`, `.local`, `.internal`, `.ts.net`, `localhost` and others);
  - names are resolved by DNS-over-HTTPS to 1.1.1.1 *through WARP*, so no DNS query leaves on the real network;
  - every resolved address must be public. LAN, loopback, link-local (including 169.254.169.254), CGNAT/Tailscale, multicast and reserved addresses are refused. A mixed public/private answer is refused as a rebinding attempt;
  - it connects to the checked IP, never the name, so the name cannot be re-pointed in between.
- **WARP only:** the filter dials one thing, WARP's SOCKS5 port, which must be on loopback (default 127.0.0.1:40000). The code has no direct path.
- **Fail closed:**
  - WARP is verified before boot (`https://1.1.1.1/cdn-cgi/trace` must report `warp=on` or `warp=plus`), and the session refuses to start without it.
  - It is re-checked every 60 s. While unverified, new connections get 502 and open ones are reset.
- **Limits:** 64 concurrent connections and 8 GiB per session (`CACHY_NET_BYTE_CAP`). Flow is credit-limited per stream, so a peer that ignores credit is cut off.
- **Logs:** a JSON line per connection (target, IP, bytes, seconds, reason) in the session's runtime directory. Logs are never committed.
- **The guest is untrusted:** a malformed frame, a reused stream id or data before OK closes the whole channel. Manifests may not set proxy variables.
- **Release:** shipped in 1.1.0-dev (`bin/cachy`, named `cachy-dev` until 2026-12-22). cachy 1.0.0 is frozen and unchanged.

**What this does not protect.**
- **Cloudflare:** it sees your real IP and the destinations. WARP hides your IP from sites, not from Cloudflare; it is not anonymity.
- **Destinations:** they see TLS and HTTP traffic from a Cloudflare IP, with whatever the agent sends. Anything inside the VM (the imported project) can be uploaded.
- **Your own public services:** a public service you host yourself on ports 80/443, such as a router port-forward, is reachable like any other public site.
- **Abuse:** it is attributed to the WARP egress. The byte cap and port limits bound it but cannot prevent it.

**Alternatives rejected.**
- **QEMU user networking (slirp/passt):** the guest would get a real IP stack and LAN reach unless filtered elsewhere.
- **A tap device with a host firewall:** needs root and host firewall changes, and a firewall mistake exposes the LAN.
- **Tor:** not installed, and slower (about 1–5 MB/s). Many sites block Tor or show CAPTCHAs.
- **Allowlist mode:** declined by Aman for now.
