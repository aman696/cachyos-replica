# Trust records

sha256 records of the local VM images (`base-images.json`), plus older records from the build work (`sources.json`, `inventory.json`, `m6-*.json`). They are **not committed**: they describe images on this machine only. Keep them read-only (`chmod a-w`) on btrfs `/home`; cachy refuses to boot an image whose hash differs.

`base-images.example.json` has the same keys with placeholder hashes. Host-only tests use it through `CACHY_TRUST`.

The scripts that build images and write these records are not on this branch. They are in the tag `archive/pre-restructure-2026-12` (`m3/buildbase.py`, `m4/buildpi.py`):

```bash
git worktree add ../cachy-archive archive/pre-restructure-2026-12
```

They write to the `trust/` folder of **that** worktree, so the new record has to be copied back here. Steps: [docs/installation](../docs/installation/README.md#building-images).
