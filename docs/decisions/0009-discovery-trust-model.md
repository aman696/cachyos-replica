# 0009: Discovery runs in disposable cachy 1.0 guests; every guest result is untrusted data

**Context.** M6.2 has to learn what a project needs without running it on the host, and without letting a hostile project widen what an image may contain.

**Decision.**
- **Runtime:** discovery VMs are ordinary sessions of the **frozen cachy 1.0** launcher, created, used and destroyed per run:
  - base-20261216-node (image hash checked at boot), 2 CPU, 2 GiB, 2 GiB workspace
  - no network, no relay
  - imports only the toolkit and repo workload files
  - results leave only through cachy's framed export
  - cachy 1.0 itself is not modified
- **Tracer:** a static C binary built on the host from our own source, as with init.c, and run only in the guest. It marks the read-only lower superblock (ADR 0008), so workspace, upper and `/tmp` can't appear.
- **Missing names:** found in the guest. Only names matching strict patterns are exported, never log text.
- **Host treatment of `trace.txt`, `missing.json` and `meta.json`:**
  - All three are untrusted: strict format, caps, exact counts, no `..` or control characters.
  - An invalid trace (overflow, timeout, dropped paths) selects nothing.
  - Every path or name goes through the verified inventory and the M6.1 eligibility, privacy and strict-ambiguity rules.
- **Symlinks:** a symlink in another package that points at an accessed file is reported as an alias and never selected, because its use isn't observable. In the Node workload this kept `gcc` (via its `libstdc++.so` link) out of the image.
- **Missing dependencies:** they are selected with reason `missing-<kind>`, and the report sets `needs_rerun`.

**Consequences.**
- A hostile guest can at most cause extra or missing eligible system packages. It can't make the host read or copy anything outside the package set.
- Missed dependencies (held-out workloads) are expected. They are closed by M6.3's untraced validation runs, not by widening the trace.
