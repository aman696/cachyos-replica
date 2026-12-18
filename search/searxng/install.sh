#!/usr/bin/bash
# Runs INSIDE the SearXNG VM once (workspace persists). Downloads SearXNG from GitHub and its Python packages from PyPI
# through the guest proxy (WARP). Records the exact commit and package versions in /workspace/searxng/installed.txt.
set -euo pipefail
d=/workspace/searxng; mkdir -p $d; cd $d
cp /workspace/import/searxng/settings.yml /workspace/import/searxng/start.sh $d/
[ -d src ] || git clone --depth 1 https://github.com/searxng/searxng.git src
[ -d venv ] || python3 -m venv venv
venv/bin/pip install -q -U pip setuptools wheel
venv/bin/pip install -q -r src/requirements.txt
key=$(head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n'); sed -i "s/@SECRET@/$key/" settings.yml
{ echo "searxng commit: $(git -C src rev-parse HEAD)"; venv/bin/pip freeze; } > installed.txt
echo "INSTALLED $(git -C src rev-parse --short HEAD)"
