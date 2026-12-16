# Benchmarks

## Methodology

- AC power only, `nice -n 10`; guard samples every 5 s: MemAvailable ≥ 1.5 GiB, commit/swap headroom ≥ 2 GiB, free VRAM ≥ 300 MiB. A trip stops the engine and fails the cell. Failed sizes are never retried.
- Model benchmarks: 1 warm-up + 5 measured trials per cell, fresh random nonce per trial (defeats prompt caching), thinking off, ≥ 256 generated tokens (320 requested), native and relay interleaved. Reported value = median. Prompt size calibrated in chars/token (5.713).
- Idle cost: 60 s sampling of QEMU CPU and PSS (`/proc/<pid>/smaps_rollup`) after boot.
- Raw data: `m4/runs/*/` (local only). Summaries below are copied from `RESULTS.md`.

## Model relay overhead (M4.2, M4.3; Qwen4-35B-A3B UD-IQ3_XXS, local)

| Prompt | Native TTFT / prefill / decode | Relay TTFT / prefill / decode |
|---|---|---|
| short | 0.42 s / – / 86.0 tok/s | 0.43 s / – / 80.0 tok/s |
| 10.6K | 5.18 s / 2042 / 97.8 | 5.19 s / 2033 / 102.4 |
| 15K | 6.96 s / 2162 / 105.8 | 6.88 s / 2183 / 110.7 (5/5) |
| 64K | 29.75 s / 2151 / 92.0 | 29.55 s / 2163 / 90.0 (4/5) |
| 119K | 56.33 s / 2122 / 90.1 | 56.62 s / 2109 / 88.1 (3/5, guard trip) |

Prefill overhead ≈ 0.5–1 %; decode differences of ±5 % change sign between runs (noise).

## cachy 1.0 session cost (M5)

| Measure | Value |
|---|---|
| Boot (incl. 0.9 s image hash) | 1.8–2.0 s |
| Idle QEMU, C session (1 GiB) | 1.3–2.0 % CPU, PSS ≈ 222 MiB |
| Idle QEMU, Pi + relay (1.5 GiB) | PSS ≈ 546 MiB |
| Supervisor | 0 % CPU, RSS ≈ 32 MiB |
| New 1 GiB workspace on disk | 17 MiB |
| Checkpoint / history | 1–2 MiB / ≈ 8 KiB per conversation |
| Live checkpoint freeze | ≈ 1.6 s |

M6 benchmarks: [m6.md](m6.md).

