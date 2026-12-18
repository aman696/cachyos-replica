#!/usr/bin/bash
# Live test of network = "internet" in a real VM (needs KVM, a trusted base image and Cloudflare WARP in proxy mode).
set -u
cd /home/aman/cachyos-replica || exit 1
export CACHY_HOME=/mnt/shared/AI/vm/cachy-test/nettest
C="nice -n 10 bin/cachy-dev"
mkdir -p $CACHY_HOME
m=$(mktemp --suffix .toml)
printf 'name = "nettest"\nbase = "base-20261216-node"\ncpus = 2\nmemory = "2048M"\nstorage = "1G"\nnetwork = "internet"\n' > $m
$C destroy nettest --yes --force >/dev/null 2>&1
$C create $m || exit 1
$C start nettest || exit 1
ok=0; bad=0
t() { local name=$1 want=$2; shift 2; local out; out=$($C exec --timeout 120 nettest -- "$@" 2>&1); if grep -qE -- "$want" <<<"$out"; then echo "PASS $name"; ok=$((ok+1)); else echo "FAIL $name :: $(tr '\n' ' ' <<<"$out" | cut -c1-300)"; bad=$((bad+1)); fi; }
t 'no network card except lo'          '^lo$'                         'ls /sys/class/net'
t 'no DNS in the guest'                'DNS_FAIL'                     'getent hosts example.com >/dev/null && echo DNS_OK || echo DNS_FAIL'
t 'HTTPS goes out through WARP'        'warp=on'                      'curl -s --max-time 30 https://1.1.1.1/cdn-cgi/trace'
t 'egress IP is Cloudflare, shown'     'ip='                          'curl -s --max-time 30 https://www.cloudflare.com/cdn-cgi/trace | grep -E "^(ip|warp|colo)="'
t 'pypi reachable by name'             'pip'                          'curl -s --max-time 30 https://pypi.org/simple/pip/ | head -c 300'
t 'github reachable (git over https)'  'HEAD'                         'git ls-remote https://github.com/git/git HEAD 2>&1 | head -2'
t 'plain http works'                   '200|301|302'                  'curl -s -o /dev/null -w "%{http_code}" --max-time 30 http://neverssl.com/'
t 'router 192.168.1.254 refused'       '403'                          'curl -s -o /dev/null -w "%{http_code}" --max-time 30 http://192.168.1.254/'
t 'router via https refused'           '403|CONNECT tunnel failed'    'curl -sv --max-time 30 https://192.168.1.254/ 2>&1 | grep -E "403|tunnel" | head -2'
t 'cloud metadata refused'             '403'                          'curl -s -o /dev/null -w "%{http_code}" --max-time 30 http://169.254.169.254/'
t 'host loopback refused'              '403'                          'curl -s -o /dev/null -w "%{http_code}" --max-time 30 http://127.0.0.2:8080/'
t 'ssh port refused'                   '403|tunnel failed'            'curl -sv --max-time 30 https://github.com:22/ 2>&1 | grep -E "403|tunnel" | head -2'
t 'direct socket without proxy fails'  'NO_ROUTE'                     'python3 -c "import socket; socket.create_connection((\"1.1.1.1\",443),5)" 2>/dev/null && echo CONNECTED || echo NO_ROUTE'
t 'pacman sync through proxy'          'synchroni|up to date|downloading|core' 'pacman -Sy 2>&1 | tail -4'
$C status nettest | sed 's/^/  status: /'
$C stop nettest; $C destroy nettest --yes >/dev/null 2>&1; rm -f $m
echo "NET VM TEST: ok=$ok bad=$bad"; [ $bad = 0 ]
