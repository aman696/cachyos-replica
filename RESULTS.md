> Paths below (`m2/` … `m6/`, `mini/`, `results/`, `releases/`, `final-regression-*/`) are as they were at the time: see tag `archive/pre-restructure-2026-12`. Local `runs/` folders are now in `runs/archive/`.

# Diskless KVM test results, 2026-12-16

Source: ~/Downloads/Claude-CachyOS-Handoff.zip (checksums OK). Host change: installed qemu-base 11.1.4.

mini/replica.py is patched (original kept as mini/replica.orig.py):
- removed `quiet` from the kernel command line (add loglevel=7 for verbose boots)
- script now checks hostname cachy-guest and value 333833500 itself
- new --vm-only and --serial-log options

| Run | Command | Result | Wall time |
|---|---|---|---|
| 1 | replica.py --kvm | namespace x2 pass, VM pass | - |
| 2 | replica.py --vm-only | VM pass | 2.39 s |
| 3 | replica.py --vm-only | VM pass | 2.55 s |

Logs: results/run*-stdout.log, results/run*-serial.log.
Next milestone: two fresh VMs, synthetic project, excluded canary, durable 2-file export, restore after clean stop and after an interrupted run.

# Milestone 2: export and restore across fresh VMs, 2026-12-16 — PASS (2 of 2 full runs)

Code: m2/m2.py (host runner + importer), m2/guest.sh, m2/init.c (guest powers itself off = clean stop).
Synthetic project m2/project: squares.c, notes.md, secrets.env (excluded canary token; never in the image, exports or checkpoints).
Export channel: guest writes to a 2nd serial port only (/dev/ttyS1 -> host file). Host never mounts guest data.
Importer: header with per-VM session nonce, allowlist {summary.txt, history.jsonl}, <=64 KiB, base64 + sha256, END count; any error rejects the whole export.
Checkpoints: written to staging, fsync, atomic rename to NNNN, LATEST symlink swapped atomically; old ones never touched.
Restore: verified checkpoint packed as a 2nd initramfs layer at /work/state.

| Trial | Restore from | Result | Time |
|---|---|---|---|
| A fresh | - | committed 0001 | ~0.9 s |
| B clean stop | 0001 | restored runs=1, committed 0002 | ~1.1 s |
| C killed mid-export (SIGKILL) | 0002 | rejected (no END), LATEST stayed 0002 | ~1.0 s |
| D after crash | 0002 | restored runs=2, committed 0003 | ~1.0 s |
| E hostile export | 0003 | rejected: ../escape, .bashrc, 70 KB file, bad hash | ~1.6 s |
| F oldest point | 0001 | restored runs=1, committed 0004 | ~0.9 s |

Every VM: hostname cachy-guest, host canary absent, no disk/shared drive/GPU, no residue from earlier VMs.
Logs, exports and checkpoints: m2/runs/1 and m2/runs/2.
Not yet done (needs approval): a real project build; Pi in the guest via a restricted relay to host Strata on 127.0.0.1:8095.

# M2.1: publication fix (after the Codex review), 2026-12-16 — PASS

Bug confirmed: the old m2.py called commit() before checking exit status, kill, markers and canary. Fed into the
old code, the exports from G, H, I, J and K below would all have been published.
Fix: m2/m2lib.py. decide() is the production policy, and publish() is the last step, run only if decide() gives no reasons.
Test expectations live separately in m2/m2.py (VM suite) and m2/m2unit.py (host-only tests).

