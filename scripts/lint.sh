#!/usr/bin/env bash
# Lint the live code: ruff (pyflakes + syntax errors only, no style rules) and shellcheck (warnings and up),
# and clippy for tui/ when cargo has it.
# Not linted on purpose: m2/, m3/, mini/, m4/*.sh (milestone runner scripts), final-regression*/, results/, research/ (records of passed milestones, kept as run),
# releases/ (frozen), search/ (deepscout lints itself), m6/workloads/ (discovery fixtures: their exact file accesses are
# what the tests measure). Usage: scripts/lint.sh   (needs ruff and shellcheck on PATH)
set -uo pipefail
cd "$(dirname "$0")/.." || exit 1
fail=0
for t in ruff shellcheck; do command -v "$t" >/dev/null || { echo "lint: $t not found"; exit 2; }; done
ruff check --select F,E9 --exclude m6/workloads m4 m5 m6 net scripts || fail=1
mapfile -t sh < <(git ls-files 'm5/*.sh' 'm6/*.sh' 'm6/probe/*.sh' 'm6/trace/*.sh' 'net/*.sh' 'scripts/*.sh' 'bin/*' | grep -v '^m6/workloads/' |
                  while read -r f; do [[ $(head -c 64 "$f") =~ ^#!.*(ba)?sh ]] && echo "$f"; done)
shellcheck -S warning "${sh[@]}" || fail=1
rust=""
if cargo clippy --version >/dev/null 2>&1; then
  rust=" + clippy"
  cargo clippy -q --offline --manifest-path tui/Cargo.toml --all-targets -- -D warnings || fail=1
fi
[ "$fail" = 0 ] && echo "LINT: PASS (ruff + shellcheck on ${#sh[@]} shell file(s)$rust)" || echo "LINT: FAIL"
exit "$fail"
