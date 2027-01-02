#!/usr/bin/env bash
# Host-only unit tests: no KVM, images, network, real pacman db or credentials.
# Safe for CI. Usage: scripts/test-host.sh [--strict]
# What a machine cannot run is a SKIP line, and a warning in a test that passes is a WARN line; the last line counts both.
# --strict (`make check`) fails on them. Not here, because they need KVM, Tor, WARP or a model: vm/test_e2e.py,
# scripts/test-kvm.sh, test-net-vm.sh, test-tor-window.py, and test-injection-kestrel.py without --dry.
set -uo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
strict=0; [ "${1:-}" = --strict ] && strict=1
tmp=$(mktemp -d "${TMPDIR:-/tmp}/cachy.XXXXXX")   # short: a test makes Unix sockets in it, and their paths end at 107 bytes
trap 'rm -rf "$tmp"' EXIT
export TMPDIR=$tmp
export CACHY_TRUST=${CACHY_TRUST:-$root/trust/base-images.example.json}
fail=0 total=0 skips=0 warns=0
skip() {  # skip NAME REASON
  printf 'SKIP  %-24s %s\n' "$1" "$2"; skips=$((skips + 1))
  [ $strict = 0 ] || fail=1
}
run() {  # run NAME DIR CMD...
  local name=$1 dir=$2 log="$tmp/$1.log" n line; shift 2
  if ! (cd "$root/$dir" && "$@") >"$log" 2>&1; then
    printf 'FAIL  %-24s see below\n' "$name"; grep -vE '^(PASS|ok |    ok |# Subtest)|\.\.\. ok$' "$log" | tail -30 | sed 's/^/      /'; fail=1; return
  fi
  # one check is a PASS line (Python), an "ok 1 - ..." line (node) or one of cargo's "N passed"
  n=$(awk '/^PASS/ || /^ok [0-9]+ / {n++} /^test result: / {cargo += $4; c = 1} END {print c ? cargo : n + 0}' "$log")
  if [ "$n" = 0 ]; then printf 'FAIL  %-24s it ran no checks\n' "$name"; fail=1; return; fi
  total=$((total + n))
  printf 'PASS  %-24s %s checks%s\n' "$name" "$n" "$(sed -nE 's/^test result: .* ([1-9][0-9]*) ignored.*/, \1 ignored (live tests)/p' "$log")"
  while IFS= read -r line; do skip "$name" "$line"; done < <(grep -E '^(SKIP|skipped:) |^ok .* # SKIP' "$log" | sed -E 's/^(SKIP|skipped:) //' | cut -c1-160)
  while IFS= read -r line; do
    printf 'WARN  %-24s %s\n' "$name" "$line"; warns=$((warns + 1)); [ $strict = 0 ] || fail=1
  done < <(grep -E '^warning(:|\[)|Warning: ' "$log" | cut -c1-240)
}
# Python hides most warnings unless asked. Sockets and files that a test leaves open to its end are not worth a line.
py="python3 -I -B -W default -W ignore::ResourceWarning"
# shellcheck disable=SC2086  # $py and $fixture are commands with arguments
{
run relay-unit        vm/relay               $py relay_unit.py
run gate-unit         vm/relay               $py gate_unit.py
# cachy's unit tests use a 2-CPU sample manifest and cachy keeps one host core free, so they need >= 3 cores.
# On smaller hosts (2-core CI runners) they run under a CPU fixture that simulates 4 cores (scripts/cpu_fixture.py);
# on larger hosts they run natively AND under the fixture, so the fixture itself stays tested.
fixture="$py $root/scripts/cpu_fixture.py 4"
if [ "$(nproc)" -ge 3 ]; then
  run cachy-unit        vm                     $py test_unit.py
fi
run cachy-unit-cpu4   vm                     $fixture test_unit.py
# needs >= 3 cores for the same reason
run tor-window-unit   vm                     $fixture test_tor_window.py
run net-unit          net                    $py test_net.py
run kestrel-watch     scripts                $py test_kestrel_watch.py
run kestrel-schedule  scripts                $py test_kestrel_schedule.py
run kestrel-schedule-core scripts            $py test_kestrel_schedule_core.py
run light-ocr         scripts                $py test_light_ocr.py
run strata-cache      scripts                $py test_strata_cache.py
run injection-selftest scripts              $py test-injection-kestrel.py --dry
if [ -f "$root/search/scout.py" ]; then
  for t in search upgrades redteam; do run "search-$t" search $py "tests/test_$t.py"; done
else
  skip 'search-*' "search/ (the deepscout submodule) is not checked out; run: git submodule update --init"
fi
}
if command -v node >/dev/null; then
  # --test-force-exit (Node 22 or newer): a failed test can leave a stream open, and node would then wait for ever
  run gui-screen      tui/src/gui/page/dev   timeout 120 node --test-force-exit --test-reporter=tap screen.test.js
  run gui-voice       tui/src/gui/page/dev   timeout 120 node --test-force-exit --test-reporter=tap voice.test.js
  run gui-terminal    tui/src/gui/page/dev   timeout 120 node --test-force-exit --test-reporter=tap terminal.test.js
else
  skip gui-screen "node is not installed"
  skip gui-voice "node is not installed"
  skip gui-terminal "node is not installed"
fi
if command -v cargo >/dev/null; then
  run kestrel-tui     tui                    cargo test --offline -- --show-output   # shows the "skipped:" lines of tests
  if command -v pdftotext >/dev/null; then
    run kestrel-pdf   tui                    cargo test --offline live_pdf -- --ignored
  else
    skip kestrel-pdf "pdftotext (poppler) is not installed"
  fi
else
  skip kestrel-tui "cargo is not installed"
fi
result=PASS; [ $fail = 0 ] || result=FAIL
echo "HOST TESTS: $result, $total checks$([ $skips = 0 ] || echo ", $skips skipped")$([ $warns = 0 ] || echo ", $warns warning(s)")"
exit $fail
