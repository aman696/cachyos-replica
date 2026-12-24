#!/usr/bin/env bash
# `make check`: all offline tests, then the lint. Unlike `make test` and `make lint` it also fails on a warning and on
# anything that was skipped. One after the other: next to clippy a time limit of 20 ms in the tests was missed.
# Usage: scripts/check.sh
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
log=$(mktemp "${TMPDIR:-/tmp}/lint.XXXXXX"); trap 'rm -f "$log"' EXIT
fail=0
"$here/test-host.sh" --strict || fail=1
"$here/lint.sh" 2>&1 | tee "$log" || fail=1
if grep -qE '^(SKIP|warning)' "$log"; then fail=1; fi
if [ $fail = 0 ]; then echo "CHECK: PASS"; else echo "CHECK: FAIL"; exit 1; fi
