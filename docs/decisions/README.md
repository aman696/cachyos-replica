# Decision records

Short ADRs: context, decision, consequences. Superseded records stay, marked as such.

| # | Decision | Status |
|---|---|---|
| [0001](0001-kvm-direct-boot.md) | KVM guests with direct kernel boot, not containers | Accepted |
| [0002](0002-framed-export.md) | Framed export channel; never mount guest filesystems | Accepted |
| [0003](0003-trust-on-btrfs.md) | Image trust records on btrfs `/home`, images on NTFS | Accepted |
| [0004](0004-relay-and-engine-gate.md) | Model access only through an allowlisting relay with a fail-closed engine gate | Accepted |
| [0005](0005-repository-policy.md) | Git repository, ignored evidence, frozen releases | Accepted |
| [0006](0006-storage-policy.md) | Large artifacts on `/mnt/shared/AI/vm`, no silent fallback | Accepted |
| [0007](0007-boot-core-split.md) | Split the 134-package base into a 55-package boot core and toolchain layers | Accepted (M6.1) |
| [0008](0008-fanotify-lower-filesystem-mark.md) | Trace discovery with a fanotify filesystem mark on each read-only lower layer | Accepted (M6.1) |
| [0009](0009-discovery-trust-model.md) | Discovery in disposable cachy 1.0 guests; all guest results untrusted; aliases never selected | Accepted (M6.2) |
| [0010](0010-reconstruction-and-validation.md) | Reduced images validated without the tracer against golden outputs; ≤ 3 rounds; never fall back to the full image | Accepted (M6.3) |
| [0011](0011-network-scope.md) | Opt-in internet only through a host filter and Cloudflare WARP; no NIC, no LAN, fail closed | Accepted (network scope) |
| [0012](0012-tor-network-mode.md) | `network = "tor"`: same filter, names resolved by Tor, v3 .onion only, own circuits per session | Accepted (deep search S1) |
| [0013](0013-scouts-and-gate.md) | Research scouts (script / agent / hybrid), harness-neutral engine, fail-closed clear-web Tor HTTPS, host gate contract | Accepted (deep search) |
| [0014](0014-tor-window.md) | Tor window: Tor Browser in a throwaway VM, screen out as RFB, own image from signed packages | Accepted (kestrel gui) |
