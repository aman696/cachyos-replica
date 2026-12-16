# 0005 — Git repository, ignored evidence, frozen releases

**Context.** Work began as plain folders. Runs produced real agent conversations, serial logs and checkpoints next to the code.

**Decision.** One local Git repository on `main`, created 2026-12-16 with a single honest baseline commit (tag `v1.0.0`); no invented history. `.gitignore` excludes `runs/`, images, machine trust records, caches and the generated `m3/fixture.git` (rebuilt by `m3/make-fixture.sh`, hash pinned). Releases are copied to `releases/cachy-X.Y.Z`, made read-only, and checksummed. Commits use a GitHub no-reply address so the private email is not embedded. SemVer, Conventional Commits, Keep a Changelog, feature branch per milestone.

**Consequences.** Raw evidence stays on disk only; summaries (`RESULTS.md`, `final-regression-*/`) are versioned. A private GitHub remote is prepared but not created until Aman approves the name and contents. No license until Aman chooses.
