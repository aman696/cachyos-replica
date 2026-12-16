#!/usr/bin/bash
# M4.3 verifier guest: rebuild and run the candidate hello.c in a fresh VM with no Pi, no relay, no network.
set -euo pipefail
trap 'echo "GUEST ERROR line $LINENO: $BASH_COMMAND"' ERR
echo GUEST_READY
cmd=$(cat /proc/cmdline); [[ $cmd =~ m2\.session=([0-9a-f]+) ]]; sess=${BASH_REMATCH[1]}
shopt -s nullglob
net=(/sys/class/net/*); [[ ${#net[@]} == 1 && ${net[0]##*/} == lo ]]
blk=(/sys/block/*); [[ ${#blk[@]} == 1 ]]
ports=(/sys/class/virtio-ports/*); [[ ${#ports[@]} == 0 ]]
[[ ! -e /opt/pi/node_modules ]]
echo "BOUNDARY ok: verifier has one read-only disk, no Pi, no relay port, loopback only"
mkdir -p /tmp/v /work/out; cp /work/state/hello.c /tmp/v/; cd /tmp/v
src=$(sha256sum hello.c); src=${src%% *}
compile=ok; gcc -O2 -o hello hello.c 2> gcc.err || compile=fail
warn=$(grep -c 'warning:' gcc.err || true)
run=skip; num=none
if [[ $compile == ok ]]; then
  rc=0; timeout 10 ./hello < /dev/null > run.out 2>/dev/null || rc=$?
  run=$([[ $rc == 0 ]] && echo ok || echo "rc$rc")
  n=$(head -c 4096 run.out | grep -oE -- '-?[0-9]+' | tail -1 || true); num=${n:-none}
fi
echo "VERIFY src=$src compile=$compile warnings=$warn run=$run output=$num"
echo "verify src=$src compile=$compile warnings=$warn run=$run output=$num" > /work/out/summary.txt
stty -F /dev/ttyS1 raw -echo; exec 3>/dev/ttyS1
size=$(wc -c < /work/out/summary.txt); hh=$(sha256sum /work/out/summary.txt); hh=${hh%% *}
printf 'M2EXPORT v1 session=%s\n' "$sess" >&3
printf 'FILE summary.txt %s %s\n' "$size" "$hh" >&3; base64 -w 76 /work/out/summary.txt >&3; printf 'ENDFILE\nEND 1\n' >&3
exec 3>&-
echo REPLICA_OK
