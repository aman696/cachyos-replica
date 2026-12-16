# Claude Code handoff · Selective CachyOS replicas for AI agents

**Aman’s HP OMEN 16-xd0xxx · 16 December 2026 · Status after the first laptop trials**

## Start here

**The next useful result is a serial log from one diskless KVM guest compiling the bundled C program.** The dependency selection and two-session recovery experiment worked in Linux namespaces on the OMEN. No independent guest kernel has booted. Review the included launcher before using it. If you have been asked only for a review, give your assessment and proposed changes first.

Aman wants Claude Code, Codex CLI and Pi with local Qwen to operate freely inside separate disposable machines. Reproduce the parts of his CachyOS environment needed for each job, including tool versions, directory layout and selected inputs. Give the agent guest-level admin rights. Keep his other files, credentials, chats, devices and host control interfaces out of reach. He wants to preserve useful work and conversations after discarding the operating system.

Assume the agent knows it is virtualized and can issue arbitrary commands as guest root. Hiding virtualization buys little. Judge the design by what the guest can read, change, export and recover. Cloud agents can send readable context to their providers. A CLI guest cannot isolate an unrelated desktop app or its connected accounts.

## Reproduce the smallest experiment

The companion ZIP contains this memo, the original research and two sets of test sources. From its extracted root, inspect `mini/replica.py`, `mini/init.c`, `mini/guest.sh` and `mini/run.log`. Use only the bundled synthetic input. The builder compiles a native reference **on the host**, so substituting an untrusted project here would defeat the design.

When authorized to test on the laptop, run the following read-only checks in the intended execution context as an ordinary user.

```bash
uname -r
id
command -v qemu-system-x86_64
ls -l /dev/kvm /boot/vmlinuz-linux-cachyos
test -r /dev/kvm && test -w /dev/kvm && echo KVM_DEVICE_ACCESSIBLE
command -v bwrap unshare gcc readelf cpio gzip
df -hT / /tmp /mnt/shared/AI
```

The previous Codex session saw SVM, loaded `kvm` and `kvm_amd`, and a readable CachyOS kernel. It had no visible `/dev/kvm` and no QEMU executable. That finding is specific to the session. Recheck from the actual launch context before diagnosing BIOS or host permissions. If prerequisites are missing, identify the precise blocker and propose the smallest change. Do not grant the agent general host privileges.

```bash
cd mini
python3 -I -B -u replica.py --kvm
```

Omit `--kvm` for just the two namespace runs. With the flag, those runs happen **before** the KVM check. The optional path uses QEMU q35, KVM, one vCPU, 512 MiB, the local kernel image and a generated initramfs. No virtual disk, host directory, NIC or GPU is attached. The launcher terminates QEMU on the serial result or a 60-second timeout. It needs no libvirt daemon for this test.

**Count a VM pass only if** the process exits successfully and the QEMU section after the launch message contains guest hostname `cachy-guest`, the correct compile result `333833500`, `REPLICA_OK` and `VM_TEST_PASS`. The two earlier `REPLICA_OK` lines belong to Bubblewrap. Save the full serial output, exit status, versions and elapsed time. Repeat from a fresh launch. This path tests one compile per VM. It does not yet transfer state between VM boots.

If it stalls, capture verbose kernel output, inspect serial console support, early /dev and /proc setup, the dynamic loader and the PID 1 exit marker. Separate a failure of the preliminary namespace tests from a guest boot failure. The current launcher couples them. A useful small patch would allow independent build, namespace and VM tests.

## What actually ran

