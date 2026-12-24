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
run relay-unit        vm/relay               python3 -I -B relay_unit.py
run gate-unit         vm/relay               python3 -I -B gate_unit.py
# cachy's unit tests use a 2-CPU sample manifest and cachy keeps one host core free, so they need >= 3 cores.
# On smaller hosts (2-core CI runners) they run under a CPU fixture that simulates 4 cores (scripts/cpu_fixture.py);
# on larger hosts they run natively AND under the fixture, so the fixture itself stays tested.
fixture="python3 -I -B $root/scripts/cpu_fixture.py 4"
if [ "$(nproc)" -ge 3 ]; then
  run cachy-unit        vm                     python3 -I -B test_unit.py
fi
# shellcheck disable=SC2086  # $fixture is a command with arguments
run cachy-unit-cpu4   vm                     $fixture test_unit.py
# shellcheck disable=SC2086  # needs >= 3 cores for the same reason
run tor-window-unit   vm                     $fixture test_tor_window.py
run net-unit          net                    python3 -I -B test_net.py
run kestrel-watch     scripts                python3 -I -B test_kestrel_watch.py
run kestrel-schedule  scripts                python3 -I -B test_kestrel_schedule.py
run kestrel-schedule-core scripts            python3 -I -B test_kestrel_schedule_core.py
run light-ocr         scripts                python3 -I -B test_light_ocr.py
if command -v cargo >/dev/null && [ -f "$root/tui/Cargo.toml" ]; then
  if (cd "$root/tui" && cargo test --offline) >"$tmp/kestrel-tui.log" 2>&1; then
    printf 'PASS  %-24s %s\n' "kestrel-tui" "$(grep -cE '\.\.\. ok$' "$tmp/kestrel-tui.log") checks"
  else
    printf 'FAIL  %-24s see below\n' "kestrel-tui"; tail -20 "$tmp/kestrel-tui.log" | sed 's/^/      /'; fail=1
  fi
fi
if [ -f "$root/search/scout.py" ]; then
  for t in search upgrades redteam; do
    run "search-$t" search python3 -I -B "tests/test_$t.py"
  done
else
  echo "SKIP  search-*                 search/ (the deepscout submodule) is not checked out; run: git submodule update --init"
fi
[ $fail = 0 ] && echo "HOST TESTS: PASS" || { echo "HOST TESTS: FAIL"; exit 1; }
