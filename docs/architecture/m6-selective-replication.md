# M6: automatic selective environment replication. Architecture proposal

Status: proposal approved 2026-12-16. Update 2026-12-19: M6.1–M6.3 implemented (see their design docs and RESULTS.md); M6.4 and M6.5 not started.
Builds on cachy 1.0.0 (frozen in `releases/cachy-1.0.0`).

## 1. Goal

Given a project, M6 should automatically produce the smallest CachyOS guest environment that can build and test it. It uses only packages and system configuration already present on this host, and every step is reproducible.

The output is a cachy manifest plus trusted, content-addressed image layers. Repeating the process for a second project reuses the layers the two projects share.

Not in scope:
- copying the host as a whole, or any home-directory data by default
- installing packages from the network (a decision for Aman, §11)
- GPU passthrough and cloud credentials (still deferred)

## 2. Invariants (these hold at every stage)

| # | Invariant | How it's enforced |
|---|---|---|
| I1 | **No project code runs on the host.** That includes build scripts, package-manager hooks, test runners and parsers of project files. | Project bytes are copied into the VM unparsed. The only project-derived data the host reads are framed exports from the guest: package names, paths and hashes, all validated against the host's own database. |
| I2 | **No package scriptlets run on the host.** 62 installed packages have `.INSTALL` scripts. | Images are assembled from installed files, as in M3, with `mkfs.ext4 -d`. Scriptlet effects are reproduced by generated, declarative files (§7) or run inside the guest. |
| I3 | **No personal files are read on the host.** | The host reads only (a) the pacman database, (b) package-owned files, verified against the package's mtree sha256 before copying, and (c) /etc files allowlisted in §7. Unowned files (870 in /etc, 7 in /usr/local) and everything in /home are never read automatically. Home files enter only through cachy's explicit import, with its existing credential refusals. |
| I4 | **No root on the host.** | Everything runs as aman. Root-only files (11 configs, plus SUID helpers) are skipped or generated, never read with sudo. |
| I5 | **No guest filesystem is mounted on the host.** | Guest results leave only through the framed, hashed, capped export channel used since M2. |
| I6 | **Images are trusted only through records on btrfs `/home`.** | Every layer gets a sha256 record in `~/cachyos-replica/trust/layers.json` (read-only file), checked at every boot as base images are today. |
| I7 | **The guest stays offline.** | Discovery and validation VMs have no network. The model relay is not used in M6. |
| I8 | **Existing safety limits are unchanged.** | Includes the M5 limits and the Qwen/RAM/VRAM/AC rules. Discovery VMs run under the same systemd scope caps. |

## 3. What the host has (measured 2026-12-16, read-only)

| Fact | Value | Consequence |
|---|---|---|
| Installed packages | 1344 (246 explicit, 20 foreign/AUR) | The source of every layer |
| Package-owned files | 476,507 | The path → package ownership index |
| Package archives in pacman's cache | 40 | **Pristine package contents are mostly unavailable**, so files must come from the installed tree, checked against mtree |
| Packages with install scriptlets | 62 | Their effects must be re-created declaratively (§7) |
| Config files under %BACKUP% | 643: 605 unchanged, 24 modified, 11 root-only, 3 missing | Unchanged ones can be copied after the hash check. Modified ones go through §7. Pristine copies of the 24 modified files don't exist locally. |
| Unowned files | /etc 870, /usr/local 7, /opt 0 | Never copied automatically |
| Dependency closures (from local db) | C toolchain: 83 packages, 0.56 GiB · Python: 37, 0.22 GiB · Node.js: 50, 0.28 GiB · Rust: 92, 1.45 GiB · base-devel: 152, 1.10 GiB · Qt6: 139, 0.69 GiB · whole system: 1342, 19.6 GiB | A typical project needs 2–8% of the system |
| Kernel features | fanotify built in, with permission events; overlayfs supports stacked lower layers | Discovery tracer and layered images need no new host software |
| Tracing tools on the host | strace, bpftrace and ltrace not installed | The tracer will be ours: a small static C program run only inside the guest |

## 4. Pipeline

