#!/usr/bin/bash
# Guest-side driver: mount the base disk a second time (read-only, same superblock as the overlay lower),
# run the probe around the workload, then print a coverage table. Output is compact (fits cachy exec's tail).
set -u
here=$(cd "$(dirname "$0")" && pwd)
dev=""; for s in /sys/block/vd*/serial; do [[ $(cat "$s") == base ]] && dev=/dev/$(basename "$(dirname "$s")"); done
[[ -n $dev ]] || { echo "PROBE no base disk"; exit 1; }
mkdir -p /mnt/lowerprobe /tmp/fp/w /tmp/fp/out; rm -f /tmp/fp/expect.txt
mount -o ro,noload "$dev" /mnt/lowerprobe || { echo "PROBE second mount failed"; exit 1; }
echo "PROBE kernel $(uname -r); base $dev; root fs $(stat -f -c %T /); lower fs $(stat -f -c %T /mnt/lowerprobe)"
"$here/fanotify_probe" /mnt/lowerprobe /tmp/fp/out -- bash "$here/workload.sh"
printf '%-18s %-40s %-4s %-28s %-28s %-28s\n' CASE PATH EXP g1-lower-fs g2-overlay-fs g3-overlay-mnt
while read -r name path exp; do
  row=""
  for g in 1 2 3; do
    hit=$(awk -v p="$path" -v q="/mnt/lowerprobe$path" '{f=$1; $1=""; sub(/^ /,""); if ($0==p || $0==q || index($0, p"/")==1 || index($0, q"/")==1) {print f":"$0; exit}}' /tmp/fp/out/g$g.txt)
    [[ -z $hit ]] && hit="-" ; row+=$(printf ' %-28s' "${hit:0:28}")
  done
  printf '%-18s %-40s %-4s%s\n' "$name" "${path:0:40}" "$exp" "$row"
done < /tmp/fp/expect.txt
for g in 1 2 3; do echo "PROBE g$g sample: $(head -3 /tmp/fp/out/g$g.txt | tr '\n' ' ')"; done
for g in 1 2 3; do echo "PROBE g$g prefixes: $(awk '{print $2}' /tmp/fp/out/g$g.txt | cut -d/ -f2-3 | sort | uniq -c | sort -rn | head -6 | tr -s ' ' | tr '\n' ';')"; done
cp /tmp/fp/out/g*.txt /tmp/fp/expect.txt /workspace/ 2>/dev/null
umount /mnt/lowerprobe
