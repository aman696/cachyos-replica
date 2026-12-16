# 0001 — KVM guests with direct kernel boot, not containers

**Context.** The agent must get root and run arbitrary code. The handoff study compared Bubblewrap/namespaces with micro-VMs. Namespaces share the host kernel and the user's UID; a root-capable agent needs a stronger boundary.

**Decision.** Run each session as a QEMU/KVM guest: host kernel image booted directly (`-kernel`), q35, `-nodefaults`, `-nic none`, `-sandbox on`, a static C init as PID 1, read-only base disk plus overlay. No bootloader, no guest network, no shared folders.

**Consequences.** Boot ≈ 0.9–2 s, idle QEMU ≈ 1–2 % CPU, ≈ 220 MiB PSS for a C session. The guest kernel tracks the host kernel package, so a kernel upgrade needs a regression run. Namespaces were kept only for the first comparison (`mini/`).
