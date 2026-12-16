#!/bin/bash
set -euo pipefail
export PATH=/usr/bin LANG=C LC_ALL=C HOME=/home/agent TMPDIR=/tmp
cd /work
ulimit -v 262144
shopt -s nullglob dotglob
homes=(/home/*)
[[ ${#homes[@]} == 1 && ${homes[0]} == /home/agent ]]
if [[ $# -gt 0 ]]; then [[ ! -e "$1" ]]; echo "HOST CANARY absent"; fi
[[ $(id -u) = 0 && -w /etc && -w /tmp ]]
[[ ! -e /mnt/shared && ! -e /root/.ssh && ! -e /home/agent/.ssh && ! -e /run/docker.sock && ! -e /dev/nvidia0 ]]
[[ ! -e /etc/transient && ! -e /work/squares ]]
printf 'VISIBILITY PASS /mnt/shared absent, personal home absent, clean /etc and /work\n'
printf 'CONTEXT uid=%s host=%s kernel=%s pid=%s\n' "$(id -u)" "$(uname -n)" "$(uname -r)" "$$"
printf 'NETNS %s\n' "$(readlink /proc/self/ns/net)"
printf 'UID_MAP '; cat /proc/self/uid_map
interfaces=0
while IFS=: read -r iface counters; do
  [[ -n "$counters" ]] || continue
  [[ "${iface// /}" == lo ]]
  interfaces=$((interfaces+1))
done < /proc/net/dev
[[ $interfaces == 1 ]]
printf 'NETWORK loopback only\n'
echo 'disposable change' > /etc/transient
gcc -O1 -fno-lto -fno-use-linker-plugin -Werror -Wall -o squares squares.c
answer=$(./squares)
[[ "$answer" == 333833500 ]]
echo "COMPILE PASS gcc $(gcc -dumpfullversion) value=$answer"
if [[ -f summary.txt ]]; then
  [[ $(cat summary.txt) == "checked:$answer" ]]
  [[ $(cat history.jsonl) == '{"role":"user","content":"Repeat the sum of squares check."}' ]]
  echo 'RESTORE PASS project record and synthetic chat'
else
  echo "checked:$answer" > summary.txt
  echo '{"role":"user","content":"Repeat the sum of squares check."}' > history.jsonl
  echo 'CHECKPOINT PASS'
fi
printf 'RESULT '; cat summary.txt
printf 'CHAT '; cat history.jsonl
echo 'REPLICA_OK'
