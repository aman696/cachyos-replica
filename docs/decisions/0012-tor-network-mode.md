# 0012: `network = "tor"` reuses the WARP filter, with Tor-specific resolution and isolation

**Context.** The deep-search plan (docs/research/deep-search-plan.md) needs onion sites and an option to hide the destination from Cloudflare. Aman installed the tor service (2026-12-19). Its SocksPort is on loopback only.

**Decision.**
- **Same design as ADR 0011:** no NIC, guest proxy, framed channel, host filter, one loopback SOCKS upstream (`127.0.0.1:9050`, `CACHY_TOR_SOCKS`).
- **`.onion`:** allowed only in Tor mode, and only v3 addresses (56 base32 characters). v2 and malformed names are refused.
- **Names:** sent to Tor unresolved (SOCKS5 ATYP 3), so there is no local DNS at all. IP literals must still be public. Local names, ports other than 80/443, and LAN, loopback and metadata addresses are refused, as in WARP mode.
- **Isolation:** each session authenticates to Tor with random credentials, and Tor's default IsolateSOCKSAuth gives it circuits no other session or program shares. Verified: two sessions got two different exits.
- **Fail closed:** `check.torproject.org/api/ip` must report `IsTor: true` before boot and every 60 s; otherwise the session refuses to start, or resets its connections.
- **No mixing:** WARP and Tor are never combined in one session.

**Evidence.**
- 115 host checks (`net/test_net.py`).
- Live VM tests (`scripts/test-net-vm.sh tor` and `internet`): 15/15 each. The Tor Project's onion answered 200, and the exit is a Tor relay.

**Limits.**
- Tor exits can read clear-web HTTP; use HTTPS.
- Tor is slow, so timeouts are longer (90 s connect, 120 s in tests).
- Many sites block Tor exits.
