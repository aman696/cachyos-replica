#!/usr/bin/env bash
# Lint the live code: ruff (pyflakes + syntax errors only, no style rules) and shellcheck (warnings and up),
# and clippy for tui/ when cargo has it. search/ is not covered here: deepscout lints itself (search/lint.sh).
# Scripts without a file extension are picked by their #! line, because ruff only finds *.py by itself.
# Usage: scripts/lint.sh   (needs ruff and shellcheck on PATH)
set -uo pipefail
shopt -s nullglob
cd "$(dirname "$0")/.." || exit 1
fail=0
for t in ruff shellcheck; do command -v "$t" >/dev/null || { echo "lint: $t not found"; exit 2; }; done
sh=(); py=()
for f in vm/*.sh net/*.sh scripts/* bin/*; do
  [ -f "$f" ] || continue
  first=; IFS= read -r first < "$f" || true
  if [[ $first =~ ^#!.*python ]]; then [[ $f == *.py ]] || py+=("$f")
  elif [[ $f == *.sh || $first =~ ^#!.*(ba)?sh ]]; then sh+=("$f"); fi
done
ruff check --select F,E9 vm net scripts "${py[@]}" || fail=1
shellcheck -S warning "${sh[@]}" || fail=1
rust=""
if cargo clippy --version >/dev/null 2>&1; then
  rust=" + clippy"
  cargo clippy -q --offline --manifest-path tui/Cargo.toml --all-targets -- -D warnings || fail=1
else
  echo "SKIP  clippy: cargo clippy is not installed"; rust=", clippy skipped"
fi
[ "$fail" = 0 ] && echo "LINT: PASS (ruff + ${#py[@]} extensionless python script(s), shellcheck on ${#sh[@]} shell file(s)$rust)" || echo "LINT: FAIL"
exit "$fail"
