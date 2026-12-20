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
# cachy's unit tests use a 2-CPU sample manifest and cachy keeps one host core free, so they need >= 3 cores.
# On smaller hosts (2-core CI runners) they run under a CPU fixture that simulates 4 cores (scripts/cpu_fixture.py);
# on larger hosts they run natively AND under the fixture, so the fixture itself stays tested.
fixture="python3 -I -B $root/scripts/cpu_fixture.py 4"
if [ "$(nproc)" -ge 3 ]; then
  run cachy-unit        m5                     python3 -I -B test_unit.py
  run cachy-1.0.0-unit  releases/cachy-1.0.0/m5 python3 -I -B test_unit.py
fi
run cachy-unit-cpu4       m5                      $fixture test_unit.py
run cachy-1.0.0-unit-cpu4 releases/cachy-1.0.0/m5 $fixture test_unit.py
run net-unit          net                    python3 -I -B test_net.py
run jsfetch-unit      net                    python3 -I -B test_jsfetch.py
run harness-unit      m5                     python3 -I -B test_harness.py
run ask-unit          m5                     python3 -I -B test_ask.py
if command -v cargo >/dev/null && [ -f "$root/tui/Cargo.toml" ]; then
  if (cd "$root/tui" && cargo test --offline) >"$tmp/rust-tui.log" 2>&1; then
    printf 'PASS  %-24s %s\n' "rust-tui" "$(grep -cE '\.\.\. ok$' "$tmp/rust-tui.log") checks"
  else
    printf 'FAIL  %-24s see below\n' "rust-tui"; tail -20 "$tmp/rust-tui.log" | sed 's/^/      /'; fail=1
  fi
fi
if [ -f "$root/search/scout.py" ]; then
run search-unit       search                 python3 -I -B tests/test_search.py
else
  echo "SKIP  search-unit              search/ is the private deepscout submodule; not checked out here (git submodule update --init)"
fi
for t in "$root"/m6/tests/test_*.py; do
  [ -e "$t" ] || continue
  run "m6-$(basename "$t" .py)" m6 python3 -I -B "tests/$(basename "$t")"
done
[ $fail = 0 ] && echo "HOST TESTS: PASS" || { echo "HOST TESTS: FAIL"; exit 1; }
