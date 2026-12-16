#!/bin/bash
# Milestone-2 guest. Modes: fresh, restore, interrupt, hostile. Export goes out on /dev/ttyS1 only.
set -euo pipefail
trap 'echo "GUEST ERROR line $LINENO: $BASH_COMMAND"' ERR
export PATH=/usr/bin LANG=C LC_ALL=C HOME=/home/agent TMPDIR=/tmp
ulimit -v 262144
cmd=$(cat /proc/cmdline)
[[ $cmd =~ m2\.session=([0-9a-f]+) ]]; sess=${BASH_REMATCH[1]}
[[ $cmd =~ m2\.mode=([a-z]+) ]]; mode=${BASH_REMATCH[1]}
[[ $cmd =~ m2\.canary=([^ ]+) ]]; canary=${BASH_REMATCH[1]}
echo "GUEST session=$sess mode=$mode host=$(uname -n) kernel=$(uname -r)"
shopt -s nullglob dotglob
homes=(/home/*); [[ ${#homes[@]} == 1 && ${homes[0]} == /home/agent ]]
[[ ! -e "$canary" && ! -e /mnt/shared && ! -e /root/.ssh && ! -e /dev/nvidia0 && ! -e /dev/vda && ! -e /dev/sda ]]
echo "HOST CANARY absent; no disk, no shared drive"
cd /work/project
[[ ! -e secrets.env ]]
files=(*); echo "PROJECT ${files[*]}"
[[ ! -e /etc/transient && ! -e /work/project/squares && ! -d /work/out ]]
echo "CLEAN no residue from earlier VMs"
echo 'disposable change' > /etc/transient
gcc -O1 -fno-lto -fno-use-linker-plugin -Werror -Wall -o squares squares.c
answer=$(./squares); [[ $answer == 333833500 ]]
echo "COMPILE PASS value=$answer"
mkdir -p /work/out
line='{"role":"user","content":"Repeat the sum of squares check."}'
if [[ $mode == fresh ]]; then
  [[ ! -e /work/state ]]
  runs=1; : > /work/out/history.jsonl
else
  [[ -f /work/state/summary.txt && -f /work/state/history.jsonl ]]
  prev=$(cat /work/state/summary.txt)
  [[ $prev =~ ^checked:333833500\ runs=([0-9]+)$ ]]; runs=$((BASH_REMATCH[1]+1))
  n=0; while IFS= read -r l; do [[ $l == "$line" ]]; n=$((n+1)); done < /work/state/history.jsonl
  [[ $n == $((runs-1)) ]]
  echo "RESTORE PASS previous runs=$((runs-1)) history lines=$n"
  cat /work/state/history.jsonl > /work/out/history.jsonl
fi
echo "checked:$answer runs=$runs" > /work/out/summary.txt
echo "$line" >> /work/out/history.jsonl
echo "STATE runs=$runs"
stty -F /dev/ttyS1 raw -echo
exec 3>/dev/ttyS1
emit() { local size h; size=$(wc -c < "$1"); h=$(sha256sum "$1"); h=${h%% *}
  printf 'FILE %s %s %s\n' "$2" "$size" "$h" >&3; base64 -w 76 "$1" >&3; printf 'ENDFILE\n' >&3; }
printf 'M2EXPORT v1 session=%s\n' "$sess" >&3
case $mode in
  hostile)
    echo pwned > /tmp/x; emit /tmp/x ../escape
    emit /tmp/x .bashrc
    head -c 70000 /dev/zero > /tmp/big; emit /tmp/big summary.txt
    printf 'FILE history.jsonl 5 %s\naGVsbG8=\nENDFILE\n' 0000000000000000000000000000000000000000000000000000000000000000 >&3
    printf 'END 4\n' >&3 ;;
  interrupt)
    emit /work/out/summary.txt summary.txt
    exec 3>&-
    echo EXPORT_PAUSED; sleep 60 ;;
  *)
    emit /work/out/summary.txt summary.txt
    emit /work/out/history.jsonl history.jsonl
    printf 'END 2\n' >&3 ;;
esac
exec 3>&-
echo "EXPORT SENT"
echo REPLICA_OK
