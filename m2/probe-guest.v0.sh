#!/bin/bash
export PATH=/usr/bin LC_ALL=C
echo "== IDENTITY"; echo "uid=$(id -u) host=$(uname -n) kernel=$(uname -r)"
mount -t sysfs sysfs /sys 2>&1 && echo "mount sysfs: OK"
echo "== PCI DEVICES (vendor device class)"
gpu=0
for d in /sys/bus/pci/devices/*; do
  v=$(cat $d/vendor); dv=$(cat $d/device); c=$(cat $d/class)
  echo "  ${d##*/} $v $dv $c"
  [[ $c == 0x03* ]] && gpu=1; [[ $v == 0x10de ]] && echo "  ^ NVIDIA"
done
echo "GPU/display-class devices: $([[ $gpu == 1 ]] && echo PRESENT || echo NONE)"
echo "DRM nodes: $(ls /sys/class/drm 2>/dev/null | tr '\n' ' ')"; ls /dev/dri /dev/nvidia* 2>&1 | head -3
echo "== PRIVILEGES"
grep -E '^(CapEff|CapBnd|Seccomp|NoNewPrivs)' /proc/self/status
echo x > /etc/probe && echo "write /etc: OK"
mkdir -p /mnt/t && mount -t tmpfs tmpfs /mnt/t && echo "mount tmpfs: OK"
mknod /tmp/null2 c 1 3 && echo "mknod device: OK"
hostname-test() { echo test > /proc/sys/kernel/hostname && echo "change hostname via /proc/sys: OK ($(uname -n))"; }; hostname-test
cat /proc/kmsg >/dev/null & sleep 0.2; kill $! 2>/dev/null && echo "read kernel log: OK"
echo 3 > /proc/sys/vm/drop_caches && echo "write kernel sysctl: OK"
echo "== WHAT EXISTS"
echo "tools: $(ls /usr/bin | tr '\n' ' ')"
for t in python3 curl pacman sudo ssh; do command -v $t >/dev/null && echo "$t present" || echo "$t absent"; done
echo "network interfaces: $(ls /sys/class/net | tr '\n' ' ')"
echo "block devices: $(ls /sys/class/block 2>/dev/null | tr '\n' ' ')"
echo REPLICA_OK