| Test | Expected | Observed (runs m2.1-a, -b, -c) | Log |
|---|---|---|---|
| A–F baseline six | as M2 | same as M2 | m2/runs/m2.1-*/logs/ |
| G valid export, then exit 3 | refuse, LATEST unchanged | refused, 0004→0004 | G-valid-then-exit3-console.log |
| H valid export, then SIGKILL | refuse | refused | H-valid-then-killed-console.log |
| I valid export, no REPLICA_OK | refuse | refused | I-valid-no-marker-console.log |
| J excluded canary inside valid content | refuse | refused (checked on decoded content) | J-canary-in-content-console.log |
| K data after END | refuse | refused | K-data-after-END-console.log |
| L non-ASCII in export | refuse | refused | L-invalid-encoding-console.log |
| M 1 MiB flood | stop at cap, refuse | killed at 188,416 B, refused | M-overflow-1MiB-console.log |
| N hang after export | timeout, refuse | refused at 10 s | N-hang-timeout-console.log |
| O clean run after all that | publish exactly once | 0005, all hashes intact | O-clean-after-negatives-console.log |
| Unit: 17 parser + 13 restore/corruption cases | all handled | 30/30, also under python -O; source store tree hash unchanged | m2/runs/m2.1-*/unit*.txt |
| Probe: required checks fail loudly | a fake "require NVIDIA" copy exits 1 | exit 1, VM_TEST_FAIL | m2/probe-output.txt |

Collection is bounded while receiving: export socket 188,416 B, console 1 MiB, QEMU killed on overflow.
Restore re-validates the exact file set, regular files, sizes and hashes; no asserts; dir fsync before rename and at publication.

# M3: offline development guest, 2026-12-16 — PASS (3 runs: m3-a, m3-b at 1536 MiB, m3-c at 768 MiB)

Base: /mnt/shared/AI/vm/cachy-m3/base-20261216/base.img (1237 MiB, ext4, sha256 a7409bbd…).
- 134 packages (closure of bash coreutils gcc make git python pacman grep sed findutils diffutils tar gzip which filesystem).
- Each file is copied only if it matches pacman's local mtree sha256. The 7 locally modified configs are left out (fstab, hosts, shells,
  subuid, subgid, locale.gen, mirrorlist), plus 3 root-only configs and 5 root-only files skipped by name. No personal config is in the image.
- Built as a normal user with mke2fs -d tarball (root-owned files). Stored uncompressed (attr 0x20); read-back hash matches.
- Attached read-only (virtio, readonly=on), with a 1 GiB tmpfs upper as overlayfs root. Init is a static C PID 1 that loads overlay.ko.zst.
- Fixture: m3/fixture.git, my own synthetic C + Python project at PIN 746174d1. Expected outputs come from m3/ref.py on the host,
  so project code never runs on the host.
- Staged package: libyaml 0.2.5-3.1, sha256 = entry in cachyos-extra-znver4.db, whose signature verified (CachyOS key 882DCFE4…).

| Test | Expected | Observed | Log |
|---|---|---|---|
| A, B clean build twice (fresh VMs) | same outputs, same binary | binary sha256 identical 75c899d9…; tests pass | m3/runs/m3-*/logs/A-*, B-* |
| Alternate input inputs/b.txt | = host reference | 500 2948 16550 1b6a2e96 = reference | all builds |
| C change made in guest, exported as patch | review passes, publish | 1,666 B patch, only src/tally.c, = proposal | C-change-in-guest-console.log |
| D change carried into a fresh VM | -u works, = reference (10) | 10 | D-change-carried-console.log |
| E unapproved OS changes + pacman install | package works in guest | libyaml installed from staged repo, loads via ctypes | E-unapproved-os-changes-console.log |
| F next fresh VM | OS changes gone | no /etc/evil, no evil-tool, libyaml absent | F-os-changes-gone-console.log |
| G recover older version (0002) | -u unsupported, v1 output | exit 2, v1 output | G-recover-older-version-console.log |
| H patch touching Makefile | refused before publish | refused: path not allowed: Makefile | H-bad-change-refused-console.log |
| Base image after all VMs | unchanged | sha256 unchanged | runs/m3-*/results.json |

