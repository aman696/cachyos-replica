#!/bin/sh
# Rebuild m3/fixture.git from m3/fixture-src with fixed metadata.
# The resulting commit must equal the hash in m3/PIN.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
out=${1:-"$here/fixture.git"}
[ -e "$out" ] && { echo "exists: $out (remove it first)" >&2; exit 1; }
cp -r "$here/fixture-src" "$out"
cd "$out"
export GIT_AUTHOR_NAME=fixture GIT_AUTHOR_EMAIL=fixture@example.invalid
export GIT_COMMITTER_NAME=fixture GIT_COMMITTER_EMAIL=fixture@example.invalid
export GIT_AUTHOR_DATE='1797379200 +0000' GIT_COMMITTER_DATE='1797379200 +0000'
git -c init.defaultBranch=master init -q
git add -A
git -c commit.gpgsign=false commit -q -m 'tally fixture v1'
got=$(git rev-parse HEAD); want=$(cat "$here/PIN")
[ "$got" = "$want" ] || { echo "hash mismatch: $got != $want" >&2; exit 1; }
echo "fixture.git OK $got"
