# 0010: Reconstructed images are validated without the tracer; failures add packages only through the inventory

**Context.** M6.3 turns M6.2 discovery reports into a small bootable base image. It must prove the image works without the tracer, recover from missing dependencies, and never quietly fall back to the 141-package discovery image.

**Decision.**
- **Selection (`plan`):** every package has at least one reason:
  - **evidence:** a path the trace accessed, or a missing name the guest recognised;
  - **pin:** approved in Git, in `workload.json`;
  - **baseline:** `c` = boot core + gcc + make, the 94-package C baseline;
  - **boot-core**;
  - **dependency:** with the parent package and the edge.
- **Rejected dependencies** are recorded with a reason: refused, ambiguous or unknown. An invalid trace, or an unresolved or ambiguous dependency without a pin, stops before building. Ambiguity is never broken by picking the first candidate.
- **Image (`build`):**
  - **Contents:** only packaged files whose sha256 equals the verified index. Modified backup configs, documentation and privacy-excluded paths are left out, each with a reason. Identity files (passwd, group, shadow, hosts and others) are generated, never copied.
  - **Reproducible:** fixed timestamps, UUID and hash seed make identical selections give bit-identical images.
  - **Hash:** computed in RAM, recorded read-only on btrfs (`trust/m6-images.json`), and checked again after the copy.
  - **Storage:** images live in `/mnt/shared/AI/vm/cachy-layers` under the 30 GiB cap. A RAM and cap check runs before every build.
  - **Never touched:** existing images and records are never modified or removed.
- **Validation:**
  - a fresh cachy 1.0 VM from the image, with the validation toolkit (runner, missing-command hook, recognisers) and no tracer;
  - it runs the original commands, and the guest exports the declared output files;
  - the host compares their bytes with golden content kept in `workload.json`, which is never staged into the guest;
  - exit 0 alone is not success.
- **Convergence:** at most 3 rounds. After a failed round:
  - **Diagnosis:** recognised missing names go through `resolve_missing`. If nothing is recognised (for example a wrong result from a fallback path), a traced rerun of the target on the discovery image gives fresh evidence.
  - **No new eligible package** gives an explicit failure that lists what was refused or ambiguous.
  - **Unsatisfiable evidence** (for example a foreign package) fails before any build.
- **Environments:** a validated image is recorded in `trust/m6-environments.json`. The registry is append-only: the current entry is the latest, and history is kept.

**Consequences.**
- **Explicit failure when no eligible package explains a wrong result.** This is intended, and it also catches bugs in the workload's own expected output.
- **Diagnosis needs the discovery image:** a dependency that is not in the discovery image can only be found by a recognised missing name.
