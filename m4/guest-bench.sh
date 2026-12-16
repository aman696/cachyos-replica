#!/usr/bin/bash
# M4.2 guest: run the same benchmark client through the relay.
set -euo pipefail
trap 'echo "GUEST ERROR line $LINENO: $BASH_COMMAND"' ERR
echo GUEST_READY
cmd=$(cat /proc/cmdline); [[ $cmd =~ m2\.session=([0-9a-f]+) ]]; sess=${BASH_REMATCH[1]}
sized=; if [[ $cmd =~ m4\.chars=([0-9]+),([0-9]+) ]]; then sized=1; chars=${BASH_REMATCH[1]}; nrun=${BASH_REMATCH[2]}
else [[ $cmd =~ m4\.n=([0-9]+),([0-9]+) ]]; ns=${BASH_REMATCH[1]}; nl=${BASH_REMATCH[2]}; fi
shopt -s nullglob; net=(/sys/class/net/*); [[ ${#net[@]} == 1 && ${net[0]##*/} == lo ]]
python3 - <<'PY'
import fcntl, socket, struct
s = socket.socket(); ifr = struct.pack('16sH', b'lo', 0)
flags = struct.unpack('16sH', fcntl.ioctl(s, 0x8913, ifr))[1]
fcntl.ioctl(s, 0x8914, struct.pack('16sH', b'lo', flags | 1))
PY
python3 /work/relay_guest.py > /tmp/relay.log 2>&1 &
for i in $(seq 50); do curl -s -m 1 -o /dev/null http://127.0.0.1:8095/v1/models && break; sleep 0.1; done
echo "BOUNDARY ok: loopback only; relay up"
if [[ -n $sized ]]; then python3 /work/bench_client.py sized http://127.0.0.1:8095/v1 relay "$chars" "$nrun"
else python3 /work/bench_client.py http://127.0.0.1:8095/v1 relay "$ns" "$nl"; fi
mkdir -p /work/out; echo "bench=done" > /work/out/summary.txt
echo REPLICA_OK
