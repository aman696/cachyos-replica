#!/usr/bin/bash
# Starts SearXNG on 127.0.0.1:8888 inside the VM (cachy's svc channel exposes only that port to the host).
d=/workspace/searxng
[ -x $d/venv/bin/python ] || { echo "searxng not installed yet"; exit 0; }
cd $d/src
SEARXNG_SETTINGS_PATH=$d/settings.yml setsid nohup $d/venv/bin/python -m searx.webapp > /tmp/searxng.log 2>&1 < /dev/null &
for _ in $(seq 100); do (exec 3<>/dev/tcp/127.0.0.1/8888) 2>/dev/null && { echo "searxng up"; exit 0; }; sleep 0.2; done
echo "searxng did not start; see /tmp/searxng.log"
