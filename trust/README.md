# Trust records

Machine-specific sha256 records of local images (`base-images.json`, `sources.json`, later `layers.json`). They are **not committed**: they describe images on this machine only. Keep them read-only (`chmod a-w`) on btrfs `/home`; cachy refuses to boot an image whose hash differs.

`base-images.example.json` has the same keys with placeholder hashes. Host-only tests use it through `CACHY_TRUST`.
