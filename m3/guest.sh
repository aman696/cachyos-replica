#!/usr/bin/bash
# M3 guest test. Modes: build | change | osdirty | verify (independent rebuild) | lie (valid export, wrong result). Runs as root inside the overlay root (read-only base + tmpfs).
set -euo pipefail
trap 'echo "GUEST ERROR line $LINENO: $BASH_COMMAND"' ERR
echo GUEST_READY
cmd=$(cat /proc/cmdline)
[[ $cmd =~ m2\.session=([0-9a-f]+) ]]; sess=${BASH_REMATCH[1]}
[[ $cmd =~ m2\.mode=([a-z]+) ]]; mode=${BASH_REMATCH[1]}
[[ $cmd =~ m2\.canary=([^ ]+) ]]; canary=${BASH_REMATCH[1]}
[[ $cmd =~ m3\.pin=([0-9a-f]{40}) ]]; pin=${BASH_REMATCH[1]}
echo "GUEST session=$sess mode=$mode host=$(uname -n) kernel=$(uname -r) uid=$(id -u)"

# --- boundary ---
shopt -s nullglob
[[ ! -e "$canary" && ! -e /mnt/shared && ! -e /home/aman ]]
net=(/sys/class/net/*); [[ ${#net[@]} == 1 && ${net[0]##*/} == lo ]]
nv=(/dev/nvidia* /dev/dri/*); [[ ${#nv[@]} == 0 ]]
blk=(/sys/block/*); [[ ${#blk[@]} == 1 && ${blk[0]##*/} == vda && $(cat /sys/block/vda/ro) == 1 ]]
findmnt -n -o FSTYPE / | grep -qx overlay
echo "BOUNDARY ok: loopback only, no GPU, one read-only disk (vda), overlay root"

# --- unapproved OS changes from earlier VMs must be gone ---
[[ ! -e /etc/evil && ! -e /usr/bin/evil-tool ]]
if pacman -Q libyaml >/dev/null 2>&1; then echo 'libyaml still installed'; false; fi   # (a bare '!' would be ignored by set -e)
libs=(/usr/lib/libyaml*); [[ ${#libs[@]} == 0 ]]
echo "OS CLEAN: no /etc/evil, no /usr/bin/evil-tool, libyaml not installed"
echo "TOOLS $(gcc -dumpfullversion) | $(make --version | head -1) | $(git --version) | $(python3 --version) | $(pacman -Q pacman)"
echo "PKGDB $(pacman -Q | wc -l) packages registered"

# --- project at the pinned revision ---
cd /work/project
git config --global --add safe.directory /work/project
[[ $(git rev-parse HEAD) == "$pin" ]]; [[ -z $(git status --porcelain) ]]
echo "PROJECT rev=$pin clean"
patched=0
if [[ -s /work/state/change.patch ]]; then
  git apply --check /work/state/change.patch; git apply /work/state/change.patch; patched=1
  echo "CARRIED reviewed change applied: $(git diff --stat | tail -1)"
fi
if [[ $mode == change ]]; then
  [[ $patched == 0 && -s /work/proposal/change.patch ]]
  git apply /work/proposal/change.patch; patched=1
  echo "CHANGE made in this VM: $(git diff --stat | tail -1)"
fi

# --- build and test ---
make -s clean; make -s tally 2>&1
make -s test
alt=$(./tally inputs/b.txt); echo "ALT inputs/b.txt => $alt"
u=none
if [[ $patched == 1 ]]; then u=$(./tally -u inputs/b.txt); echo "UNIQUE inputs/b.txt => $u"
else rc=0; ./tally -u inputs/b.txt >/dev/null 2>&1 || rc=$?; [[ $rc == 2 ]]; echo "UNIQUE unsupported (exit $rc)"; fi
binsha=$(sha256sum tally | cut -d' ' -f1); echo "BIN sha256=$binsha"

# --- unapproved OS changes (must not survive) ---
if [[ $mode == osdirty ]]; then
  echo evil > /etc/evil; cp /usr/bin/true /usr/bin/evil-tool
  pacman -Sy --noconfirm libyaml >/tmp/pacman.log 2>&1 || { cat /tmp/pacman.log; false; }
  echo "PKG $(pacman -Q libyaml) installed from staged repo"
  python3 -c 'import ctypes; l=ctypes.CDLL("libyaml-0.so.2"); l.yaml_get_version_string.restype=ctypes.c_char_p; print("PKG works: libyaml", l.yaml_get_version_string().decode())'
  [[ -e /etc/evil && -x /usr/bin/evil-tool ]]; echo "OSDIRTY made: /etc/evil, /usr/bin/evil-tool, libyaml"
fi

# --- state for export: only allowlisted files ---
mkdir -p /work/out
git diff > /work/out/change.patch
runs=1; [[ -f /work/state/summary.txt ]] && { [[ $(cat /work/state/summary.txt) =~ runs=([0-9]+) ]]; runs=$((BASH_REMATCH[1]+1)); }
[[ $mode == lie ]] && { alt='0 0 0 00000000'; echo "LIE: exporting a wrong build result"; }
[[ $mode == liebin ]] && { binsha=$(printf '%064d' 0); echo "LIE: exporting a wrong binary hash"; }
echo "rev=$pin patched=$patched alt=$alt unique=$u tests=pass bin=$binsha runs=$runs" > /work/out/summary.txt
{ [[ -f /work/state/history.jsonl ]] && cat /work/state/history.jsonl; printf '{"run":%d,"mode":"%s","patched":%d}\n' "$runs" "$mode" "$patched"; } > /work/out/history.jsonl
stty -F /dev/ttyS1 raw -echo
exec 3>/dev/ttyS1
emit() { local size h; size=$(wc -c < "$1"); h=$(sha256sum "$1"); h=${h%% *}
  printf 'FILE %s %s %s\n' "$2" "$size" "$h" >&3; base64 -w 76 "$1" >&3; printf 'ENDFILE\n' >&3; }
printf 'M2EXPORT v1 session=%s\n' "$sess" >&3
for f in summary.txt history.jsonl change.patch; do emit /work/out/$f $f; done
printf 'END 3\n' >&3
exec 3>&-
echo "EXPORT SENT"
echo REPLICA_OK
