# cachy 1.0.0 (frozen 2026-12-16)
First working release of the M5 launcher. Usage: m5/USAGE.md.
Verified before freezing: unit tests 43/43; end-to-end VM test, run from this folder; earlier suites M2.1–M4.3 in ../../final-regression-m5.
Depends on, outside this folder: trust/base-images.json (~/cachyos-replica/trust), images in /mnt/shared/AI/vm/cachy-m3,
host kernel /boot/vmlinuz-linux-cachyos + matching overlay.ko.zst, qemu 11, systemd user session.
Integrity: SHA256SUMS covers every file here. Files are read-only.
Known limits: no live import, one terminal per session, kernel taken from the host (updating it needs a re-test).
