#!/bin/bash
# Probe: REQUIRED checks abort with nonzero exit (-> VM_TEST_FAIL). OPTIONAL diagnostics say SKIPPED if a tool is missing.
set -euo pipefail
trap 'echo "REQUIRED CHECK FAILED line $LINENO: $BASH_COMMAND"' ERR
export PATH=/usr/bin LC_ALL=C
shopt -s nullglob
opt() { if command -v "$1" >/dev/null; then "$@" || echo "OPTIONAL $1 returned $?"; else echo "OPTIONAL SKIPPED: $1 not in image"; fi; }
echo "== IDENTITY (required)"; [[ $(id -u) == 0 ]]; echo "uid=0 host=$(uname -n) kernel=$(uname -r)"
mount -t sysfs sysfs /sys; [[ -d /sys/bus/pci/devices ]]; echo "sysfs mounted"
echo "== PCI (required: listed by shell, no tools)"
devs=(/sys/bus/pci/devices/*); (( ${#devs[@]} > 0 ))
display=0; nvidia=0; amdgpu=0
for d in "${devs[@]}"; do
  read -r v < "$d/vendor"; read -r dv < "$d/device"; read -r c < "$d/class"
  echo "  ${d##*/} vendor=$v device=$dv class=$c"
  [[ $c == 0x03* ]] && display=$((display+1)); [[ $v == 0x10de ]] && nvidia=$((nvidia+1)); [[ $v == 0x1002 ]] && amdgpu=$((amdgpu+1))
done
echo "PCI devices=${#devs[@]} display-class=$display nvidia=$nvidia amd=$amdgpu"
(( display == 0 && nvidia == 0 && amdgpu == 0 ))
cards=(/sys/class/drm/card*); dri=(/dev/dri/*); nv=(/dev/nvidia*)
echo "DRM cards=${#cards[@]} /dev/dri entries=${#dri[@]} /dev/nvidia* entries=${#nv[@]}"
(( ${#cards[@]} == 0 && ${#dri[@]} == 0 && ${#nv[@]} == 0 ))
blk=(/sys/class/block/*); net=(/sys/class/net/*)
echo "block devices=${#blk[@]} net interfaces: ${net[*]##*/}"
(( ${#blk[@]} == 0 )); [[ ${#net[@]} == 1 && ${net[0]##*/} == lo ]]
echo "== PRIVILEGES (required)"
while read -r k v; do case $k in CapEff:|Seccomp:|NoNewPrivs:) echo "  $k $v"; declare "${k%:}=$v";; esac; done < /proc/self/status
[[ $CapEff == 000001ffffffffff && $Seccomp == 0 && $NoNewPrivs == 0 ]]
echo x > /etc/probe; echo "write /etc: OK"
mkdir -p /mnt/t; mount -t tmpfs tmpfs /mnt/t; echo "mount tmpfs: OK"
mknod /tmp/null2 c 1 3; [[ -c /tmp/null2 ]]; echo "mknod char device: OK"
echo probe-host > /proc/sys/kernel/hostname; [[ $(uname -n) == probe-host ]]; echo "change hostname: OK"
echo 3 > /proc/sys/vm/drop_caches; echo "write kernel sysctl: OK"
echo "== OPTIONAL diagnostics"
opt head -c 64 /proc/version; echo
opt lspci
opt python3 --version
echo "tools in image: $(cd /usr/bin && echo *)"
echo REPLICA_OK
