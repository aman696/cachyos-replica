#!/usr/bin/bash
# Guest-side discovery driver (runs in the offline discovery VM as root; never on the host).
# Usage: trace-run.sh MODE PROJECT OUTDIR [TIMEOUT_S]
#   MODE    trace | plain | overflow-selftest
#   PROJECT directory containing cachy-workload.sh (copied fresh for every run; the copy lives in /workspace)
#   OUTDIR  receives trace.txt (trace mode), missing.json, meta.json
set -u
mode=$1 proj=$2 out=$3 tmo=${4:-600}
here=$(cd "$(dirname "$0")" && pwd)
low=/run/cachy-trace/lower
mkdir -p "$out" /workspace/run
rm -rf "$out"/trace.txt "$out"/missing.json "$out"/meta.json "$out"/*.log "$out"/outputs
if [[ $mode != plain ]] && ! mountpoint -q $low; then
  dev=""; for s in /sys/block/vd*/serial; do [[ $(cat "$s") == base ]] && dev=/dev/$(basename "$(dirname "$s")"); done
  [[ -n $dev ]] || { echo "TRACE no base disk"; exit 2; }
  mkdir -p $low && mount -o ro,noload "$dev" $low || { echo "TRACE cannot mount lower"; exit 2; }
fi
run=$(mktemp -d /workspace/run/r.XXXXXX)
cp -a "$proj"/. "$run"/
cd "$run" || exit 1
export BASH_ENV=$here/hooks.sh CACHY_MISSING_LOG=$out/missing-cmds.log
: > "$out/missing-cmds.log"
# Peak memory of this run (workload + tracer): a cgroup v2 group for the driver shell and its children.
cg=""
if mountpoint -q /sys/fs/cgroup || mount -t cgroup2 none /sys/fs/cgroup 2>/dev/null; then
  echo +memory > /sys/fs/cgroup/cgroup.subtree_control 2>/dev/null
  cg=/sys/fs/cgroup/cachy-run.$$
  { mkdir -p "$cg" && echo $$ > "$cg/cgroup.procs"; } 2>/dev/null || cg=""
fi
t0=$(date +%s%N)
case $mode in
  trace) "$here/cachy-trace" -m $low -o "$out/trace.txt" -t "$tmo" -- bash ./cachy-workload.sh > "$out/stdout.log" 2> "$out/stderr.log"; rc=$? ;;
  plain) timeout "$tmo" bash ./cachy-workload.sh > "$out/stdout.log" 2> "$out/stderr.log"; rc=$? ;;
  overflow-selftest)
    old=$(cat /proc/sys/fs/fanotify/max_queued_events); echo 64 > /proc/sys/fs/fanotify/max_queued_events
    "$here/cachy-trace" -m $low -o "$out/trace.txt" -t "$tmo" --stall-ms 3000 -- bash ./cachy-workload.sh > "$out/stdout.log" 2> "$out/stderr.log"; rc=$?
    echo "$old" > /proc/sys/fs/fanotify/max_queued_events ;;
  *) echo "TRACE bad mode"; exit 2 ;;
esac
t1=$(date +%s%N)
# Workload exit code: from the tracer footer in trace modes, else from the shell.
wrc=$rc
[[ -s $out/trace.txt ]] && wrc=$(sed -n 's/^END .* exit=\(-\?[0-9]*\) .*/\1/p' "$out/trace.txt" | tail -1)
python3 -I -B "$here/recognize.py" "$out/stderr.log" "$out/stdout.log" "$out/missing-cmds.log" > "$out/missing.json"
outs="" ; mkdir -p "$out/outputs"
if [[ -f cachy-outputs.txt ]]; then
  while read -r f; do if [[ -n $f && -f $f && ! -L $f ]]; then
      outs+="\"$f\": \"$(sha256sum "$f" | cut -c1-64)\", "
      # the file itself, for host-side validation (the host never trusts the guest's hash)
      head -c 67108864 "$f" > "$out/outputs/${f//\//__}"
    fi
  done < cachy-outputs.txt
fi
peak=-1; [[ -n $cg && -r $cg/memory.peak ]] && peak=$(cat "$cg/memory.peak")
used=$(awk '/^MemTotal:/{t=$2} /^MemAvailable:/{a=$2} END{print (t-a)*1024}' /proc/meminfo)
printf '{"mode": "%s", "tracer_rc": %d, "workload_exit": %d, "elapsed_ms": %d, "mem_peak": %d, "guest_used": %d, "outputs": {%s}}\n' \
  "$mode" "$rc" "${wrc:-$rc}" $(( (t1 - t0) / 1000000 )) "$peak" "$used" "${outs%, }" > "$out/meta.json"
cd / && rm -rf "$run"
[[ -n $cg ]] && { echo $$ > /sys/fs/cgroup/cgroup.procs; rmdir "$cg"; } 2>/dev/null
echo "TRACE $mode rc=$rc workload_exit=${wrc:-$rc} elapsed_ms=$(( (t1 - t0) / 1000000 ))"