| Trial | Result on CachyOS | What it establishes |
|---|---|---|
| XZ in a minimal Bubblewrap tree | 4 files, 3,011,944 bytes. All three compressed outputs matched native. Decompression recovered 1,110,144 bytes. | A synthetic file outside the tree was absent. Removing liblzma caused the expected failure. A private device mount also needed its directory created. |
| Python 3.14, first capture | 24 files, 10,869,184 bytes. XZ matched. BZip2 failed with missing `bz2`. | Observing one successful input misses dependencies used by another branch. |
| Python after exercising both branches | 27 files, 10,995,650 bytes. Both matched native. | Adding the Python module, native extension and library cost 126,466 bytes. Keep a held-out test for every recipe. |
| GCC 16.2.1 on kernel 7.3.8-1-cachyos | 68 selected system files, 72,734,477 payload bytes. Compressed initramfs 33,965,351 bytes, about 32.4 MiB. Two successful compilations. | A tailored compiler subset worked. The size excludes the kernel, VM runtime, full distro, agents and model weights. |
| Fresh second userspace root | Only `summary.txt` and synthetic `history.jsonl` returned. The previous executable and `/etc/transient` were absent. | The parent kept those two files in memory. No durable checkpoint, native CLI resume or crash recovery was demonstrated. |

The compiler builder follows ELF dependencies with readelf, asks GCC for support files and discovers headers with the same optimization flags as the build. Initial omissions included an optimized stdio header and GCC linker scripts. The final recipe is specific to this toolchain. It generates minimal account files and a synthetic home. The compressed image was verified and discarded. The ZIP rebuilds it from the local system.

The GCC runs used a shared host kernel, mapped UID 0, a writable disposable root, one logical CPU and a 256 MiB virtual address limit per test process. Only loopback was observed. The host canary, personal home, shared drive, SSH paths, Docker socket and NVIDIA device were absent at the checked paths. These checks do not prove escape resistance. The recorded **37 and 36 ms** cover the sandbox command and compilation, excluding construction and unpacking. They are unsuitable as VM boot times. No agent, real chat, private repo or GPU was used. No packages, drivers or boot settings were changed.

## Research conclusions and design choices

- **Docker Sandboxes.** The study reviewed sbx v0.56.0, installation docs and release assets. Ubuntu and Rocky packaging were documented. Native CachyOS support remains unverified. Host packaging and the distribution inside a custom workload are separate decisions. Docker offers an isolated kernel, kits, lifecycle controls and policy. The review found no documented automatic reconstruction of a filtered Arch host environment. The missing piece for Aman is the recipe builder and its validation.
- **First backend.** Use direct QEMU/KVM for the proof. Consider libvirt for repeatable VM lifecycle and confinement later. q35 keeps PCIe options open. QEMU’s specific `microvm` machine, Firecracker and Docker sbx are separate implementations. Incus adds management work without solving capture. Bubblewrap is useful for trusted replay tests. It shares the host kernel. Defer containerd + nerdbox + libkrun as a second OCI backend until measurements justify it.
- **Environment recipe.** Pin trusted package sources, versions, hashes, CPU requirements, project revision, lockfiles, clean configuration fields and stable guest paths such as `/work/project`. Prefer rebuilding a signed package base for real sessions. Review dependency candidates before copying. Never let a guest request arbitrary host paths or run its installers on the host. Test a build, an alternate input and a clean rebuild.
- **Boundary.** Keep the host manager, hypervisor sockets, credentials and checkpoint store inaccessible. Use a restricted QEMU identity for real jobs. Avoid live home, project, shared-volume, display or agent-socket mounts. A read-only mount still exposes contents. Start offline. The bundled launcher is a trusted diagnostic, unsuitable for hostile workloads.

## OMEN constraints and open decisions

**Inference first.** Ryzen 7 7840HS, 32 GB RAM, Radeon 780M and RTX 4060 Laptop 8 GB. Run Pi and tools in the guest with Strata and Qwen4-35B-A3B UD-IQ3_XXS on the host initially. Guest localhost cannot reach host localhost directly. Consider a narrow VM socket relay to the host service at `127.0.0.1:8095`. Verify the actual listener first. Disable host tools and rebuild requests from an allowlist. Strata documents `strata_mcp: true` as an opt-in to host tools. Reject this option, arbitrary fetches, paths, management endpoints and remote fallback. Live host MCP exposure was never established.

