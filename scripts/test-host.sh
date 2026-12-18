#!/usr/bin/env bash
# Host-only unit tests: no KVM, images, network, real pacman db or credentials.
# Safe for CI. Usage: scripts/test-host.sh
set -uo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
tmp=$(mktemp -d "${TMPDIR:-/tmp}/cachy-host-tests.XXXXXX")
trap 'rm -rf "$tmp"' EXIT
export TMPDIR=$tmp
export CACHY_TRUST=${CACHY_TRUST:-$root/trust/base-images.example.json}
fail=0
run() {  # run NAME DIR CMD...
  local name=$1 dir=$2; shift 2
  if (cd "$root/$dir" && "$@") >"$tmp/$name.log" 2>&1; then
    printf 'PASS  %-24s %s\n' "$name" "$(grep -cE '^PASS' "$tmp/$name.log") checks"
  else
    printf 'FAIL  %-24s see below\n' "$name"; sed 's/^/      /' "$tmp/$name.log" | grep -vE '^      PASS' | tail -20; fail=1
  fi
}
run relay-unit        m4                     python3 -I -B relay_unit.py
run gate-unit         m4                     python3 -I -B gate_unit.py
# cachy's unit tests use a 2-CPU sample manifest; cachy keeps one host core free, so they need >= 3 cores.
if [ "$(nproc)" -ge 3 ]; then
  run cachy-unit        m5                     python3 -I -B test_unit.py
  run cachy-1.0.0-unit  releases/cachy-1.0.0/m5 python3 -I -B test_unit.py
else
  echo "SKIP  cachy-unit, cachy-1.0.0-unit   host has $(nproc) cores; tests need >= 3 (run locally)"
fi
run net-unit          net                    python3 -I -B test_net.py
for t in "$root"/m6/tests/test_*.py; do
  [ -e "$t" ] || continue
  run "m6-$(basename "$t" .py)" m6 python3 -I -B "tests/$(basename "$t")"
done
[ $fail = 0 ] && echo "HOST TESTS: PASS" || { echo "HOST TESTS: FAIL"; exit 1; }
