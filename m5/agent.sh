#!/usr/bin/bash
# M5 guest agent (runs in the chroot as the only child of init). Setup, then:
#  - interactive login shell on the virtio console /dev/hvc0 (respawned; host attaches with `cachy shell`)
#  - control loop on virtio port "ctl": one request per line "<id> <VERB> [args]", one reply per line "<id> OK|ERR ..."
# Exports (history, selected workspace files) go to virtio port "xfer" as framed, hashed files (xfer.py).
set -uo pipefail
echo -1000 > /proc/self/oom_score_adj     # the agent must survive a guest OOM; commands it runs get normal priority
source /cachy/config.sh                       # host-written, shell-quoted: CACHY_NAME CACHY_SESSION CACHY_PI CACHY_IMPORT_TO CACHY_NET
log() { echo "AGENT $*"; }
port() { local n; for n in /sys/class/virtio-ports/*; do [[ $(cat "$n/name" 2>/dev/null) == "$1" ]] && { echo "/dev/${n##*/}"; return 0; }; done; return 1; }
CTL=$(port ctl) || { log "no ctl port"; exit 1; }
XFER=$(port xfer) || { log "no xfer port"; exit 1; }
RELAY=$(port relay0 || true)
NET=$(port net0 || true)

ip link set lo up 2>/dev/null || python3 - <<'EOF'
import fcntl, socket, struct
s = socket.socket(); ifr = struct.pack('16sH', b'lo', 0)
flags = struct.unpack('16sH', fcntl.ioctl(s, 0x8913, ifr))[1]
fcntl.ioctl(s, 0x8914, struct.pack('16sH', b'lo', flags | 1))
EOF
mkdir -p /var/lib/cachy/history /workspace
cp /cachy/history/*.jsonl /var/lib/cachy/history/ 2>/dev/null || true
nhist=$(ls /var/lib/cachy/history | wc -l)

# imports chosen explicitly on the host (copied, never shared)
imported=0
if [[ -f /cachy/import/manifest.tsv ]]; then
  while IFS=$'\t' read -r sha rel; do
    dest="/workspace/$rel"; mkdir -p "$(dirname "$dest")"
    cp --no-dereference "/cachy/import/files/$rel" "$dest"
    got=$(sha256sum "$dest"); [[ ${got%% *} == "$sha" ]] || { log "import hash mismatch $rel"; exit 1; }
    imported=$((imported + 1))
  done < /cachy/import/manifest.tsv
fi

cat > /etc/profile.d/zz-cachy.sh <<EOF
export PS1='[\u@\h \W]\\$ ' TERM=\${TERM:-xterm-256color}
[ -f /cachy/env.sh ] && . /cachy/env.sh
cd /workspace 2>/dev/null
EOF
if [[ -n $CACHY_PI ]]; then
  mkdir -p /root/.pi/agent
  cat > /root/.pi/agent/models.json <<'EOF'
{"providers":{"strata-local":{"baseUrl":"http://127.0.0.1:8095/v1","api":"openai-completions","apiKey":"relay-no-key",
 "compat":{"maxTokensField":"max_tokens","supportsStore":false},
 "models":[{"id":"qwen4-35b-a3b-ud-iq3_xxs","name":"Qwen4 via host relay","reasoning":true,"input":["text"],
   "contextWindow":131072,"maxTokens":32768,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0},
   "thinkingLevelMap":{"off":"off","minimal":null,"medium":null}}]}}}
EOF
  echo '{"enableInstallTelemetry":false,"quietStartup":true}' > /root/.pi/agent/settings.json
  cat > /usr/local/bin/pi-agent <<EOF
#!/usr/bin/bash
# Pi with conversation history kept outside the OS and outside the workspace (exported to the host at stop/checkpoint)
export HOME=/root PI_OFFLINE=1 PI_TELEMETRY=0
exec node $CACHY_PI/node_modules/@mariozechner/pi-coding-agent/dist/cli.js --model strata-local/qwen4-35b-a3b-ud-iq3_xxs \\
  --tools read,bash,edit,write --no-extensions --no-skills --no-context-files --no-prompt-templates --no-themes \\
  --session-dir /var/lib/cachy/history "\$@"
EOF
  chmod 755 /usr/local/bin/pi-agent
  echo '[[ $- == *i* ]] && echo "cachy: conversation history has $(ls /var/lib/cachy/history | wc -l) session(s); pi-agent -c continues the last one"' >> /etc/profile.d/zz-cachy.sh
fi
if [[ -n $RELAY ]]; then python3 /cachy/relay_guest.py > /tmp/relay.log 2>&1 & fi
if [[ -n ${CACHY_NET:-} && -n $NET ]]; then
  # network = "internet": no network card; HTTP(S) proxy on 127.0.0.1:3128 whose only exit is the host filter (WARP, public sites only)
  if [[ ! -s /etc/ca-certificates/extracted/tls-ca-bundle.pem && -f /cachy/mozilla.trust.p11-kit ]]; then
    install -m 644 /cachy/mozilla.trust.p11-kit /usr/share/ca-certificates/trust-source/mozilla.trust.p11-kit   # tmpfs overlay
    update-ca-trust extract || log "update-ca-trust failed"
  fi
  python3 /cachy/net_guest.py "$NET" 3128 > /tmp/net.log 2>&1 &
  for _ in $(seq 50); do (exec 3<>/dev/tcp/127.0.0.1/3128) 2>/dev/null && break; sleep 0.1; done
  P=http://127.0.0.1:3128
  export http_proxy=$P https_proxy=$P HTTP_PROXY=$P HTTPS_PROXY=$P no_proxy=127.0.0.1,localhost NO_PROXY=127.0.0.1,localhost
  printf 'export http_proxy=%s https_proxy=%s HTTP_PROXY=%s HTTPS_PROXY=%s no_proxy=127.0.0.1,localhost NO_PROXY=127.0.0.1,localhost\n' $P $P $P $P >> /etc/profile.d/zz-cachy.sh
  printf 'export npm_config_proxy=%s npm_config_https_proxy=%s\n' $P $P >> /etc/profile.d/zz-cachy.sh
fi
SVC=$(port svc0 || true)
if [[ -n ${CACHY_SERVE:-} && -n $SVC ]]; then python3 /cachy/svc.py guest "$SVC" "$CACHY_SERVE" > /tmp/svc.log 2>&1 & fi
if [[ -s /cachy/setup.sh ]]; then (cd /workspace && bash /cachy/setup.sh) > /tmp/setup.log 2>&1 || log "setup.sh failed (see /tmp/setup.log)"; fi

( echo 0 > /proc/self/oom_score_adj; while :; do setsid -c -w env TERM=xterm-256color bash -l < /dev/hvc0 > /dev/hvc0 2>&1; sleep 0.3; done ) &
shell_loop=$!

exec 4<>"$CTL"
exec 9>/tmp/cachy-ctl.lock
reply() { flock -x 9; printf '%s\n' "$*" >&4; flock -u 9; }
reply "0 EVENT ready imported=$imported history=$nhist nproc=$(nproc) mem_kib=$(awk '/MemTotal/{print $2}' /proc/meminfo) workspace_kib=$(df -k --output=size /workspace | tail -1 | tr -d ' ')"
log "ready"
while IFS=' ' read -r -u 4 id verb a1 a2 rest; do
  [[ $id =~ ^[0-9]{1,9}$ ]] || continue
  case $verb in
    PING) reply "$id OK PONG" ;;
    RUN)  # a1 = base64 command, a2 = timeout seconds; runs in the background so control stays responsive
      ( cmd=$(printf %s "$a1" | base64 -d); t=${a2:-600}; [[ $t =~ ^[0-9]+$ ]] || t=600
        echo 0 > /proc/self/oom_score_adj; out=$(mktemp); cd /workspace || { reply "$id ERR no /workspace"; exit; }; timeout -k 5 "$t" bash -lc "$cmd" > "$out" 2>&1 < /dev/null; rc=$?
        reply "$id OK $rc $(tail -c 65536 "$out" | base64 -w0)"; rm -f "$out" ) & ;;
    EXPORT) python3 /cachy/xfer.py "$XFER" "$CACHY_SESSION" "$id" ws /workspace "$a1" && reply "$id OK sent" || reply "$id ERR export failed" ;;
    HISTORY) sync; python3 /cachy/xfer.py "$XFER" "$CACHY_SESSION" "$id" history /var/lib/cachy/history '*' && reply "$id OK sent" || reply "$id ERR history failed" ;;
    FREEZE) sync; fsfreeze -f /workspace && reply "$id OK frozen" || reply "$id ERR freeze failed" ;;
    THAW) fsfreeze -u /workspace && reply "$id OK thawed" || reply "$id ERR thaw failed" ;;
    WINSIZE) [[ $a1 =~ ^[0-9]{1,4}$ && $a2 =~ ^[0-9]{1,4}$ ]] && stty -F /dev/hvc0 rows "$a1" cols "$a2" && reply "$id OK" || reply "$id ERR" ;;
    STOP)
      python3 /cachy/xfer.py "$XFER" "$CACHY_SESSION" "$id" history /var/lib/cachy/history '*' || true
      kill "$shell_loop" 2>/dev/null; fstrim /workspace 2>/dev/null; sync
      reply "$id OK stopping"; exec 4>&-; exit 0 ;;
    *) reply "$id ERR unknown verb" ;;
  esac
done
log "control channel closed"
exit 0