Measurements (m3-b / m3-c):
- launch-to-ready 0.85–1.12 s; total per VM 1.1–1.7 s
- QEMU peak RSS 330–420 MiB at 1536 MiB, 318–404 MiB at 768 MiB
- growth per session: overlay 4 KiB (392 KiB with the package install), /work 28–32 KiB
- base hash check 1.0 s
768 MiB is enough for this fixture.

Remaining risks / not done:
- The fixture is mine, not an approved real project.
- The patch review is automated and structural; a human should review real changes.
- Staged repo uses SigLevel=Never in the guest (trust comes from the host check).
- No active NTFS guest disk (base is read-only, upper is RAM).
- Host power loss during publish not tested.
- M4 (Pi + relay) not started.
Host changes: none since qemu-base. New files: m2/m2lib.py, m2unit.py, new m2.py (old kept as m2_v0.py), m3/*, /mnt/shared/AI/vm/cachy-m3/.

# M3.1: correctness, 2026-12-16 — PASS (m3/runs/m3.1-a, -b; 10/10 cases each)
- Build results are checked before publishing (m3.py fixture_policy, via run_and_maybe_publish's extra_policy):
  1. review the patch;
  2. compare the exported result with the host reference (ref.py);
  3. boot a fresh verifier VM that rebuilds from the candidate state; it must agree on rev, patched, alt, unique, tests and binary hash.
- I-wrong-result-refused: valid export with alt='0 0 0 00000000' → refused by the reference check.
- J-wrong-binary-hash-refused: valid export with a fake binary hash (the reference can't see this) → refused by the verifier VM.
- Trusted image hashes: ~/cachyos-replica/trust/base-images.json (btrfs, read-only file). The copies on NTFS are only compared.
  buildbase.py and buildpi.py write the record. A tampered record stops the run before any VM boots (exit 1, no checkpoint).

# M3.2: upstream zlib 1.4, 2026-12-16 — PASS (m3/zlib/runs/m3.2-a, -b; 6/6 + 4 cross-checks each)
- Source: https://zlib.net/zlib-1.4.tar.gz, sha256 02dd1597…ad584 = the value published on zlib.net. Checked on the host and in the guest.
  Trusted copy in trust/sources.json. GPG .asc downloaded but not verified (signer key not available locally).
- Built offline in the guest: ./configure && make && make test; static and shared tests OK; build 4.8 s.
- Reproducible: libz.a 1c0e30d5…, libz.so.1.4 fa11c835…, example, minigzip identical across fresh VMs and across both runs.
- Approved change (test/example.c only): a level-9 round trip. Carried into a fresh VM; only the example binary changed.
- Rollback to 0002 is identical to the upstream build. A change to zconf.h was refused by the review.
- 10 verifier VMs, all agreed.
- Fixes: tar run as root kept uid 501 (git refused the tree; now --no-same-owner); configure rewrites tracked files (change is now recorded before configure).

# M4.1: Pi in the guest with a mock model, 2026-12-16 — PASS (m4/runs/m4.1-a, -b) + relay unit tests 17/17
- Base v2: base-20261216-node (141 pkgs, nodejs 26.15, 1337 MiB, mtree-verified).
- Pi image: pi-0.73.1 (288 MiB) from 188 npm tarballs, each sha512-checked against package-lock.json (local npm cache).
  9 optional other-platform packages skipped. No install scripts run. 0 content differences vs the installed tree.
- Relay: guest HTTP 127.0.0.1:8095 → virtio-serial → host HostRelay.
  - Routes: only POST /v1/chat/completions and GET /v1/models.
  - Body rebuilt from an allowlist; strata/mcp/n/etc. denied; max_tokens capped at 32768.
  - Limits: request 2 MiB, response 16 MiB, 900 s.
- Mock run (scripted, stateless):
  - Pi wrote, then edited hello.c; compiled and ran it with bash (385 → 2870).
  - Every tool call was answered; the guest's network check said NET_BLOCKED.
  - Fresh VM 2 resumed natively (pi --session), result RECOVERED 2870.
  - Host renders a readable transcript (transcript-0002.md).
- Per VM: ~2.7 s; QEMU peak ~560 MiB.

# M4.2: live Qwen through the relay, 2026-12-16 — PASS (m4/runs/m4.2-b)
- Engine started with the existing launcher (`run-qwen4.sh --ctx 131072`, nice 10, its own guards) on AC power.
  Process-tree check shows `server.py ... --offline` with no `--mcp-config`, so host MCP is off.
  The relay also denies strata_mcp, other models and admin routes (403 from inside the guest).
  First attempt m4.2-a: the check couldn't find the engine process, because the launcher uses a new session. The check was fixed and everything rerun.
- Benchmark, medians of 5 runs, each with a fresh nonce and 1 warm-up, thinking off:

| | Native | Relay from VM |
|---|---|---|
| Short: first token | 0.42 s | 0.43 s |
| Short: decode | 86.0 tok/s | 80.0 tok/s |
| 10.6K prompt: first token | 5.18 s | 5.19 s |
| 10.6K prompt: prefill | 2042 tok/s | 2033 tok/s |
| 10.6K prompt: decode | 97.8 tok/s | 102.4 tok/s |

  The first run (m4.2-a) gave 84.2 vs 84.9 tok/s short decode and 2036 vs 2019 tok/s prefill.
  Decode differences of ±5% change sign between runs (noise); prefill overhead is ~0.5–1%.
- Pi with live Qwen in a fresh VM: wrote, compiled and ran hello.c; "RESULT 2870" = host reference → published. 9.2 s, 8 relay requests.
- Guards: no trips. Lowest MemAvailable 7.65 GiB, lowest VRAM free 662 MiB, GPU max 76 °C, 34 samples.
  Engine stopped afterwards; no strata process left.

# Final regression, 2026-12-16 — all PASS (final-regression-20261216/)
M2.1 VM suite, M2.1 unit (normal and -O), probe, M3.1 suite, M3.2 zlib suite, M4.1 suite, relay unit tests.
Deferred as asked: GPU passthrough, cloud credentials.

# M4.3: hardening, 2026-12-16 (m4/runs/m4.3-live-a, mock suite, unit tests)
- Engine MCP gate (m4/engine_gate.py), fail-closed. Checks: exactly 1 Strata server; --offline; no --mcp-config/--web/--mcp;
  --host 127.0.0.1; no MCP env vars; no MCP processes in the tree; sockets listen only on loopback.
  Runs before the first request and on every 5 s guard tick (239 passes in the live run). A failure stops the engine and exits 3.
  - Tests: gate unit 14/14 on fake /proc trees (each case fails for its own reason) and on a real non-engine process.
  - Abort self-test: exit 3, engine stop called, 0 requests reached a backend.
- Independent rebuild before publish:
  - A verifier VM gets only the base disk (no Pi, no relay port) and the candidate hello.c.
  - It compiles and runs the code; the output must equal the host reference and Pi's claim, and the file hash must match.
  - Tampered code (prints 2871, claims 2870) → refused by the verifier.
- Relay nested validation: messages checked per role; content limited to text parts; tool calls limited to read/bash/edit/write
  with JSON-object arguments and safe ids; every tool result must match an earlier call.
  Tool schemas: allowlisted keywords, depth ≤ 8, no $ref, top level is an object, no duplicates.
  Relay unit tests 43/43, including 26 mutations of a real captured Pi request.
- Live Qwen recovery across 3 fresh VMs: PASS.
  - VM1 1..20 → 2870; VM2 resumed, changed to 1..30 → 9455; VM3 resumed and recalled the codeword given only in VM1 ("cobaltlagoon").
  - Session 9 → 15 → 19 entries, each extending the last; 3 verifier VMs agreed (2870, 9455, 9455).
- Benchmarks (5 measured + 1 warm-up per cell, 320 tokens generated, thinking off), medians:

| Prompt | Native first token / prefill / decode | Relay first token / prefill / decode |
|---|---|---|
| 15K | 6.96 s / 2162 / 105.8 tok/s | 6.88 s / 2183 / 110.7 tok/s (5/5) |
| 64K | 29.75 s / 2151 / 92.0 tok/s | 29.55 s / 2163 / 90.0 tok/s (4/5 valid: one trial stopped at 66 tokens) |
| 119K | 56.33 s / 2122 / 90.1 tok/s | 56.62 s / 2109 / 88.1 tok/s (3/5 valid) |

- 119K relay: the guard tripped on commit headroom (1.7 GiB < 2 GiB floor) and stopped the engine; the last 2 trials failed.
  Native 119K already sat at 2.4 GiB; the benchmark VM (1 GiB guest + QEMU) used the rest. Not retried (rule).
  Lowest VRAM free 326 MiB at 119K (floor 300).
- Overall: M4.3 LIVE flagged FAIL only because of the 119K relay cell and the guard trip.

# M5: cachy launcher, 2026-12-16 — E2E PASS twice (m5/runs/m5-d, m5-e); unit 43/43
- `~/cachyos-replica/bin/cachy` → m5/cachy.py, one supervisor per running session.
  Commands: create, start, stop, resume, shell, exec, checkpoint, rollback, import, export, list, status, history, destroy.
- Manifest (TOML), strictly validated: base/disks must be trusted records; cpus ≤ host − 1; memory ≤ half of host RAM;
  storage 64M–64G; OS overlay; env (no PATH/HOME/LD_*); setup commands; import list.
- Limits:
  - guest: -smp, -m, fixed-size ext4 workspace, tmpfs OS overlay.
  - host: systemd user scope with MemoryMax = RAM + 768 MiB, MemorySwapMax=0, CPUQuota = cpus × 100%, TasksMax.
  - QEMU: -sandbox (seccomp 2, NoNewPrivs 1).
  - Tested: 2 CPUs; 1.5 GiB write into 1 GiB fails; 1.5 GiB allocation in a 1 GiB guest fails.
- Storage: sessions in /mnt/shared/AI/vm/cachy-sessions (uncompressed NTFS; override with CACHY_HOME). Runtime sockets in /run/user/1000/cachy.
- Terminal: virtio console, Ctrl-] detaches, window size forwarded (first run found rows/cols swapped; fixed).
- Imports: explicit files/folders, copied once. Symlinks, special files and credential-like paths refused
  (.ssh, .gnupg, .env, *.key, Pi auth.json, browser profiles, …). Caps 64 MiB/file, 128 MiB/start. Hashes verified in the guest.
- Exports: framed and hashed over virtio-serial. The guest refuses paths leaving /workspace and symlinks; the host re-validates
  names, never follows symlinks, never overwrites without --force. A stopped session exports through a helper VM
  with the workspace read-only (disk hash unchanged).
- Checkpoints: live (fsfreeze about 1.6 s) or stopped; sparse copies. Rollback is stopped-only, checks the hash, auto-saves the current state first.
- History: kept on the host (session/history), exported at stop and checkpoint, restored at start into /var/lib/cachy/history
  (outside workspace and OS); untouched by workspace rollback. `pi-agent -c` in a fresh OS continued the conversation (RECOVERED 2870).
- Model access: gated relay, checked before every request (verified offline Strata, or this repo's mock).
  No engine on 8095 → 503; an impersonating HTTP server → 503.
- Idle (60 s), base session: QEMU 1.3–2.0 % of one CPU, PSS ≈ 221 MiB (1 GiB guest); with Pi+relay PSS ≈ 546 MiB (1.5 GiB guest).
  Supervisor 0 % CPU, RSS ≈ 32 MiB.
- Boot: about 2.0 s, of which about 0.95 s is the full sha256 check of the base image.
- Storage: new 1 GiB workspace 17 MiB on disk (sparse, trimmed at stop); checkpoint about 1–2 MiB; history about 8 KiB per conversation.

# Final regression after M4.3/M5, 2026-12-16 — all PASS (final-regression-m5/)
M5 E2E rerun, M5 unit, M2.1 VM + unit, probe, M3.1, M3.2 zlib, M4 mock suite (now with verifier + tamper case), relay unit, gate unit, gate abort self-test.

# Release: cachy 1.0.0 frozen, 2026-12-16
releases/cachy-1.0.0 (read-only, SHA256SUMS verified). bin/cachy points to it.
Unit 43/43 and the full end-to-end VM test, both run from the release folder.
Usage: m5/USAGE.md. The 119K relay retry is deferred; all safety limits unchanged.

# M6: design. Proposal now in docs/architecture/m6-selective-replication.md

# Phase 0: Git repository, 2026-12-16
- Local Git repository on `main`. Baseline commit with tag `v1.0.0`; no invented history.
- `.gitignore` excludes runs/ (real conversations), images, trust records and fixture.git; m3/make-fixture.sh rebuilds fixture.git with the pinned hash.
- Docs, ADRs 0001–0006, `make test` (host-only, also in CI), `make test-kvm`.
- KVM regression via scripts/test-kvm.sh: 11/11 PASS (final-regression-phase0/).

# M6.1: package inventory, 2026-12-16 — PASS (m6/runs/m6.1-a, m6.1-b; fanotify probe m6/runs/m6.1-fanotify)
- m6/inventory.py reads only the pacman db (local and sync) and /proc/mounts. The audit hook confirmed no other opens.
  - Full build 4.4–5.3 s, 169 MiB peak RSS, index 120 MiB on /mnt/shared/AI/vm/cachy-index.
  - Incremental update: 0.05 s with no change (nothing written); about 2.0 s for 1, 10 or 100 changed packages, of which 0.95 s is the NTFS write. Identical to a full rebuild.
- Owner lookups vs `pacman -Qo` on 1000 paths: 0 mismatches. vercmp vs pacman on 300 real pairs: 0 mismatches. Unit tests 59/59.
- Graph: 832 versioned dependencies, 1002 optional dependencies, 6 virtual dependencies with several providers (none in planned layers), 0 multi-owner files.
  21 ineligible packages: 20 foreign, 1 third-party repository.
- Boot core: 55 packages, 0.30 GiB. C layer: +39 packages. zlib target (core ∪ C): 94, against the legacy 134 (= 55 + 37 + 42 other). ADR 0007.
- The M3 resolver chose providers in iteration order. With pacman's exact-name rule the same roots give 137 packages (+ ca-certificates, ca-certificates-mozilla, dbus-units).
- mtree check of the boot core: 24,325 files OK; 2 mismatches, both locally edited configs (/etc/shells, /etc/locale.gen).
- fanotify across OverlayFS, in a cachy 1.0 guest: the lower-filesystem, overlay-filesystem and overlay-mount marks all saw all 11 expected accesses and reported the same 151 paths. stat-only, O_PATH and missing files were not seen, as expected. The host resolved the trace to 23 packages (closure 83); /etc/passwd and /etc/group were refused by policy. ADR 0008.

# M6.1 review fixes, 2026-12-16 (m6/runs/m6.1-c)
- Inventory integrity record in trust/inventory.json (read-only, btrfs). The index is verified from a single in-memory read; a tampered index is refused, and a tampered previous index forces a full rebuild.
- Ambiguous file ownership and ambiguous providers are refused unless other evidence or an explicit preference resolves them.
- GitHub repository aman696/cachyos-replica confirmed private; docs updated. CI is green; the cachy unit suites need ≥ 3 cores and are skipped on the 2-core runner.

# M6.2: discovery with cachy-trace, 2026-12-16 — PASS except overhead on the shortest workload (m6/runs/m6.2-bench-b)
- 4 fresh offline VMs; 25/25 traced runs valid. Coverage 32/32 expected packages; 0 false positives; direct sets, images and build output hashes identical across 3 fresh VMs.
- Image vs the 141-package discovery image: fixture 94, zlib 97, pyc 94 (−36 %), node 73 (−59 %), pydyn-a 55 (−73 %).
- Overhead: +12 to +40 ms per run (+6.6 to +12.8 % for 143–183 ms workloads; noise for zlib at 3 s; +85 % for the 47 ms Python run).
- Held-out runs: fixture-build → fixture-ext missed 3 packages (diffutils, gzip, sed); pydyn-a → pydyn-b missed 20 (curl, libxml2, …). This is the gap M6.3 validation must close.
- Missing-dependency workload: 7/7 detected (jq, pkgconf, libyaml ×2, libpng, python-attrs, semver); foreign `codium` refused; unknown command reported.
- Overflow self-test: INVALID (queue_overflow), 0 packages selected. No workspace or /tmp paths in any trace. A gcc symlink alias in the Node run was reported, not selected.
- First run (m6.2-bench-a) had scorer and expectation errors (boot-core and closure packages counted as false positives; zlib wrongly expected to use grep). Fixed; traces unchanged.
- Regression after M6.2: make test PASS; scripts/test-kvm.sh 11/11 PASS (final-regression-m6.2/). releases/cachy-1.0.0 checksums OK; m4/m5 unchanged since v1.0.0.

# M6.3: reconstruction and validation, 2026-12-19 — PASS (m6/runs/m6.3-bench-b)

- **15 chains, all as expected:**
  - 13/13 expected passes succeeded: 8 on the first attempt, 5 after 2–3 rounds.
  - 2/2 expected failures failed explicitly: a real provider ambiguity (ttf-font) and a foreign package.
- **Image size:** reduced images have 55–97 packages, against 141 in the full image. That is 297–776 MiB on disk against 1337 MiB, 42–78% smaller.
  - The pinned zen-browser case is larger by design: 276 packages, 1552 MiB.
- **Boot:** 1.5–2.2 s cold, 1.4–1.7 s warm. The full image takes 3.9 s cold and 2.1 s warm.
- **Memory:** 7–127 MiB guest, 249–386 MiB host. That excludes the zen case: 211 / 449 MiB.
- **C baseline:** 94 packages preserved. zlib = 94 + gzip, sed and tar.
- **Outputs:** all 13 golden outputs match. 8 equal the full-image run; for 5, the full image itself fails because it lacks the packages the loop added.
- **First-run bugs, all fixed before m6.3-bench-b:**
  - The validation toolkit was staged under the wrong path.
  - Three workloads had wrong golden values or scripts. Validation caught them as explicit failures, not silent passes.
  - libglvnd turned out not to be ambiguous on this host, so it became `virtual-dep`.
- **M6.2 rerun (m6.2-bench-d):** the deterministic outputs are equal on repeat for all 5 workloads, and every golden matches. Tracer overhead is +39–68 ms per workload and +99–127 ms wall.
- **Regression:** make test PASS. scripts/test-kvm.sh 11/11 PASS (final-regression-m6.3). releases/cachy-1.0.0 unchanged.
- **Fix after merge (2026-12-19):** images were not reproducible across time. e2fsck and resize2fs wrote the real time into the superblock's 'Last checked', and the unit test missed it because its two builds ran within the same second.
  - The builder now pins that field with `tune2fs -T`, and the test builds 1.1 s apart.
  - A rebuild of base-m6-7f5bf75acbbc differs from the recorded image only in that field and the superblock checksum.
  - Existing images and their trust records are unchanged. They are reused by key, never rebuilt.

# NET: network scope (WARP), 2026-12-18/19 — PASS (ADR 0011)

- `network = "none" | "internet"` in `bin/cachy-dev`; guests keep `-nic none`; host filter `net/netproxy.py` dials only
  WARP's loopback SOCKS port; public IPs on 80/443; DoH through WARP. Live VM test `scripts/test-net-vm.sh` 14/14.
- WARP exit seen from a VM: 104.28.232.97 (colo BOM).
- WARP drop test (2026-12-19): when WARP disconnects, port 40000 closes and connections fail (curl exit 7); nothing
  goes out directly. Fail-closed, no change needed.

# S1: Tor mode, 2026-12-19 — PASS (ADR 0012)

- `network = "tor"`: names resolved by Tor, v3 .onion only, random SOCKS credentials per session. Live test 15/15.
- Tor exit seen from a scout VM: 185.220.101.110 (check.torproject.org IsTor true).

# M6.6: deep-search test, 2026-12-19 — PASS (docs/benchmarks/m6.6/)

- Short scout run, 1 web + 1 onion query, no builder: 20 verified notes from 4 sources (2 onion), 0 refused, 65 s.
- First run found the planner forgetting queries (fixed: re-ask + keyword fallback) and the CA bundle missing in
  network VMs (fixed).

# S6: evaluation, 2026-12-19 — 40/40 runs (deepscout docs/benchmarks/s6-full-abl/)

- Abliterated Qwen4-35B, script scout, 20 questions x plain/short, 2 onion engines.
- plain: 20/20, 6.6 notes/run, median 45 s. short: 20/20, 9.6 notes/run, 72 onion notes, median 76 s. 0 notes refused
  by the gate; 20 quotes rejected by the scout as not verbatim.
- Answer-key coverage (draft keys): plain 49%, short 46% of key facts. About 25 output tokens per wall-second: roughly
  a third of a run is Qwen, the rest is network.
- Script vs agent scout (3 questions, short): script 9.3 notes/run, agent 7.0; agent kept no onion notes.

# Audit 2026-12-19

- Clean: network filter, git history (only the noreply identity, fake test secrets), sockets 0600/0700, release
  unchanged since v1.0.0. Fixed: inert gate reports, VM cleanup on SIGTERM/SIGHUP, gate-side stop-list, https-first
  over Tor. Aman's decisions: surface search via SearXNG on WARP is intended; job files on /mnt/shared are fine.

# Search+: wider and faster search, 2026-12-19 (deepscout)

- Onion engines: 5 (Ahmia, VormWeb, Tor66, OnionLand, Excavator), checked live from a Tor VM ("securedrop": 15/15/15/15/10
  results). Rejected: Torch (clone/spam), Haystak (no results without JS), TorDex (directory), DDG/Brave onions (clear-web only).
- Parallel engine search over Tor: 16.8 s -> 2.4 s ("securedrop"), 8.8 s -> 2.9 s (second query).
- Extras inside the scout VM: wheels unpack in 0.6 s; reranker loads in 0.2 s and ranks 53 results in 0.84 s;
  trafilatura used only when it keeps >= 30% of a page. bge-m3 (561 MB) not imported (64 MiB per-file cap kept).
- Search tests: 134 checks. make test: 12 suites PASS.

# Audit 2026-12-20 — four rounds, both repos

- 11 findings, all fixed with tests: gate.md injection from run.json, quote re-check skippable by omitting snapshots,
  llama-server gate missing tool/agent/MCP/static-file flags, relay thread killed by a non-string path, stale-PID kill
  in `stop --force`, export name collisions, layer GC deleting a shared image, CI failure on the 2-core runner, and
  smaller ones (job-name checks, `--model` quoting, unchecked `cd`).
- New: `cachy-dev gc-layers` (dry run by default, fails closed), `make lint` (ruff + shellcheck) in both CIs.
- Host tests: 13 suites, 772 checks PASS (deepscout: 171 search + 32 upgrade checks). KVM regression on AC: 11/11
  groups PASS after the merge (`m5-e2e`, `m2.1`, `probe`, `m3.1`, `m3.2-zlib`, `m4.3-mock`, relay/gate units, gate abort).
- No secrets in either repo or its history; all commits use the noreply identity.