**Resource budget.** One Qwen job at a time. Claude and Codex may overlap when headroom permits. Try 4 GiB for Pi with host inference. The 18–20 GiB idea applies to a separate in-guest model experiment. An earlier review reported roughly 13.2 GiB pinned by native Strata and about 89 tokens/s. Re-measure under identical settings. Avoid duplicate weights and simultaneous large allocations. For later benchmarks compare short, 15k, 119k and long-chat cases with the same model, cache state, prompt and power profile. Record prefill, first token, decode rate, RAM, swap, VRAM and guard trips. Use at least five runs per condition.

**Storage.** Aman wants persistent files under `F:\AI` on Windows, mounted at `/mnt/shared/AI` on Linux, without repartitioning. The latest study recorded roughly 260 GiB free on NTFS-3G and 28 GiB on Btrfs. Recheck both. The mini test used temporary RAM-backed /tmp. Tiny sparse-write, locking and readback checks cannot establish active qcow2 durability. An earlier reviewer reported a compression issue. Treat that as a lead. Check Windows hibernation, mount options, permissions and interrupted writes using disposable fixtures only. Verify recovered content and prior checkpoints as well as disk structure. Consider a bounded RAM overlay or a Btrfs exception only if needed and agreed. Keep a trusted integrity reference outside writable shared storage.

**Continuity and privacy.** Use an immutable base, disposable changes and independently versioned exports per project and agent. Preserve the last verified checkpoint. Validate paths, types, sizes and hashes with an isolated importer. Avoid mounting untrusted guest filesystems on the host. Review hooks, plugins, MCP settings, shell startup, symlinks and credentials before any restore. Test Pi, Claude Code and Codex native resume separately at a stable path. A readable transcript is a fallback. Separate GitHub or Gmail accounts are optional transfer channels with egress risk. No account is required for local recovery.

**CUDA later.** At inspection AMD drove the internal panel. HDMI was routed to NVIDIA. RTX graphics and audio functions were alone in IOMMU group 14. Recheck topology and active clients before any separately authorized GPU work. Advertised reset support proves little about laptop recovery. Require a working host display, a correct CUDA sample, ten successful guest cycles and demonstrated host driver recovery. Exclusive assignment takes the RTX away from host Strata. Keep the first proof CPU-only.

## What to return to Aman

1. A verdict for each stage, with exact failure output and a clear distinction between local session restrictions and laptop limitations.
2. If the diskless boot passes, propose the smallest second milestone. Use two fresh VMs, a synthetic project, an excluded canary and a durable two-file export. Verify restoration after a clean stop and a separate interrupted trial. Preserve the previous recovery point.
3. Then test one approved real build, followed by Pi through the restricted inference relay. Defer cloud logins, broad networking, VFIO and storage changes until each is independently justified. Report any host changes and what was cleaned up.

## Evidence and reading order

The ZIP contains `mini/` for the latest prototype and `research/` for the full study, 43-source index, replay scripts and recorded JSON. Run `sha256sum -c SHA256SUMS` from the extracted root to check the bundle. Checksums detect accidental changes. They do not authenticate an untrusted archive.

Primary references for review include [Docker isolation](https://docs.docker.com/ai/sandboxes/security/isolation/), [Docker releases](https://github.com/docker/sbx-releases/releases/tag/v0.56.0), [KVM API](https://docs.kernel.org/virt/kvm/api.html), [QEMU direct boot](https://www.qemu.org/docs/master/system/linuxboot.html), [QEMU security](https://www.qemu.org/docs/master/system/security.html), [Strata tool behavior](https://github.com/Niko1221/Strata/blob/main/docs/DETAILS.md), [VFIO](https://docs.kernel.org/driver-api/vfio.html), [libvirt backing chains](https://libvirt.org/kbase/backing_chains.html) and [libguestfs security](https://libguestfs.org/guestfs-security.1.html).
