# Docker-style microVMs on CachyOS

**Technical decision record · 16 December 2026 · HP OMEN 16-xd0xxx · x86-64**

**Decision** — Build a task-specific environment duplicator with an independent KVM execution layer. Start with a minimal QEMU guest managed by libvirt. Keep the image recipe independent of QEMU so it can also emit an OCI workload for a Docker Sandbox or a future containerd/nerdbox backend. The first milestone is reproducible, private execution of one real project after a clean rebuild.

| Question | Finding | Confidence |
|---|---|---|
| Is Ubuntu necessary for microVMs? | No. The Linux KVM interface and available Arch packages supply the necessary building blocks. [S19](https://docs.kernel.org/virt/kvm/api.html) [S20](https://archlinux.org/packages/extra/x86_64/qemu-system-x86/) [S21](https://archlinux.org/packages/extra/x86_64/libkrun/) | High |
| Will Docker's own current `sbx` work directly on this CachyOS installation? | Unverified. Docker documents Ubuntu and offers Rocky Linux packaging. An older Arch port is only a lead. [S01](https://docs.docker.com/ai/sandboxes/install/) [S02](https://github.com/docker/sbx-releases/blob/main/README.md) [S03](https://github.com/docker/sbx-releases/releases) [S05](https://github.com/docker/sbx-releases/issues/106) | Low for this binary and host |
| Can we reproduce the important behavior? | Yes in principle. Both the Docker model and open implementations demonstrate the pieces. Device selection and host authority determine the security of the assembled system. [S08](https://docs.docker.com/ai/sandboxes/security/isolation) [S15](https://github.com/containerd/nerdbox) [S17](https://github.com/libkrun/libkrun/blob/main/docs/security-model.md) [S22](https://www.qemu.org/docs/master/system/security.html) | High for the design, untested end to end |
| Can an arbitrary host environment be copied automatically and perfectly? | Only a bounded set of behaviors can be validated. Different inputs can activate unseen dependencies. [S25](https://www.usenix.org/legacy/event/atc11/tech/final_files/GuoEngler.pdf) [S26](https://docs.reprozip.org/en/stable/packing.html) | Confirmed in the local Python example |
| Can the same GPU serve Strata on the host and be passed exclusively to a guest? | No. Choose host inference or exclusive assignment for that card. [S12](https://docs.docker.com/ai/sandboxes/configuration/gpu-passthrough/) [S35](https://docs.kernel.org/driver-api/vfio.html) | High for exclusive VFIO |

## 1. Where Ubuntu actually matters

Docker's Linux installer documents Ubuntu 24.04+, KVM for local execution and access to the KVM device. Docker Desktop and a pre-existing host Docker Engine are optional. The vendor release README separately documents Rocky Linux 8. The reviewed v0.56.0 assets include amd64 DEBs for Ubuntu 24.04 and 26.04 plus a Rocky Linux 8 RPM. These sources describe different packaging surfaces. They do not establish equivalent support for every Linux distribution. A contributor reported Arch success in issue 106 with packaging for 0.28.3. The recipe is historical and should not be treated as a current trusted installation path. [S01](https://docs.docker.com/ai/sandboxes/install/) [S02](https://github.com/docker/sbx-releases/blob/main/README.md) [S03](https://github.com/docker/sbx-releases/releases) [S04](https://github.com/docker/sbx-releases/releases/tag/v0.56.0) [S05](https://github.com/docker/sbx-releases/issues/106)

**The workload has a separate distribution choice.** Docker documents Debian-based built-in kits, earlier Ubuntu templates and custom Linux images. For a custom Arch workload, provide the required tools, shells, user account and entry point. The workload image supplies user programs. It does not select the physical host kernel or reproduce a running CachyOS boot, kernel modules or desktop. An Arch workload in an Ubuntu-hosted sandbox is therefore a legitimate comparison, though it would not demonstrate direct CachyOS host compatibility. [S06](https://docs.docker.com/ai/sandboxes/customize/author/base-images/) [S08](https://docs.docker.com/ai/sandboxes/security/isolation)

## 2. Docker’s design and the parts to reproduce

| Mechanism | Documented Docker behavior | Proposed implementation for this machine |
|---|---|---|
| Execution | Each local sandbox gets a kernel and an isolated runtime. The agent has sudo inside. [S08](https://docs.docker.com/ai/sandboxes/security/isolation) | Put the CLI, file tools, plugins, child processes and builds in one guest per job. Let the host decide what gets attached. |
| Environment creation | Kits package tools and an experimental environment file declares mounts, resources, secrets and lifecycle steps. [S06](https://docs.docker.com/ai/sandboxes/customize/author/base-images/) [S10](https://docs.docker.com/ai/sandboxes/configuration/environment-files/) | Generate a reviewed package and input manifest from trusted host activity. Do not accept guest-written host lifecycle commands. |
| Workspace | A normal run can mount the current directory writable. Clone mode exposes the source read-only. Creating without a workspace avoids this source mount. [S07](https://docs.docker.com/ai/sandboxes/architecture) [S09](https://docs.docker.com/ai/sandboxes/security/defaults/) | Start empty and transfer only approved inputs. A read-only personal directory still discloses personal information. |
| Storage | State survives a stop. Removing the sandbox loses its internal working state. Files can be transferred separately. [S07](https://docs.docker.com/ai/sandboxes/architecture) [S11](https://docs.docker.com/reference/cli/sbx/cp/) | Preserve a clean immutable base, a disposable overlay and independent versioned checkpoints. |
| Network | A host proxy enforces TCP policy and can inject credentials for supported requests. Shared skills and other integrations have separate settings. [S07](https://docs.docker.com/ai/sandboxes/architecture) [S08](https://docs.docker.com/ai/sandboxes/security/isolation) [S09](https://docs.docker.com/ai/sandboxes/security/defaults/) | Local jobs get a narrow inference relay. Disable shared skills, MCP connections and credential forwarding unless explicitly required. |
| Compute | Docker supports custom inference endpoints and experimental NVIDIA VFIO passthrough on eligible x86-64 Linux hosts. [S12](https://docs.docker.com/ai/sandboxes/configuration/gpu-passthrough/) [S13](https://docs.docker.com/ai/sandboxes/configuration/models/) | Leave Strata on the host first. Add a separate CUDA profile after hardware validation. |

**Important distinction.** Mounting a workspace at the same path gives matching path names. A project copy gives matching inputs. Neither determines installed versions, private configuration, toolchain behavior or missing runtime data. I found no documented Docker feature in the reviewed kit and architecture references that infers those requirements from a running Arch host and builds a filtered, tested replica. [S06](https://docs.docker.com/ai/sandboxes/customize/author/base-images/) [S07](https://docs.docker.com/ai/sandboxes/architecture) [S10](https://docs.docker.com/ai/sandboxes/configuration/environment-files/)

### The closest open implementation

The public containerd **nerdbox** project implements an experimental runtime shim capable of placing a container in its own VM. Its build produces a kernel and root image. It documents EROFS, a Linux virtio-fs option and libkrun 1.18 or newer. libkrun uses KVM on Linux. Docker's GPU docs name a nerdbox driver bundle, and older Docker packaging evidence names a nerdbox shim. This supports a family resemblance. It does not prove the released Docker VMM matches upstream source or that the full product is open. [S05](https://github.com/docker/sbx-releases/issues/106) [S12](https://docs.docker.com/ai/sandboxes/configuration/gpu-passthrough/) [S15](https://github.com/containerd/nerdbox) [S16](https://github.com/libkrun/libkrun)

[Boks](https://github.com/dagsommer/boks) demonstrates why developing an independent manager is plausible. Its maintainers describe a local agent launcher over containerd and nerdbox with external network policy. Their published Linux check was on Ubuntu inside WSL2, with a privilege limitation. It is evidence of an implementation, not a bare-metal benchmark for this OMEN. [S18](https://github.com/dagsommer/boks)

| Path | Attractive feature | Why choose or defer |
|---|---|---|
| Docker sbx on a documented host | Fastest reference for the user experience | Use as a comparison if available. Avoid making an unofficial Arch package a trusted prerequisite. |
| containerd + nerdbox + libkrun | Closest public VM-per-container implementation found | Best second backend for OCI workloads. Test its device and host networking configuration separately. [S15](https://github.com/containerd/nerdbox) [S16](https://github.com/libkrun/libkrun) [S17](https://github.com/libkrun/libkrun/blob/main/docs/security-model.md) |
| QEMU/KVM + libvirt | Conventional independent boot, explicit virtual disks, broad PCIe options | **First implementation.** A small q35 VM covers both agent work and later GPU evaluation using one machine family. [S22](https://www.qemu.org/docs/master/system/security.html) [S37](https://libvirt.org/kbase/backing_chains.html) [S40](https://libvirt.org/formatdomain.html) |
| Firecracker or QEMU microvm | Fewer emulated devices for narrow workloads | Investigate if measured startup or memory cost justifies a second backend. The documented minimal QEMU microvm device model does not assume a normal PCI bus. [S23](https://www.qemu.org/docs/master/system/i386/microvm.html) [S24](https://www.usenix.org/system/files/nsdi20-paper-agache.pdf) |

The term *microVM* describes several implementations. QEMU's specific `microvm` machine and Firecracker are separate designs. Neither is required to achieve a small VM. QEMU includes q35 and microvm among its x86 virtualization machine types, subject to supported accelerator and device choices. Recheck the installed version. [S22](https://www.qemu.org/docs/master/system/security.html) [S23](https://www.qemu.org/docs/master/system/i386/microvm.html) [S24](https://www.usenix.org/system/files/nsdi20-paper-agache.pdf)

## 3. Local experiments on CachyOS

**Method.** Compare a fixed synthetic workload on the current system against exactly the same program and input inside a fresh Bubblewrap mount view. Both sides use the same restricted environment variables, no home configuration and the same kernel. Count regular-file payload bytes in the copied tree, excluding directory and link metadata, the host kernel, Bubblewrap, staging space and a bootable OS. These are functional comparisons, not speed tests. [S32](https://github.com/containers/bubblewrap)

| Workload | Regular files | Copied bytes | Result |
|---|---:|---:|---|
| Native xz binary, dynamic loader, libc and liblzma | 4 | 3,011,944 | 3 of 3 compressed outputs matched native. Decompression restored the full 1,110,144-byte input. |
| System Python 3.14 with modules observed on the XZ branch | 24 | 10,869,184 | XZ matched. The BZip2 branch failed because bz2 was missing. |
| Same Python workload after covering both branches | 27 | 10,995,650 | Both outputs matched their native references. |

The first harness initially needed a directory for the private device mount. This is an example of filesystem structure mattering independently of file contents. In the completed test, a synthetic archive readable outside the replica was absent inside. Removing the staged liblzma caused the expected failure. All temporary roots were discarded.

The second harness observed Python modules after executing fixed trusted code, added a Python standard-library landmark, then followed declared ELF dependencies. Covering the second branch added **126,466 bytes** across bz2.py, the native Python extension and libbz2. The same observation appears in earlier dependency-capture research. A new execution path may require an unseen file. [S25](https://www.usenix.org/legacy/event/atc11/tech/final_files/GuoEngler.pdf) [S26](https://docs.reprozip.org/en/stable/packing.html) [S31](https://man7.org/linux/man-pages/man8/ld.so.8.html)

**Limits.** Neither harness traces an arbitrary application. They assume the local x86-64 loader layout and trusted binaries. They do not test network isolation, user identity fidelity, compiler discovery, GPU behavior, guest boot, hostile code or native agent resume. They do not justify predicting a four-file Pi installation. No host project code or personal dataset was run. The companion ZIP includes scripts and exact results, without copied executable files.

## 4. What to build first

### A. A reproducible environment recipe

1. **Select the contract.** For the first real job choose one project, one revision, one build command, one test and one alternate input. Define expected results before capture. The project and version need a stable guest location such as `/work/project`.
2. **Discover without granting access.** Use trusted package ownership and version records, project lockfiles and explicit toolchain choices. Account for CachyOS-specific optimized repositories and guest CPU features. Analyze unfamiliar project code inside a disposable discovery guest. Never execute untrusted installers on the host to learn dependencies. [S27](https://man.archlinux.org/man/pacman.8.en) [S28](https://github.com/CyberShadow/aconfmgr) [S29](https://wiki.cachyos.org/features/optimized_repos/)
3. **Classify each proposed input.** Reinstall verified packages from pinned sources. Copy only selected project inputs with hashes. Reconstruct needed configuration from permitted fields, using guest identities. Omit unknowns, history, credentials, host sockets, machine IDs, real home paths, global Git settings and unapproved symlinks. A trace is a candidate list, not permission to copy. [S26](https://docs.reprozip.org/en/stable/packing.html)
4. **Create the base.** Use a pacman-based image build, with mkosi as a candidate. Record repository provenance, guest kernel, package hashes, CPU model, directory mappings and accepted tests. A generic Arch install does not guarantee identical CachyOS packages. If a version cannot be obtained, record a substitution and retest. [S29](https://wiki.cachyos.org/features/optimized_repos/) [S30](https://man.archlinux.org/man/mkosi.1.en)
5. **Validate before reuse.** Boot the clean copy, run the contract, then repeat on a second fresh overlay with a held-out task. Report missing dependencies to the host-side reviewer. Automatically fetching arbitrary host paths requested by guest root would defeat privacy. Cache approved, immutable build inputs where licensing and storage allow.

Measure **behavioral coverage** as passed agreed tasks divided by tasks attempted. Also report the result of each held-out task, private canary visibility, bytes stored once, bytes added per session and the number of manual fixes. Passing a finite suite supports only that suite and related tested conditions.

### B. A restricted execution service

The trusted host manager selects a known image and validated input bundle. It starts an isolated guest with only the required devices. Keep hypervisor control, credential storage and the verification archive outside the VM. Run the emulator with a dedicated restricted identity and limit its filesystem and network authority. The guest may recognize virtualization. The design assumes it does. [S17](https://github.com/libkrun/libkrun/blob/main/docs/security-model.md) [S22](https://www.qemu.org/docs/master/system/security.html)

**Local Qwen profile.** Keep Strata and the existing model files on the host. Run Pi and all tool execution in the guest. Consider no general-purpose network adapter, plus a narrowly defined VM socket relay to the existing local inference service on port 8095. Guest localhost is distinct from host localhost. A transport alone does not authorize a request. Restrict which client may submit which fields, models and content types, apply time and size budgets and prevent remote fallback. [S13](https://docs.docker.com/ai/sandboxes/configuration/models/) [S34](https://man7.org/linux/man-pages/man7/vsock.7.html)

**Specific finding for this setup.** The previously inspected Strata Terminal 0.1.78 source and the upstream technical reference show that an inference request can opt in to configured host MCP tools using `strata_mcp`. Disable host-side tools on the dedicated inference service. Rebuild each request from an allowlist and reject unexpected fields, host file paths, media fetches and management requests. Guest-side tool-call descriptions can stay enabled. Host MCP configuration and live exposure were not inspected. [S33](https://github.com/Niko1221/Strata/blob/main/docs/DETAILS.md)

**Cloud agents.** Give Claude Code and Codex CLI separate project state and explicit provider access. A proxy can keep supported service tokens external. Verify each subscription login path separately. An agent can still submit any readable input to an allowed provider. Keep private jobs local. A VM for these CLIs cannot constrain an unrelated desktop app, browser or already connected account. [S08](https://docs.docker.com/ai/sandboxes/security/isolation) [S09](https://docs.docker.com/ai/sandboxes/security/defaults/) [S14](https://docs.docker.com/ai/sandboxes/agents/)

**GPU profile.** Direct CUDA experiments need a separate test. The panel was AMD-driven, the RTX 4060 and its audio device were alone in group 14, and the GPU advertised function and bus reset. These observations justify investigation only. Recheck the group and host clients at test time. HDMI output and host inference on the NVIDIA card may be unavailable during assignment. Verify a recovery path, then require a checked numerical CUDA result and ten repeat cycles including host recovery. Stop if display or device recovery fails. No driver changes were attempted. [S12](https://docs.docker.com/ai/sandboxes/configuration/gpu-passthrough/) [S35](https://docs.kernel.org/driver-api/vfio.html)

### C. Storage and continuity

Keep the requested `F:\AI` storage location, visible to CachyOS as `/mnt/shared/AI`, as the first candidate. Never mount the entire volume into an agent VM. Put base images, per-session overlays and independent recovery archives in separate locations. Authenticate the approved base and manifest against a trust anchor outside the writable shared volume. Another Windows or Linux process able to modify the image and its checksum can defeat an unsigned check. [S36](https://manpages.debian.org/experimental/ntfs-3g/mount.ntfs.8.en.html) [S37](https://libvirt.org/kbase/backing_chains.html)

The volume used NTFS-3G with about 260 GiB free. The Linux root reported about 28 GiB free. The earlier sparse-file test only established sparse allocation and basic operations. Before relying on the volume, verify clean Windows shutdown, mount options, effective access, flush behavior, sensible concurrent-lock rejection and recovery from interrupted writes to disposable test data. A QEMU process termination is different from host power loss. An image consistency check alone does not establish guest or application recovery. Retain the user's no-repartitioning constraint. [S36](https://manpages.debian.org/experimental/ntfs-3g/mount.ntfs.8.en.html) [S37](https://libvirt.org/kbase/backing_chains.html) [S38](https://www.qemu.org/docs/master/tools/qemu-img.html)

For each session, checkpoint accepted project changes and required conversation state outside guest control. Use a trusted staging process to reject unsafe path types, review executable configuration and avoid mounting untrusted filesystems directly on the host. Recreate the original guest project path. Restore each client independently, since Pi uses a configurable session directory, Claude associates conversations with working directories, and Codex stores more than transcripts under its state roots. Test proper resume and a readable transcript fallback independently. Imported conversations are still untrusted input. Keep the previous checkpoint until verification succeeds. [S39](https://libguestfs.org/guestfs-security.1.html) [S41](https://docs.pi.dev/latest/sessions) [S42](https://learn.chatgpt.com/docs/config-file/environment-variables) [S43](https://code.claude.com/docs/en/how-claude-code-works)

## 5. Proposed acceptance tests

| Order | Test and controls | Required evidence |
|---|---|---|
| 1 | Clean CPU-only guest. No personal volumes, management sockets or general network. Add synthetic allowed and excluded fixtures. | Correct build and alternate input on two fresh launches. No access to the excluded fixture, unrelated services or second project. |
| 2 | Use only scratch files on NTFS. Test a clean stop and an interrupted run. Restore from the latest committed external archive. | Disk consistency, expected file hashes, session marker, absence of guest OS marker and previous checkpoint still usable. |
| 3 | Compare native Pi and guest Pi against the same host Strata process with identical model hash, settings, prompt lengths, cache state and output budget. | Log start-to-ready time, time to first token, prefill and decode rates, peak RAM and VRAM, swap and added disk bytes. Report at least five runs per condition with median and range. |
| 4 | Compare QEMU with a second backend only if measured needs justify it. Confirm the same task, tool versions, network rules and host visibility. | Compare cold and warm launches separately. Reject any setup that gains speed by widening access to the host. |
| 5 | Direct CUDA work only. Compare exclusive passthrough with native CUDA under the same workload and power settings. | Numerical correctness, display continuity, repeated reset success and host driver recovery. Log each unsuccessful cycle. |

The Ryzen 7 7840HS supports AMD-V and the KVM AMD module was visible. This session did not expose /dev/kvm or /dev/nvidia0. Its cached package records showed QEMU 11.1.4, libvirt 12.10.0, libkrun 1.19.8, containerd 2.4.3 and mkosi 27.1. These packages were not installed here. A local package search found no sbx or docker-sbx entry in the configured sync databases. That does not settle AUR or third-party availability. No VM, actual Docker install, GPU transfer or agent runtime benchmark was performed. [S19](https://docs.kernel.org/virt/kvm/api.html) [S20](https://archlinux.org/packages/extra/x86_64/qemu-system-x86/) [S21](https://archlinux.org/packages/extra/x86_64/libkrun/)

Start with the smallest guest that can run the defined build. For Pi with host inference, 4 GiB is a trial allocation. A 20 GiB guest is a separate experiment for in-guest execution. Neither value is a guaranteed working set. Guest memory and QEMU overhead share host RAM, and locking memory can reduce the host's ability to recover under pressure. [S40](https://libvirt.org/formatdomain.html)

## 6. Method and interpretation

This was a targeted technical review on 16 December 2026. The baseline was native CachyOS execution. The product reference was local Docker Sandboxes v0.56.0 plus the rolling Docker documentation. Product claims describe documented behavior rather than independent verification. Local trials used Python 3.14, Bubblewrap 0.13.1 and xz 5.8.5 on CachyOS kernel 7.3.8-1. No VM performance numbers were inferred from other hardware.

Searches covered Docker documentation and release assets, GitHub upstream repositories and issues, Arch and CachyOS package documentation, kernel documentation, QEMU, libvirt, client manuals and USENIX proceedings. Representative queries included “sbx Linux Ubuntu Rocky Arch KVM”, “containerd nerdbox libkrun”, “Docker sandbox kit Linux base images”, “CDE system call dependencies” and “Firecracker device model”. Duplicate hits were consolidated by canonical page, with release binaries, release notes and install instructions kept distinct. Upstream references were preferred. The Arch packaging anecdote and Boks maintainers’ tests are explicitly limited. Selected full-text sections of the CDE and Firecracker papers were inspected. This is a feasibility study, not a systematic review, a proof of security or a performance certification.

## Evidence record

The numbers in the text refer to the corresponding source and location below. All web references were accessed on 16 December 2026. Rolling documentation can change.

- **S01** [Install Docker Sandboxes](https://docs.docker.com/ai/sandboxes/install/) — Linux prerequisites and Install on Ubuntu. Product requirements, no native Arch support stated.
- **S02** [sbx-releases/README.md at main · docker/sbx-releases](https://github.com/docker/sbx-releases/blob/main/README.md) — Manual install, Ubuntu and Rocky Linux 8. Vendor packaging guidance.
- **S03** [Releases · docker/sbx-releases](https://github.com/docker/sbx-releases/releases) — v0.56.0 assets. Vendor DEB and RPM artifacts observed in release listing.
- **S04** [Release v0.56.0 · docker/sbx-releases](https://github.com/docker/sbx-releases/releases/tag/v0.56.0) — Bug fixes, Linux KVM diagnostic. Pinned comparison release, no execution here.
- **S05** [Debian Support · Issue #106 · docker/sbx-releases](https://github.com/docker/sbx-releases/issues/106) — Issue 106, community PKGBUILD for 0.28.3. Historical anecdote only.
- **S06** [Base images for sandbox workloads](https://docs.docker.com/ai/sandboxes/customize/author/base-images/) — Built-in kits and Use your own Linux image. Distinguishes host support from workload userspace.
- **S07** [Architecture](https://docs.docker.com/ai/sandboxes/architecture) — Workspace storage, storage and persistence, networking. Documented local lifecycle.
- **S08** [Isolation layers](https://docs.docker.com/ai/sandboxes/security/isolation) — Hypervisor and network isolation. Vendor security design, no independent audit.
- **S09** [Default security posture](https://docs.docker.com/ai/sandboxes/security/defaults/) — Workspace, skills and credential defaults. Empty workspace does not remove every integration.
- **S10** [Sandbox environment files](https://docs.docker.com/ai/sandboxes/configuration/environment-files/) — Opening overview and Start an environment. Experimental declarative setup.
- **S11** [sbx cp](https://docs.docker.com/reference/cli/sbx/cp/) — Description and path requirements. Explicit file transfer.
- **S12** [Enable NVIDIA GPU passthrough](https://docs.docker.com/ai/sandboxes/configuration/gpu-passthrough/) — Prerequisites and bundle preparation. Experimental Linux-only passthrough.
- **S13** [Use local and hosted models](https://docs.docker.com/ai/sandboxes/configuration/models/) — Connect a custom endpoint. Reference pattern only for Strata.
- **S14** [Supported agents](https://docs.docker.com/ai/sandboxes/agents/) — Local agent list. CLI choices change with release.
- **S15** [containerd/nerdbox: containerd sandbox runtime using vms](https://github.com/containerd/nerdbox) — Getting Started, Configuring containerd and Running. Experimental upstream component.
- **S16** [libkrun/libkrun](https://github.com/libkrun/libkrun) — Introduction and supported devices. Virtualization under Linux.
- **S17** [libkrun/docs/security-model.md at main · libkrun/libkrun](https://github.com/libkrun/libkrun/blob/main/docs/security-model.md) — Security model, host permissions and virtual devices. Exposure through VMM privileges.
- **S18** [dagsommer/boks](https://github.com/dagsommer/boks) — Verification and prerequisites. Maintainer tests on WSL2, no CachyOS validation.
- **S19** [The Definitive KVM (Kernel-based Virtual Machine) API Documentation — The Linux Kernel documentation](https://docs.kernel.org/virt/kvm/api.html) — KVM API, introduction. Device access prerequisite.
- **S20** [Arch Linux - qemu-system-x86 11.1.4-1 (x86_64)](https://archlinux.org/packages/extra/x86_64/qemu-system-x86/) — Arch x86_64 package listing. Availability, not evidence of installation.
- **S21** [Arch Linux - libkrun 1.19.8-3 (x86_64)](https://archlinux.org/packages/extra/x86_64/libkrun/) — Arch x86_64 package listing. Availability, not evidence of installation.
- **S22** [Security — QEMU documentation](https://www.qemu.org/docs/master/system/security.html) — Untrusted entities, virtualization use case, supported machines, least privilege. Upstream conditions for QEMU security support.
- **S23** [‘microvm’ virtual platform (microvm) — QEMU documentation](https://www.qemu.org/docs/master/system/i386/microvm.html) — Introduction and limitations. Default minimal device model.
- **S24** [Firecracker: Lightweight Virtualization for Serverless Applications](https://www.usenix.org/system/files/nsdi20-paper-agache.pdf) — Agache et al., NSDI 2020, section 3.1. Full paper consulted for design only.
- **S25** [CDE: Using System Call Interposition to Automatically Create Portable Software Packages](https://www.usenix.org/legacy/event/atc11/tech/final_files/GuoEngler.pdf) — Guo and Engler, USENIX ATC 2011, section 4. Uncovered execution paths.
- **S26** [Using reprozip — ReproZip 1.3 documentation](https://docs.reprozip.org/en/stable/packing.html) — Tracing and configuration. Capture scope and sensitive environment variables.
- **S27** [pacman(8) — Arch manual pages](https://man.archlinux.org/man/pacman.8.en) — Query options, --owns. Local package ownership.
- **S28** [CyberShadow/aconfmgr: A configuration manager for Arch Linux](https://github.com/CyberShadow/aconfmgr) — Introduction and first configuration. Inventory includes altered system files.
- **S29** [Optimized Repositories | CachyOS](https://wiki.cachyos.org/features/optimized_repos/) — Zen 4/5 optimized repositories. CPU level matters for reproducibility.
- **S30** [mkosi(1) — Arch manual pages](https://man.archlinux.org/man/mkosi.1.en) — Description and distribution options. Arch package-based build path.
- **S31** [ld.so(8) - Linux manual page](https://man7.org/linux/man-pages/man8/ld.so.8.html) — Loader search and dynamic loading. Static ELF inspection is incomplete.
- **S32** [containers/bubblewrap: Low-level unprivileged sandboxing tool used by Flatpak and similar projects](https://github.com/containers/bubblewrap) — Security model and mount namespaces. Local proof is limited to its configuration.
- **S33** [Strata/docs/DETAILS.md at main · Niko1221/Strata](https://github.com/Niko1221/Strata/blob/main/docs/DETAILS.md) — Tools from MCP servers. Optional server-side tool behavior.
- **S34** [vsock(7) - Linux manual page](https://man7.org/linux/man-pages/man7/vsock.7.html) — Address format. VM transport, not a policy mechanism.
- **S35** [VFIO - “Virtual Function I/O” — The Linux Kernel documentation](https://docs.kernel.org/driver-api/vfio.html) — Groups, devices and usage examples. Group ownership, not reset validation.
- **S36** [mount.ntfs(8) — ntfs-3g — Debian experimental — Debian Manpages](https://manpages.debian.org/experimental/ntfs-3g/mount.ntfs.8.en.html) — Windows hibernation and fast restarting. Mount safety, no QCOW2 guarantee.
- **S37** [libvirt: Disk image chains](https://libvirt.org/kbase/backing_chains.html) — Importance of proper backing chain setup. Parent disk and format requirements.
- **S38** [QEMU disk image utility — QEMU documentation](https://www.qemu.org/docs/master/tools/qemu-img.html) — Check subcommand. Image consistency only.
- **S39** [guestfs-security](https://libguestfs.org/guestfs-security.1.html) — Host kernel and guest filesystem trust. Separate analysis appliance.
- **S40** [libvirt: Domain XML format](https://libvirt.org/formatdomain.html) — Memory backing and locked memory. Locking trades host reclaimability for residency.
- **S41** [Sessions and Context · Pi Documentation](https://docs.pi.dev/latest/sessions) — Control session storage. Directory grouping and override.
- **S42** [Environment variables | ChatGPT Learn](https://learn.chatgpt.com/docs/config-file/environment-variables) — CODEX_HOME and CODEX_SQLITE_HOME. History and credential separation.
- **S43** [How Claude Code works - Claude Code Docs](https://code.claude.com/docs/en/how-claude-code-works) — Work with sessions and resume or fork. Per-directory identity and client semantics.
