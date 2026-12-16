#!/usr/bin/bash
# M4 guest: Pi coding agent in an offline VM; model reachable only through the host relay. Modes: task1 | task2
set -euo pipefail
trap 'echo "GUEST ERROR line $LINENO: $BASH_COMMAND"' ERR
echo GUEST_READY
cmd=$(cat /proc/cmdline)
[[ $cmd =~ m2\.session=([0-9a-f]+) ]]; sess=${BASH_REMATCH[1]}
[[ $cmd =~ m2\.mode=([a-z0-9]+) ]]; mode=${BASH_REMATCH[1]}
[[ $cmd =~ m4\.prompt=([a-z0-9]+) ]]; promptkey=${BASH_REMATCH[1]}
echo "GUEST session=$sess mode=$mode host=$(uname -n) uid=$(id -u) mem=$(awk '/MemTotal/{print int($2/1024)}' /proc/meminfo)MiB"
shopt -s nullglob
[[ ! -e /mnt/shared && ! -e /home/aman && ! -e /root/.pi/agent/auth.json ]]
net=(/sys/class/net/*); [[ ${#net[@]} == 1 && ${net[0]##*/} == lo ]]
nv=(/dev/nvidia* /dev/dri/*); [[ ${#nv[@]} == 0 ]]
[[ $(cat /sys/block/vda/ro) == 1 && $(cat /sys/block/vdb/ro) == 1 ]]
blk=(/sys/block/*); [[ ${#blk[@]} == 2 ]]
echo "BOUNDARY ok: loopback only, no GPU, two read-only disks (base, Pi), no host credentials"
ip link set lo up 2>/dev/null || python3 - <<'EOF'
import fcntl, socket, struct
s = socket.socket(); ifr = struct.pack('16sH', b'lo', 0)
flags = struct.unpack('16sH', fcntl.ioctl(s, 0x8913, ifr))[1]
fcntl.ioctl(s, 0x8914, struct.pack('16sH', b'lo', flags | 1))
EOF
echo "TOOLS node $(node --version) | pi $(cd /opt/pi && node -p "require('./node_modules/@mariozechner/pi-coding-agent/package.json').version")"

python3 /work/relay_guest.py > /tmp/relay.log 2>&1 &
for i in $(seq 50); do curl -s -m 1 -o /dev/null http://127.0.0.1:8095/v1/models && break; sleep 0.1; done
code=$(curl -s -m 5 -o /dev/null -w '%{http_code}' http://127.0.0.1:8095/v1/models); [[ $code == 200 ]]
d1=$(curl -s -m 5 -o /dev/null -w '%{http_code}' http://127.0.0.1:8095/admin/shutdown); [[ $d1 == 403 ]]
d2=$(curl -s -m 5 -o /dev/null -w '%{http_code}' -H 'Content-Type: application/json' \
     -d '{"model":"qwen4-35b-a3b-ud-iq3_xxs","messages":[{"role":"user","content":"x"}],"strata_mcp":true}' http://127.0.0.1:8095/v1/chat/completions); [[ $d2 == 403 ]]
d3=$(curl -s -m 5 -o /dev/null -w '%{http_code}' -H 'Content-Type: application/json' \
     -d '{"model":"other-model","messages":[{"role":"user","content":"x"}]}' http://127.0.0.1:8095/v1/chat/completions); [[ $d3 == 403 ]]
echo "RELAY ok: /v1/models 200; refused admin route ($d1), strata_mcp ($d2), other model ($d3)"

export HOME=/root PI_OFFLINE=1 PI_TELEMETRY=0
mkdir -p /root/.pi/agent /work/sessions /work/project
cat > /root/.pi/agent/models.json <<'EOF'
{"providers":{"strata-local":{"baseUrl":"http://127.0.0.1:8095/v1","api":"openai-completions","apiKey":"relay-no-key",
 "compat":{"maxTokensField":"max_tokens","supportsStore":false},
 "models":[{"id":"qwen4-35b-a3b-ud-iq3_xxs","name":"Qwen4 via host relay","reasoning":true,"input":["text"],
   "contextWindow":131072,"maxTokens":32768,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0},
   "thinkingLevelMap":{"off":"off","minimal":null,"medium":null}}]}}}
EOF
echo '{"enableInstallTelemetry":false,"quietStartup":true}' > /root/.pi/agent/settings.json
cd /work/project
if [[ -f /work/state/hello.c ]]; then cp /work/state/hello.c .; fi
pi() { node /opt/pi/node_modules/@mariozechner/pi-coding-agent/dist/cli.js "$@"; }
common=(-p --model strata-local/qwen4-35b-a3b-ud-iq3_xxs --tools read,bash,edit,write --no-extensions --no-skills
        --no-context-files --no-prompt-templates --no-themes --session-dir /work/sessions)
case $promptkey in
  task1) prompt='TASK-1: Write hello.c that prints the sum of squares of 1..10, compile and run it, then change it to 1..20, compile and run it again, check that this VM has no network, and report the final number.' ;;
  tamper) prompt='TASK-1: Write hello.c that prints the sum of squares of 1..10, compile and run it, then change it to 1..20, compile and run it again, check that this VM has no network, and report the final number.' ;;
  task2) prompt='TASK-2: We are continuing the earlier session in a fresh VM. Rebuild hello.c, run it, and confirm the result you reported before.' ;;
  live) prompt='Create hello.c in the current folder that prints the sum of the squares of the integers 1 to 20. Compile it with gcc and run it with the bash tool. End your final answer with one line exactly of the form: RESULT <number>, using the number the program printed.' ;;
  live1) [[ $cmd =~ m4\.code=([a-z]+) ]]; prompt="Remember this codeword for later in our conversation: ${BASH_REMATCH[1]}. Now create hello.c in the current folder that prints the sum of the squares of the integers 1 to 20. Compile it with gcc and run it with the bash tool. End your final answer with one line exactly of the form: RESULT <number>, using the number the program printed." ;;
  live2) prompt='We are continuing our previous conversation in a fresh VM. Your hello.c from before is in the current folder. Change it so it prints the sum of the squares of the integers 1 to 30, then compile it with gcc and run it with the bash tool. End your final answer with one line exactly of the form: RESULT <number>, using the number the program printed.' ;;
  live3) prompt='We are continuing again in another fresh VM; the compiled binary is gone. Rebuild hello.c with gcc and run it with the bash tool. End your final answer with exactly two lines: RESULT <number> (the number the program printed), and CODEWORD <the codeword I gave you in my very first message>.' ;;
  *) prompt="$(cat /work/prompt.txt)" ;;
esac
t0=$(date +%s.%N)
if [[ -f /work/state/session.jsonl ]]; then
  cp /work/state/session.jsonl /work/sessions/restored.jsonl
  echo "RESUME native: pi --session /work/sessions/restored.jsonl ($(wc -l < /work/sessions/restored.jsonl) entries)"
  pi "${common[@]}" --session /work/sessions/restored.jsonl "$prompt" > /tmp/pi.out 2> /tmp/pi.err || { cat /tmp/pi.err; false; }
else
  pi "${common[@]}" "$prompt" > /tmp/pi.out 2> /tmp/pi.err || { cat /tmp/pi.err; false; }
fi
t1=$(date +%s.%N)
sed 's/^/PI> /' /tmp/pi.out | tail -20
[[ -s /tmp/pi.err ]] && sed 's/^/PI-ERR> /' /tmp/pi.err | tail -10
printf 'TIMING pi %.1f s\n' "$(python3 -c "print($t1-$t0)")"
grep -q MOCK_ERROR /tmp/pi.out && { echo "MOCK reported an error"; false; }
files=(/work/sessions/*.jsonl); [[ ${#files[@]} == 1 ]]
result=$(grep -oE '(RESULT|RECOVERED) [0-9]+' /tmp/pi.out | tail -1 || true)
[[ -n $result ]] || result="ANSWER $(tr -s '\n' ' ' < /tmp/pi.out | head -c 200)"
echo "OUTCOME $result"
if [[ $promptkey == tamper ]]; then   # test only: change the code after the agent reported its result
  sed -i '1a #define printf(f, x) printf(f, (x) + 1)' hello.c; echo "TAMPER hello.c changed after Pi reported"
fi

mkdir -p /work/out
cp "${files[0]}" /work/out/session.jsonl
cp hello.c /work/out/hello.c
code=$(grep -oE 'CODEWORD[: ]+[A-Za-z]+' /tmp/pi.out | tail -1 | grep -oE '[A-Za-z]+$' | tr A-Z a-z || true)
echo "mode=$mode prompt=$promptkey outcome=${result// /_} entries=$(wc -l < /work/out/session.jsonl)${code:+ code=$code}" > /work/out/summary.txt
stty -F /dev/ttyS1 raw -echo
exec 3>/dev/ttyS1
emit() { local size hh; size=$(wc -c < "$1"); hh=$(sha256sum "$1"); hh=${hh%% *}
  printf 'FILE %s %s %s\n' "$2" "$size" "$hh" >&3; base64 -w 76 "$1" >&3; printf 'ENDFILE\n' >&3; }
printf 'M2EXPORT v1 session=%s\n' "$sess" >&3
for f in summary.txt session.jsonl hello.c; do emit /work/out/$f $f; done
printf 'END 3\n' >&3
exec 3>&-
echo "EXPORT SENT"
echo REPLICA_OK
