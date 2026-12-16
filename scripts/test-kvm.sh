#!/usr/bin/env bash
# Local KVM regression suite (not for CI). Needs /dev/kvm, QEMU, images in
# /mnt/shared/AI/vm/cachy-m3 and trust/base-images.json. Runs on AC power only.
# Usage: scripts/test-kvm.sh [OUTDIR]   (default: regression-<timestamp>/, git-ignored runs live under */runs/)
set -uo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
ts=$(date +%Y%m%d-%H%M%S); R=reg-$ts
out=${1:-$root/final-regression-$ts}
base=/mnt/shared/AI/vm/cachy-m3/base-20261216
die() { echo "ABORT: $*" >&2; exit 2; }
[ -w /dev/kvm ] || die "/dev/kvm not writable"
mountpoint -q /mnt/shared || die "/mnt/shared not mounted (no fallback to Linux disk)"
[ -r "$root/trust/base-images.json" ] || die "trust/base-images.json missing"
for ac in /sys/class/power_supply/A*/online; do [ "$(cat "$ac")" = 1 ] || die "not on AC power"; done
avail=$(awk '/MemAvailable/{print int($2/1024)}' /proc/meminfo); [ "$avail" -ge 4096 ] || die "MemAvailable ${avail} MiB < 4096"
mkdir -p "$out"; fail=0
run() { local name=$1 dir=$2; shift 2
  if (cd "$root/$dir" && nice -n 10 "$@") >"$out/$name.txt" 2>&1; then echo "PASS  $name"; else echo "FAIL  $name ($out/$name.txt)"; fail=1; fi; }
[ -d "$root/m3/fixture.git" ] || "$root/m3/make-fixture.sh" >/dev/null || die "fixture.git"
tmp=$(mktemp -d "${TMPDIR:-/tmp}/cachy-kvm.XXXXXX"); trap 'rm -rf "$tmp"' EXIT
run m5-e2e     m5     python3 -I -B -u test_e2e.py runs/$R
run m5-unit    m5     env TMPDIR="$tmp" python3 -I -B test_unit.py
run m2.1-vm    m2     python3 -I -B -u m2.py runs/$R
run m2.1-unit  m2     python3 -I -B m2unit.py runs/$R/checkpoints
run probe      m2     python3 -I -B -u probe.py
run m3.1       m3     env M3_MEM=768M python3 -I -B -u m3.py "$base" runs/$R
run m3.2-zlib  m3/zlib python3 -I -B -u m3z.py "$base" runs/$R
run m4.3-mock  m4     python3 -I -B -u m4.py runs/$R
run relay-unit m4     python3 -I -B relay_unit.py
run gate-unit  m4     env TMPDIR="$tmp" python3 -I -B gate_unit.py
run gate-abort m4     python3 -I -B -u m4live43.py --abort-selftest runs/$R-abort
pgrep -u "$USER" -x qemu-system-x86_64 >/dev/null && echo "WARNING: qemu still running"
[ $fail = 0 ] && echo "KVM REGRESSION: PASS ($out)" || { echo "KVM REGRESSION: FAIL ($out)"; exit 1; }
