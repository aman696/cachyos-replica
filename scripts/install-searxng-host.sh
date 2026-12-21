#!/usr/bin/bash
# One-time install of SearXNG on the host for kestrel chat mode (downloads from GitHub and PyPI).
# Installs into an uncompressed folder on /mnt/shared; skips utils/templates (file names NTFS cannot store).
set -euo pipefail
D=${SEARXNG_HOST_DIR:-/mnt/shared/AI/searxng-host}
HERE=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "$D"; cd "$D"
if [ ! -d src/.git ]; then
  git clone -q --depth 1 --no-checkout https://github.com/searxng/searxng.git src
  git -C src sparse-checkout set --no-cone '/*' '!/utils/templates/'
  git -C src checkout -q
fi
[ -d venv ] || python3 -m venv --copies venv
venv/bin/pip install -q -U pip setuptools wheel
venv/bin/pip install -q -r src/requirements.txt 'httpx-socks[asyncio]' socksio
key=$(head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n')
sed -e "s/@SECRET@/$key/" -e 's#port: 8888#port: 8890#' -e 's#      - http://127.0.0.1:3128#      - socks5h://127.0.0.1:40000#' \
  "$HERE/search/searxng/settings.yml" > settings.yml
chmod 600 settings.yml
{ echo "searxng commit: $(git -C src rev-parse HEAD)"; venv/bin/pip freeze; } > installed.txt
echo "installed SearXNG $(git -C src rev-parse --short HEAD) in $D"