```
 HOST (data only)                                   GUEST (offline, disposable)
 ───────────────────────────────────────────────    ───────────────────────────────────────────
 A. Inventory: pacman db → package graph,
    ownership index, mtree hashes
            │
 B. Discovery image: verified layers for a
    bounded superset (core + chosen toolchains)
            │  read-only disks
            └────────────────────────────────────►  C. Discovery run
                                                       project copied in (cachy import rules)
                                                       declared build/test commands run under
                                                       the fanotify tracer, plus in-guest static
                                                       scans (ELF NEEDED, interpreters, shebangs)
            ┌────────────────────────────────────◄     export: accessed paths, missing commands
            │  framed export (paths, names, hashes)    and headers, exit codes, output hashes
 D. Resolve: paths → owning packages → closure;
    validate every name against the local db
            │
 E. Configuration policy: generate / copy-verified
    / sanitize / never (§7)
            │
 F. Incremental generation: reuse existing layers,
    build only the missing ones, record trust
            │  minimal layered image
            └────────────────────────────────────►  G. Validation run in a fresh VM
                                                       same commands, no tracer; outputs must
                                                       match the discovery run. On a miss, report
            ┌────────────────────────────────────◄     what was missing; at most 3 rounds
 H. Emit cachy manifest + resolution report
```

## 5. Package ownership and dependency graph (stage A, host)

- **Parsing:** the host reads `/var/lib/pacman/local/*/{desc,files,mtree}`, never runs `pacman`, and builds three indexes:
  - **owner:** absolute path → package, covering all 476,507 files. Directories are shared, not owned.
  - **graph:** a DEPENDS/PROVIDES graph. Virtual names (for example `sh`, `libgl`) resolve to the installed provider. OPTDEPENDS are kept as optional edges and included only when the trace shows they're needed.
  - **basename:** file name → paths. This turns a guest report like "missing `zlib.h`" or "command not found: `cmake`" into candidate packages, the way `pkgfile` does but offline.
- **Verification:** every file put into an image is hashed and compared with its package's mtree sha256 before use, as in M3. A mismatch excludes the whole package and is reported, never silently copied.
- **What it reads:** only package metadata and package-owned files.
- **Limits:**
  - Build-only dependencies (makedepends) of packages that aren't installed can't be known, since only installed packages are visible.
  - The 20 foreign packages have no signature provenance. They're excluded unless Aman opts in (§11).

## 6. Runtime dependency discovery (stage C, guest)

The guest boots a **discovery image**: the core closure (the M3 base, 134 packages) plus layers for the toolchains named in the project manifest or chosen by Aman, for example `toolchains = ["c", "python"]`.

- **The project:** it arrives through cachy's explicit import. The host copies the bytes and does not open or parse them.
- **Discovery commands:** taken from the project manifest (`build = [...]`, `test = [...]`), or from an approved preset per build system (`make`, `cmake`, `meson`, `cargo`, `npm ci --offline`, `pytest`). Presets are interpreted in the guest only.

### The `cachy-trace` tracer

A static C binary, built from our own source like init.c:

- **How it works:** it marks the read-only lower mounts with fanotify (`FAN_MARK_FILESYSTEM`; events `FAN_OPEN`, `FAN_OPEN_EXEC`, `FAN_ACCESS`) and records each distinct path that was opened or executed.
- **Why the lower mounts:** they hold only package files, so the trace naturally excludes the project and temporary files.
- **Missing things:** fanotify does not report failed lookups. Two guest-side mechanisms cover them:
  - a bash `command_not_found_handle` hook that logs each missing command
  - recognisers for compiler and loader errors, such as `fatal error: X: No such file`, `cannot find -lX` and `error while loading shared libraries: X`. Only the extracted names are exported.

### Static scans, all in the guest

- ELF `DT_NEEDED` and `PT_INTERP` for every binary the project produces
- shebang interpreters
- `pkg-config --print-requires`
- Python: `python -X importtime` during tests

These scans parse untrusted project files, so they belong in the guest.

### Coverage

Discovery only sees code paths the commands exercised. To compensate:
1. Always keep the full dependency closure of every traced package. A package is never split.
2. Run the union of build and test commands.
3. Allow manifest pins: `keep = ["gdb"]`.
4. Validate in a separate, untraced VM (stage G).

### Export

The trace is a sorted list of paths and names (typically a few thousand lines). It goes through the framed channel, capped at 4 MiB. The host accepts only absolute paths that exist in its ownership index. Anything else is discarded and counted.

## 7. Configuration sanitization (stage E)

