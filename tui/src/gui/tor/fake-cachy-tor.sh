#!/bin/sh
# Stands in for bin/cachy-tor in the tests: no VM. The folder above bin/ holds how it behaves (kind) and what it did (log).
d=${0%/bin/*}
kind=$(cat "$d/kind")
if [ "$1" = check ]; then
  echo check >>"$d/log"
  cat "$d/check"
  grep -q '"ready":true' "$d/check"
  exit
fi
echo $$ >"$d/pid"
echo "start $*" >>"$d/log"
case $kind in stubborn) trap '' TERM ;; sleepy) trap 'echo term >>"$d/log"; exit' TERM ;; esac
echo '{"state":"starting","text":"Booting"}'
case $kind in
  dead) exit 1 ;;
  error) echo '{"state":"error","text":"No room for the VM"}'; exit 1 ;;
  slow) sleep 1 ;;
  silent) while read -r l; do :; done; exit ;;
  noisy) echo 'not JSON'; echo '{"state":7}'; echo '[]'; echo '{"state":"ready","socket":"relative"}' ;;
esac
echo "{\"state\":\"ready\",\"socket\":\"$d/s.sock\",\"width\":1280,\"height\":800}"
while read -r l; do
  echo "$l" >>"$d/log"
  case $kind in
    crash) exit 3 ;;
    long) head -c 100000 /dev/zero | tr '\0' x ;;
    odd) echo '{"state":"open","url":"javascript:alert(1)"}' ;;
  esac
done
while [ "$kind" = stubborn ] || [ "$kind" = sleepy ]; do sleep 0.05; done
sleep 0.1
echo end >>"$d/log"
echo '{"state":"ended"}'
