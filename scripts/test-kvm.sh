#!/usr/bin/env bash
# Local KVM regression suite (not for CI). Needs /dev/kvm, QEMU, the base images in $CACHY_IMAGES
# (default /mnt/shared/AI/vm/cachy-m3) and their trust file in $CACHY_TRUST (default trust/base-images.json).
# Runs on AC power only. Usage: scripts/test-kvm.sh [OUTDIR]   (default: runs/regression-<timestamp>/, git-ignored)
set -uo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
out=$(realpath -m -- "${1:-$root/runs/regression-$(date +%Y%m%d-%H%M%S)}")
export CACHY_IMAGES=${CACHY_IMAGES:-/mnt/shared/AI/vm/cachy-m3}
export CACHY_TRUST=${CACHY_TRUST:-$root/trust/base-images.json}
die() { echo "ABORT: $*" >&2; exit 2; }
[ -w /dev/kvm ] || die "/dev/kvm not writable"
mountpoint -q /mnt/shared || die "/mnt/shared not mounted (no fallback to Linux disk)"
[ -d "$CACHY_IMAGES" ] || die "image folder $CACHY_IMAGES missing"
[ -r "$CACHY_TRUST" ] || die "trust file $CACHY_TRUST missing"
[ ! -e "$out/e2e" ] || die "$out/e2e already exists; choose a new OUTDIR"
for ac in /sys/class/power_supply/A*/online; do [ "$(cat "$ac")" = 1 ] || die "not on AC power"; done
avail=$(awk '/MemAvailable/{print int($2/1024)}' /proc/meminfo); [ "$avail" -ge 4096 ] || die "MemAvailable ${avail} MiB < 4096"
mkdir -p "$out"; fail=0
run() { local name=$1 dir=$2; shift 2
  if (cd "$root/$dir" && nice -n 10 "$@") >"$out/$name.txt" 2>&1; then echo "PASS  $name"; else echo "FAIL  $name ($out/$name.txt)"; fail=1; fi; }
tmp=$(mktemp -d "${TMPDIR:-/tmp}/cachy-kvm.XXXXXX"); trap 'rm -rf "$tmp"' EXIT
run cachy-e2e  vm       python3 -I -B -u test_e2e.py "$out/e2e"
run cachy-unit vm       env TMPDIR="$tmp" python3 -I -B test_unit.py
run relay-unit vm/relay python3 -I -B relay_unit.py
run gate-unit  vm/relay env TMPDIR="$tmp" python3 -I -B gate_unit.py
pgrep -u "$USER" -f qemu-system-x86_64 >/dev/null && echo "WARNING: qemu still running"
[ $fail = 0 ] && echo "KVM REGRESSION: PASS ($out)" || { echo "KVM REGRESSION: FAIL ($out)"; exit 1; }
