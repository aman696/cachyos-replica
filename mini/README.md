# CachyOS mini instance

A disposable C build test for x86-64 CachyOS, run on 16 December 2026. See run.log for the initial output. The two userspace sessions succeeded. Hardware virtualization was unavailable in the execution session.

## Reproduce

Extract this ZIP to its own folder. From that folder as an ordinary user, run

    python3 -I -B -u replica.py

Requires Bash, Python 3, GCC, glibc headers, binutils, coreutils, util-linux unshare, Bubblewrap, GNU cpio, gzip, working unprivileged user and network namespaces, and executable /tmp. The linker scripts and compiler paths match the tested GCC 16.2.1 CachyOS layout. Different toolchains may need adjustments. No downloads or package installation occur.

The script builds a fresh compressed initramfs from selected local tools and their dependencies. It unpacks it twice under /tmp. Run one leaves a temporary /etc edit, an executable and two synthetic data files. Only summary.txt and history.jsonl pass to run two through the parent process. The second run checks the old executable and edit are absent, recompiles, and verifies both records. No real session or credential is imported. The temporary roots and in-memory records are discarded on normal exit.

The original 33,965,351-byte image passed gzip verification. It is regenerated locally to avoid distributing system binaries. Archive hashes may vary with timestamps, inode numbers and tool versions. To retain a copy, choose an unused filename with --save-image ./cachy-mini.cpio.gz.

## Limits

The userspace trial shares the host kernel. UID 0 is mapped in a user namespace. The test checks selected paths, a host marker, and the list of network interfaces. It cannot establish containment against a hostile agent. Use the bundled test only. Do not replace its input with untrusted code. This is a compiler subset, not a complete CachyOS installation. The recorded elapsed times cover the sandbox command including compilation, excluding image generation and unpacking. CPU affinity is one logical CPU. The 256 MiB limit is on each test process's virtual address space, excluding the host builder.

## Optional VM trial, unverified

    python3 -I -B -u replica.py --kvm

After the two userspace checks, the optional path requires /usr/bin/qemu-system-x86_64, readable and writable /dev/kvm, and /boot/vmlinuz-linux-cachyos. If unavailable, the command exits unsuccessfully. The VM uses Q35 with KVM, one vCPU and 512 MiB, boots directly from the local kernel and generated initramfs, and has no disk, shared directory, network adapter or GPU attached. It runs the compile test once. The launcher waits up to 60 seconds for REPLICA_OK and VM_TEST_PASS over serial, then terminates QEMU. Cross-boot restoration is untested. No VM boot was observed on the initial run.