The default is **generate, don't copy**. Every /etc path in an image falls into exactly one class:

| Class | Examples | Action |
|---|---|---|
| **Generated** (identity and machine state) | passwd, group, shadow, gshadow, hostname, hosts, machine-id, fstab, resolv.conf, subuid/subgid, locale.conf | Written fresh from a template. Only root plus system users are derived from package sysusers.d data; never aman's account, groups or hashes |
| **Verified default** | the 605 unchanged %BACKUP% files, plus package-owned non-backup files | Copied only if the hash matches mtree |
| **Sanitized allowlist** | pacman.conf (local repo only), makepkg.conf (keep CFLAGS/MAKEFLAGS; drop PACKAGER, GPGKEY), ld.so.conf.d, profile.d of toolchain packages | Rewritten by per-file rules, then scanned (below) |
| **Never** | pacman.d mirrorlists/keyrings, ufw, greetd, NetworkManager, ssh host keys, sudoers, cron, systemd units and timers, anything root-only, the 870 unowned files | Omitted |
| **Modified, no rule** (part of the 24) | e.g. /etc/default/* | Omitted and listed in the report. The package's built-in default applies. Restoring the pristine file would need its archive, which needs network (§11) |

**Scriptlet effects** (62 packages): the needed parts are re-created declaratively:
- `sysusers.d` → users and groups
- `tmpfiles.d` → directories
- `ldconfig` → run in the guest at first boot
- `glib-compile-schemas` and similar triggers → run in the guest

**Secret scanner.** It runs on everything in the "sanitized allowlist" class, and on any file a user explicitly adds. It rejects files containing:
- private-key headers
- token-shaped strings (GitHub, OpenAI and Anthropic prefixes, high-entropy base64 ≥ 32 characters next to `key|token|secret|password`)
- email addresses
- the host's username, hostname or LAN addresses

The rule is reject, not redact, so it can't fail silently. The report says which rule fired. File contents are never logged.

## 8. Incremental generation (stage F)

- **Layers:** an image is a stack of read-only ext4 layers, mounted as overlay `lowerdir=Ln:…:L1`. The init change is small: disks with serial `layer-N` stack above `base`.
- **Package groups:** packages are grouped deterministically into layers:
  - **core:** today's base, 134 packages
  - **toolchain layers:** c, python, node, rust, … from §3's closures
  - **one project-delta layer:** whatever is left
- **Content addressing:** layer key = sha256 of the sorted `name=version-rel` list, the per-file mtree hashes, and the builder version.
  - Same key → reuse the existing image; nothing is rebuilt.
  - Images live in `/mnt/shared/AI/vm/cachy-layers/<key>.img`, with trust records in `~/cachyos-replica/trust/layers.json`.
- **Each package lives in exactly one layer.** Shared directories are harmless. A file-ownership conflict across layers is a build error.
- **Host upgrades:** after `pacman -Syu`, the inventory diff marks only layers whose package versions changed as stale. Old layers stay valid for existing sessions until garbage-collected.
- **Expected cost** (estimated from §3 closures): a C project pulls in 0 new layers when core + c already exist. A new Rust project builds one layer of about 1.5 GiB once, about 30–60 s with `mkfs.ext4 -d` on this machine (to be measured in M6.5).

**Output:** a cachy manifest extended with `layers = ["core@<key>", "c@<key>", "proj-x@<key>"]`, plus `resolution.json`. The report records why each package is present (trace path, closure edge or pin), what was refused, and which configs were generated or omitted.

## 9. Validation (stage G)

1. A fresh VM boots from the minimal layer stack, without the tracer, and runs the same commands.
2. Pass conditions: the same exit codes, and the same hashes of declared outputs (binaries, test logs), as the discovery run in the superset image.
3. If validation fails, the guest exports only the "missing" names (§6). The host resolves them and builds a delta layer.
4. At most 3 rounds. After that, stop and report; don't widen silently.
5. Reproducibility: two validation runs in fresh VMs must produce identical output hashes. This is the M3.2 criterion.

## 10. Security analysis per stage

| Stage | What the host touches | Risk and mitigation |
|---|---|---|
| A, F | pacman db, package-owned files | System files only, all hash-checked. Malicious package content would be a pacman/repository problem; mtree comparison detects local tampering. |
| B, G | Boots VMs | Same isolation as cachy 1.0: no network, no GPU, no shared folders, seccomp, cgroup caps. |
| C | Project bytes copied in | The host never parses or executes them. A hostile project can only lie in its trace. |
| D | Trace from the guest | Treated as untrusted. It can only name paths and packages that already exist on the host, so the worst case is extra or missing packages, never host files outside the package set. Validation catches "missing"; the report shows "extra". |
| E | Allowlisted /etc files | Allowlist plus scanner. Default is generate. Unowned, root-only and modified files without a rule are omitted. |
| Output | Layer images | Content-addressed, recorded on btrfs, verified at every boot. |

**Residual risks:**
- A project can make discovery pull in more packages than it needs. The result is a larger, not leakier, image, since every package is a host system package.
- Package files themselves may carry build-host strings. Accepted: they're public package contents.
- Coverage gaps (§6) can produce an image that passes validation but lacks a rarely used tool. Mitigated by closures and pins.

## 11. Decisions needed from Aman before implementation

1. **Pilot project:** which real repository to try first, and whether it may be imported. Until then: fixture, zlib and a synthetic Python+C project.
2. **Discovery superset:** toolchain layers to pre-build (proposal: core, c, python, node; rust later).
3. **Foreign/AUR packages (20):** exclude (proposal), or allow named ones.
4. **Network for pristine packages:** fetching the archive of a package whose config was modified, or that's missing from cache, is a download and an external service. Proposal: no. Omit those files and report them.
5. **Dotfiles:** none by default (proposal). Allow an explicit per-file list (e.g. `.gitconfig` stripped of user.email) through the existing import refusals.
6. **Storage budget:** for `/mnt/shared/AI/vm/cachy-layers` (proposal: 30 GiB cap with least-recently-used cleanup), and the CPU/RAM limits for discovery VMs (proposal: 2 CPU, 2 GiB, same scope caps).

## 11a. Amendments after M6.1 (2026-12-16)

- **Core:** "core" in §6 and §8 means the **boot core**: closure of `filesystem bash coreutils util-linux gawk python`, 55 packages, 0.30 GiB ([ADR 0007](../decisions/0007-boot-core-split.md)). The 134-package M3 base is boot core 55 + C 37 + other 42.
- **M6.3 acceptance:** package count ≤ |boot core ∪ C closure| (94 today), not ≤ 83.
- **Tracer:** FAN_MARK_FILESYSTEM on each read-only lower layer, validated across OverlayFS ([ADR 0008](../decisions/0008-fanotify-lower-filesystem-mark.md)). fanotify reports resolved symlink targets.
- **Eligibility:** beyond foreign packages, packages from non-official sync repositories, and packages not pgp-validated, are ineligible.
- **Index location:** `/mnt/shared/AI/vm/cachy-index/inventory.sqlite` (120 MiB, rebuildable); staging in tmpfs.
- **Storage budget:** 30 GiB for layers, allocated on demand; never garbage-collect layers referenced by sessions.

## 12. Milestones

| Milestone | Content | Acceptance |
|---|---|---|
| M6.1 | Inventory and indexes (host-only, unit-tested): ownership, graph, basename, mtree verification, inventory diff | Owner lookups match `pacman -Qo` on 1000 sampled paths. The read audit shows no access outside the pacman db and owned files. |
| M6.2 | `cachy-trace` (static C, fanotify) and discovery guest; fixture + zlib | The trace for zlib names gcc, make, binutils and glibc. Tracer overhead < 20%. The trace export passes the strict parser; a hostile trace is refused. |
| M6.3 | Resolver, minimal image, validation loop | zlib: the minimal image passes `make test` with the same hashes as M3.2. Package count ≤ boot core ∪ C closure (94; amended, §11a). ≤ 3 rounds. |
| M6.4 | Config policy and secret scanner | Every /etc file is classified. The scanner catches planted test secrets (key, token, email, username) with zero false accepts. No aman/host strings in any image. |
| M6.5 | Layers and incremental generation; cachy integration (`layers =`) | A second project reuses shared layers (0 rebuilds). An upgrade simulation invalidates only affected layers. Build and boot times measured. |
| M6.6 | Pilot on a real project | Requires decision 1 |

Every milestone keeps cachy 1.0 and the M2–M5 regression suites passing, and reports results before the next one starts.
