#!/usr/bin/bash
# M3.2 guest: build upstream zlib 1.4 offline and run its own tests. Modes: build | change | verify.
set -euo pipefail
trap 'echo "GUEST ERROR line $LINENO: $BASH_COMMAND"' ERR
echo GUEST_READY
cmd=$(cat /proc/cmdline)
[[ $cmd =~ m2\.session=([0-9a-f]+) ]]; sess=${BASH_REMATCH[1]}
[[ $cmd =~ m2\.mode=([a-z]+) ]]; mode=${BASH_REMATCH[1]}
[[ $cmd =~ m2\.canary=([^ ]+) ]]; canary=${BASH_REMATCH[1]}
[[ $cmd =~ m3\.srcsha=([0-9a-f]{64}) ]]; srcsha=${BASH_REMATCH[1]}
echo "GUEST session=$sess mode=$mode host=$(uname -n) kernel=$(uname -r) uid=$(id -u) cpus=$(nproc)"
shopt -s nullglob
[[ ! -e "$canary" && ! -e /mnt/shared && ! -e /home/aman ]]
net=(/sys/class/net/*); [[ ${#net[@]} == 1 && ${net[0]##*/} == lo ]]
nv=(/dev/nvidia* /dev/dri/*); [[ ${#nv[@]} == 0 ]]
blk=(/sys/block/*); [[ ${#blk[@]} == 1 && ${blk[0]##*/} == vda && $(cat /sys/block/vda/ro) == 1 ]]
echo "BOUNDARY ok: loopback only, no GPU, one read-only disk"

# source: verify the upstream tarball again inside the guest, then unpack on the disposable overlay
got=$(sha256sum /work/src/zlib-1.4.tar.gz | cut -d' ' -f1); [[ $got == "$srcsha" ]]
echo "SOURCE zlib-1.4.tar.gz sha256 ok"
mkdir -p /build
cd /build
tar --no-same-owner -xzf /work/src/zlib-1.4.tar.gz   # as root, tar would keep upstream uid 501
cd zlib-1.4
export GIT_AUTHOR_NAME=m3 GIT_AUTHOR_EMAIL=m3@example.invalid GIT_COMMITTER_NAME=m3 GIT_COMMITTER_EMAIL=m3@example.invalid
export GIT_AUTHOR_DATE=2026-12-16T00:00:00Z GIT_COMMITTER_DATE=2026-12-16T00:00:00Z
git init -q -b main .
git add -A
git -c commit.gpgsign=false commit -q -m "upstream zlib 1.4"
[[ -z $(git status --porcelain) ]]
patched=0
if [[ -s /work/state/change.patch ]]; then git apply /work/state/change.patch; patched=1; echo "CARRIED reviewed change: $(git diff --stat | tail -1)"; fi
if [[ $mode == change ]]; then
  [[ $patched == 0 && -s /work/proposal/change.patch ]]
  git apply /work/proposal/change.patch; patched=1; echo "CHANGE made in this VM: $(git diff --stat | tail -1)"
fi

# record the source change now: configure rewrites tracked files (Makefile, zconf.h)
mkdir -p /work/out
git diff > /work/out/change.patch

t0=$(date +%s.%N)
./configure > /tmp/configure.log 2>&1 || { tail -20 /tmp/configure.log; false; }
make -j"$(nproc)" > /tmp/make.log 2>&1 || { tail -30 /tmp/make.log; false; }
t1=$(date +%s.%N)
make test > /tmp/test.log 2>&1 || { cat /tmp/test.log; false; }
t2=$(date +%s.%N)
grep -q '\*\*\* zlib test OK \*\*\*' /tmp/test.log; grep -q '\*\*\* zlib shared test OK \*\*\*' /tmp/test.log
grep -E 'zlib version|zlib test OK|zlib shared test OK|approved change' /tmp/test.log | sed 's/^[[:space:]]*/TEST /'
change_line=no; grep -q 'approved change: level 9 round trip ok' /tmp/test.log && change_line=yes
printf 'TIMING configure+make %.1f s, make test %.1f s\n' "$(echo "$t1 - $t0" | python3 -c 'print(eval(input()))')" "$(echo "$t2 - $t1" | python3 -c 'print(eval(input()))')"
so=$(readlink -f libz.so)
h() { sha256sum "$1" | cut -d' ' -f1; }
liba=$(h libz.a); libso=$(h "$so"); ex=$(h example); mg=$(h minigzip)
echo "HASHES libz.a=$liba ${so##*/}=$libso example=$ex minigzip=$mg"

runs=1; [[ -f /work/state/summary.txt ]] && { [[ $(cat /work/state/summary.txt) =~ runs=([0-9]+) ]]; runs=$((BASH_REMATCH[1]+1)); }
echo "zlib=1.4 src=$srcsha patched=$patched tests=static+shared change_line=$change_line liba=$liba libso=$libso example=$ex minigzip=$mg runs=$runs" > /work/out/summary.txt
{ [[ -f /work/state/history.jsonl ]] && cat /work/state/history.jsonl; printf '{"run":%d,"mode":"%s","patched":%d}\n' "$runs" "$mode" "$patched"; } > /work/out/history.jsonl
stty -F /dev/ttyS1 raw -echo
exec 3>/dev/ttyS1
emit() { local size hh; size=$(wc -c < "$1"); hh=$(sha256sum "$1"); hh=${hh%% *}
  printf 'FILE %s %s %s\n' "$2" "$size" "$hh" >&3; base64 -w 76 "$1" >&3; printf 'ENDFILE\n' >&3; }
printf 'M2EXPORT v1 session=%s\n' "$sess" >&3
for f in summary.txt history.jsonl change.patch; do emit /work/out/$f $f; done
printf 'END 3\n' >&3
exec 3>&-
echo "EXPORT SENT"
echo REPLICA_OK
