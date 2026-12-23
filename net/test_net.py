"""Host-only tests for network = "internet" (no VM, no real network, no WARP): policy, framing, and the whole path
client -> guest proxy -> framed channel -> host filter -> SOCKS5 (a fake WARP) -> a fake internet server on loopback."""
import importlib.util, json, os, socket, struct, sys, tempfile, threading, time, urllib.request
from pathlib import Path

here = Path(__file__).resolve().parent
def load(n):
    s = importlib.util.spec_from_file_location(n, here / f'{n}.py'); m = importlib.util.module_from_spec(s); s.loader.exec_module(m); return m
P, G, S = load('netproxy'), load('net_guest'), load('svc')
M = P.M
tmp = Path(tempfile.mkdtemp(prefix='cachy-net-', dir=os.environ.get('TMPDIR', '/tmp')))
ok_all = True
def check(name, cond, detail=''):
    global ok_all
    ok_all &= bool(cond); print(('PASS ' if cond else 'FAIL ') + name + (f'  [{detail}]' if detail and not cond else ''))
def raises(exc, f, *a):
    try: f(*a); return None
    except exc as e: return str(e) or exc.__name__

# ------------------------------------------------------------------ policy
for host in ['192.168.1.1', '10.0.0.1', '172.16.5.4', '127.0.0.1', '169.254.169.254', '100.100.100.100', '100.64.0.1', '0.0.0.0',
             '224.0.0.1', '255.255.255.255', '::1', '[::1]', 'fe80::1', 'fc00::1', '::ffff:192.168.1.1', '2002:c0a8:101::1', '::']:
    check(f'refuses non-public address {host}', raises(P.Refused, P.check_target, host, 443))
for host in ['router.lan', 'printer.local', 'localhost', 'x.localhost', 'nas.home', 'db.internal', 'box.home.arpa', 'abc.onion',
             '1.168.192.in-addr.arpa', 'laptop.tail1234.ts.net', 'evil host', 'a..b', '-a.com', 'a.b/c', '', 'x' * 300, 'com', '1.2.3']:
    check(f'refuses name {host[:30]!r}', raises(P.Refused, P.check_target, host, 443))
for port in (22, 25, 53, 8080, 3128, 40000, 0):
    check(f'refuses port {port}', 'port' in (raises(P.Refused, P.check_target, 'pypi.org', port) or ''))
check('allows public name on 443', P.check_target('PyPI.org.', 443) == ('name', 'pypi.org'))
check('allows public name on 80', P.check_target('mirror.cachyos.org', 80)[0] == 'name')
check('allows public IPv4 literal', str(P.check_target('1.1.1.1', 443)[1]) == '1.1.1.1')
check('allows public IPv6 literal', str(P.check_target('[2606:4700::1111]', 443)[1]) == '2606:4700::1111')
check('name resolving only to LAN is refused', raises(P.Refused, P.choose_ip, 'x.org', ['192.168.0.10']))
check('mixed public+private answer is refused (rebinding)', raises(P.Refused, P.choose_ip, 'x.org', ['93.184.215.14', '10.1.1.1']))
check('empty answer is refused', raises(P.Refused, P.choose_ip, 'x.org', []))
check('IPv4 preferred among public answers', str(P.choose_ip('x.org', ['2606:4700::1', '93.184.215.14'])) == '93.184.215.14')
check('OPEN payload parsed', P.parse_open(b'pypi.org 443') == ('pypi.org', 443))
for bad in (b'pypi.org', b'pypi.org 44a', b'a b c', b'\xff 443', b'pypi.org 999999'):
    check(f'bad OPEN payload {bad!r} refused', raises(P.Refused, P.parse_open, bad))
check('OPEN payload without a tag', P.parse_open_tag(b'a.org 443') == ('a.org', 443, ''))
check('OPEN payload with an isolation tag', P.parse_open_tag(b'a.org 443 ' + b'0f' * 16) == ('a.org', 443, '0f' * 16))
for bad in (b'a.org 443 ', b'a.org 443 xyz', b'a.org 443 ' + b'0F' * 16, b'a.org 443 ' + b'0f' * 17, b'a.org 443 ' + b'0f' * 16 + b' x'):
    check(f'bad isolation tag {bad[10:20]!r} refused', raises(P.Refused, P.parse_open_tag, bad))
check('upstream must be loopback', raises(P.NetError, P.parse_upstream, '192.168.1.5:40000'))
check('upstream needs a port', raises(P.NetError, P.parse_upstream, '127.0.0.1'))
check('loopback upstream accepted', P.parse_upstream('127.0.0.1:40000') == ('127.0.0.1', 40000))

# guest request parsing
h, p, pre, c = G.parse_head(b'CONNECT pypi.org:443 HTTP/1.1\r\nHost: pypi.org:443')
check('guest parses CONNECT', (h, p, pre, c) == ('pypi.org', 443, b'', True))
h, p, pre, c = G.parse_head(b'GET http://a.org:8080/x?y=1 HTTP/1.1\r\nHost: a.org\r\nProxy-Connection: keep-alive\r\nConnection: keep-alive\r\nAccept: */*')
check('guest rewrites absolute http:// to origin form', (h, p, c) == ('a.org', 8080, False) and pre.startswith(b'GET /x?y=1 HTTP/1.1\r\n')
      and b'Proxy-Connection' not in pre and pre.endswith(b'Connection: close\r\n\r\n') and b'Accept: */*' in pre, pre)
tagged = b'CONNECT a.org:443 HTTP/1.1\r\nX-Cachy-Isolation: ' + b'0f' * 16
check('guest reads the isolation tag', G.isolation_tag(tagged) == '0f' * 16)
check('guest ignores a bad or missing isolation tag', G.isolation_tag(tagged[:-1]) == G.isolation_tag(tagged[:-1] + b' ') == G.isolation_tag(b'CONNECT a.org:443 HTTP/1.1') == '')
check('the isolation tag is not sent to a plain http site', b'isolation' not in G.parse_head(b'GET http://a.org/ HTTP/1.1\r\nX-Cachy-Isolation: ' + b'0f' * 16)[2].lower())
check('guest refuses https:// without CONNECT', raises(ValueError, G.parse_head, b'GET https://a.org/ HTTP/1.1'))
check('guest refuses garbage request line', raises(ValueError, G.parse_head, b'HELLO'))

# ------------------------------------------------------------------ framing
def src(*chunks):
    it = iter(chunks); return lambda n: next(it, b'')
check('frame round trip', M.Reader(src(M.encode(M.DATA, 7, b'abc'))).frame() == (M.DATA, 7, b'abc'))
check('oversize payload cannot be encoded', raises(M.ProtocolError, M.encode, M.DATA, 1, b'x' * (M.MAX_PAYLOAD + 1)))
for label, raw in [('unknown type', struct.pack('>BII', 99, 1, 0)), ('stream 0', struct.pack('>BII', M.DATA, 0, 0)),
                   ('oversize header', struct.pack('>BII', M.DATA, 1, M.MAX_PAYLOAD + 1))]:
    check(f'reader rejects {label}', raises(M.ProtocolError, M.Reader(src(raw)).frame))

# ------------------------------------------------------------------ fake internet + fake WARP SOCKS5
def serve_forever(srv, handler):
    def loop():
        while True:
            try: c, _ = srv.accept()
            except OSError: return
            threading.Thread(target=handler, args=(c,), daemon=True).start()
    threading.Thread(target=loop, daemon=True).start()

def listener():
    s = socket.socket(); s.bind(('127.0.0.1', 0)); s.listen(64); return s

def internet(c):
    """Port-agnostic fake server: plain HTTP gets a 200 echoing the request head; anything else is echoed back."""
    first = c.recv(65536)
    if first.startswith((b'GET ', b'POST ')):
        while b'\r\n\r\n' not in first: first += c.recv(65536)
        head = first.split(b'\r\n\r\n')[0]
        c.sendall(b'HTTP/1.1 200 OK\r\nContent-Length: %d\r\nConnection: close\r\n\r\n' % len(head) + head); c.close(); return
    try:
        while first: c.sendall(first); first = c.recv(65536)
    except OSError: pass
    c.close()

web = listener(); serve_forever(web, internet)
socks_seen = []
socks_auth = []
def socks(c):
    try:
        g = c.recv(3)
        if g == b'\x05\x01\x02':                                  # username/password (Tor isolation)
            c.sendall(b'\x05\x02'); v = c.recv(2); u = c.recv(v[1]); pl = c.recv(1)[0]; _pw = c.recv(pl)
            socks_auth.append(u.decode()); c.sendall(b'\x01\x00')
        else:
            assert g == b'\x05\x01\x00'; c.sendall(b'\x05\x00')
        h = c.recv(4); atyp = h[3]
        if atyp == 1: addr = socket.inet_ntop(socket.AF_INET, c.recv(4))
        elif atyp == 4: addr = socket.inet_ntop(socket.AF_INET6, c.recv(16))
        else: addr = c.recv(c.recv(1)[0]).decode()
        port = struct.unpack('>H', c.recv(2))[0]; socks_seen.append((atyp, addr, port))
        u = socket.create_connection(web.getsockname())
        c.sendall(b'\x05\x00\x00\x01' + bytes(4) + b'\x00\x00')
    except Exception: c.close(); return
    def pipe(a, b):
        try:
            while (d := a.recv(65536)): b.sendall(d)
        except OSError: pass
        for x in (a, b):
            try: x.shutdown(socket.SHUT_RDWR)
            except OSError: pass
    threading.Thread(target=pipe, args=(u, c), daemon=True).start(); pipe(c, u)

sk = listener(); serve_forever(sk, socks)
UP = '127.0.0.1:%d' % sk.getsockname()[1]
DNS = {'pkg.site-a.org': ['93.184.215.14'], 'v6.site-a.org': ['2606:4700::6810:1'], 'evil-rebind.org': ['93.184.215.14', '192.168.1.1'],
       'to-router.org': ['192.168.1.1'], 'tailnet.org': ['100.101.102.103']}
def resolver(name):
    if name not in DNS: raise P.Refused(f'{name}: no such host')
    return DNS[name]

# record every outbound TCP connection the filter makes: it may only ever dial the SOCKS port
dialed = []
_real_cc = socket.create_connection
def spy_cc(addr, *a, **k):
    if sys._getframe(1).f_globals.get('__name__') == 'netproxy': dialed.append(addr[:2])   # only the filter's own dials
    return _real_cc(addr, *a, **k)
P.socket.create_connection = spy_cc

health = {'ok': True}
def hcheck():
    if not health['ok']: raise P.UpstreamError('warp=off')
    return {'warp': 'on', 'colo': 'TEST'}

def stack(name, **kw):
    """host filter on a unix socket (as QEMU would connect) + guest proxy on a random loopback port"""
    hn = P.HostNet(tmp / f'{name}.sock', tmp / f'{name}.log', logf=lambda *a: None, upstream=UP, resolver=resolver, health=hcheck, **kw)
    hn.start()
    q = socket.socket(socket.AF_UNIX); q.connect(str(tmp / f'{name}.sock'))
    port = {}; ev = threading.Event()
    threading.Thread(target=G.serve, args=(M.Mux(q.recv, M.sock_writer(q)), 0, lambda s: (port.setdefault('p', s.getsockname()[1]), ev.set())), daemon=True).start()
    ev.wait(5)
    return hn, port['p'], q

def connect(gport, target, timeout=10):
    c = socket.create_connection(('127.0.0.1', gport), timeout); c.sendall(f'CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n'.encode())
    head = b''
    while b'\r\n\r\n' not in head:
        d = c.recv(4096)
        if not d: break
        head += d
    status = int(head.split(b' ', 2)[1]) if head.startswith(b'HTTP/') else 0
    return c, status, head

hn, gport, qsock = stack('main', health_every=0.3)
c, st, _ = connect(gport, 'pkg.site-a.org:443')
c.sendall(b'hello through warp'); got = c.recv(100)
check('CONNECT to a public name works end to end', st == 200 and got == b'hello through warp', (st, got))
c.close()
c, st, _ = connect(gport, 'v6.site-a.org:443'); check('IPv6-only public name works', st == 200); c.close()
c, st, _ = connect(gport, '1.1.1.1:443'); check('public IP literal works', st == 200); c.close()

opener = urllib.request.build_opener(urllib.request.ProxyHandler({'http': f'http://127.0.0.1:{gport}'}))
body = opener.open('http://pkg.site-a.org/simple/pip/?x=1', timeout=10).read()
check('plain http:// works and reaches the server in origin form', body.startswith(b'GET /simple/pip/?x=1 HTTP/1.1') and b'Connection: close' in body
      and b'Proxy-Connection' not in body, body[:200])

for target, want, label in [('192.168.1.1:443', 403, 'LAN IP'), ('10.0.0.1:80', 403, 'private IP'), ('127.0.0.1:443', 403, 'loopback'),
                            ('169.254.169.254:80', 403, 'cloud metadata IP'), ('router.lan:443', 403, '.lan name'),
                            ('to-router.org:443', 403, 'name resolving to LAN'), ('evil-rebind.org:443', 403, 'mixed public/LAN answer'),
                            ('tailnet.org:443', 403, 'name resolving to Tailscale CGNAT'), ('pkg.site-a.org:22', 403, 'SSH port'),
                            ('pkg.site-a.org:40000', 403, 'WARP SOCKS port number'), ('nosuch.org:443', 403, 'unknown name')]:
    c, st, head = connect(gport, target); c.close()
    check(f'refused: {label} -> HTTP {want}', st == want, head[:120])

check('filter only ever dialled the SOCKS port', dialed and set(dialed) == {sk.getsockname()}, set(dialed))
check('SOCKS only ever saw public IP addresses, never names', socks_seen and all(a in (1, 4) and P.public_ip(addr) for a, addr, _ in socks_seen), socks_seen)

# 3 MiB each way through the credit window, integrity checked
data = os.urandom(3 * 2**20)
c, st, _ = connect(gport, 'pkg.site-a.org:443', timeout=30)
recv = bytearray()
def rd():
    while len(recv) < len(data):
        d = c.recv(262144)
        if not d: break
        recv.extend(d)
t = threading.Thread(target=rd); t.start(); c.sendall(data); t.join(30); c.close()
check('3 MiB echoed intact through the flow-controlled channel', bytes(recv) == data, len(recv))

# fail closed: WARP check failing resets open streams and refuses new ones; recovery re-allows
c, st, _ = connect(gport, 'pkg.site-a.org:443'); c.settimeout(5)
health['ok'] = False; time.sleep(1.0)
try: gone = c.recv(10) == b''
except (ConnectionResetError, socket.timeout): gone = True
check('WARP down: open connection is reset', gone)
c2, st2, head2 = connect(gport, 'pkg.site-a.org:443'); c2.close()
check('WARP down: new connection refused (502, nothing dialled)', st2 == 502 and b'WARP' in head2, head2[:150])
health['ok'] = True; time.sleep(1.0)
c, st, _ = connect(gport, 'pkg.site-a.org:443'); c.close()
check('WARP back: connections allowed again', st == 200)

log = [json.loads(l) for l in (tmp / 'main.log').read_text().splitlines()]
check('log records closed, refused and health events', {'closed', 'refused', 'health'} <= {r['event'] for r in log}, {r['event'] for r in log})
check('log has bytes per connection', any(r['event'] == 'closed' and r['sent'] >= 3 * 2**20 for r in log))
hn.close()

# start refuses without verified WARP
health['ok'] = False
e = raises(P.NetError, P.HostNet(tmp / 'nowarp.sock', tmp / 'nowarp.log', upstream=UP, resolver=resolver, health=hcheck).start)
check('start refuses when WARP is not verified (no fallback)', e and 'WARP' in e and 'no direct fallback' in e, e)
check('no socket is created when start is refused', not (tmp / 'nowarp.sock').exists())
health['ok'] = True

# byte cap and stream cap
hn2, gport2, _ = stack('caps', byte_cap=100_000, max_streams=2)
c, st, _ = connect(gport2, 'pkg.site-a.org:443'); c.settimeout(5)
try:
    c.sendall(os.urandom(400_000)); n = 0
    while (d := c.recv(65536)): n += len(d)
except (OSError, socket.timeout): pass
check('byte cap cuts the connection', hn2.total > 100_000 and hn2.total < 400_000, hn2.total)
a, sa, _ = connect(gport2, 'pkg.site-a.org:443'); b, sb, _ = connect(gport2, 'pkg.site-a.org:443')
x, sx, hx = connect(gport2, 'pkg.site-a.org:443')
check('stream cap: third concurrent connection refused', (sa, sb, sx) == (200, 200, 403) and b'too many' in hx, (sa, sb, sx))
for s in (a, b, x, c): s.close()
hn2.close()

# a misbehaving guest: frames that break the protocol close the channel
for label, frames in [('DATA on a never-opened stream', [M.encode(M.DATA, 5, b'x')]),
                      ('guest sends OK', [M.encode(M.OK, 1, b'')]),
                      ('stream id reused', [M.encode(M.OPEN, 3, b'pkg.site-a.org 443'), M.encode(M.OPEN, 3, b'pkg.site-a.org 443')]),
                      ('garbage header', [b'\x63' * 9])]:
    hn3 = P.HostNet(tmp / 'x.sock', tmp / 'proto.log', logf=lambda *a: None, upstream=UP, resolver=resolver, health=hcheck)
    a, b = socket.socketpair()
    t = threading.Thread(target=hn3.serve, args=(a.recv, M.sock_writer(a)), daemon=True); t.start()
    for f in frames: b.sendall(f)
    t.join(5)
    check(f'protocol violation closes the channel: {label}', not t.is_alive())
    a.close(); b.close()

# ------------------------------------------------------------------ Tor mode
ONION = 'expyuzz4wqqyqhjn' + 'a' * 40 + '.onion'          # 56 base32 chars: v3 shape
check('.onion refused outside Tor mode', 'network = "tor"' in (raises(P.Refused, P.check_target, ONION, 80) or ''))
check('v3 .onion allowed in Tor mode', P.check_target(ONION, 80, tor=True) == ('onion', ONION))
check('subdomain of v3 .onion allowed in Tor mode', P.check_target('www.' + ONION, 443, tor=True)[0] == 'onion')
check('v2 (16-char) .onion refused', raises(P.Refused, P.check_target, 'expyuzz4wqqyqhjn.onion', 80, True))
check('private IP still refused in Tor mode', raises(P.Refused, P.check_target, '192.168.1.1', 80, True))
check('local names still refused in Tor mode', raises(P.Refused, P.check_target, 'router.lan', 80, True))
check('Tor mode keeps the port rule', raises(P.Refused, P.check_target, ONION, 22, True))
check('default Tor upstream is loopback 9050', P.parse_upstream(P.TOR_UPSTREAM) == ('127.0.0.1', 9050))

def no_dns(name): raise AssertionError('Tor mode must never resolve names locally')
def tor_stack(name, **kw):
    hn = P.HostNet(tmp / f'{name}.sock', tmp / f'{name}.log', logf=lambda *a: None, upstream=UP, resolver=no_dns, health=hcheck, mode='tor', **kw)
    hn.resolve = no_dns
    hn.start()
    q = socket.socket(socket.AF_UNIX); q.connect(str(tmp / f'{name}.sock'))
    port = {}; ev = threading.Event()
    threading.Thread(target=G.serve, args=(M.Mux(q.recv, M.sock_writer(q)), 0, lambda s: (port.setdefault('p', s.getsockname()[1]), ev.set())), daemon=True).start()
    ev.wait(5)
    return hn, port['p']
del socks_seen[:]; del socks_auth[:]
t1, tp1 = tor_stack('tor1')
c, st, _ = connect(tp1, f'{ONION}:80'); c.sendall(b'onion hello'); got = c.recv(100); c.close()
check('Tor mode: CONNECT to a .onion works end to end', st == 200 and got == b'onion hello', (st, got))
c, st, _ = connect(tp1, 'pkg.site-a.org:443'); c.close()
check('Tor mode: clear-web name works', st == 200)
check('Tor mode: names go to Tor unresolved (SOCKS ATYP 3), never resolved here', [(a, h) for a, h, _ in socks_seen] == [(3, ONION), (3, 'pkg.site-a.org')], socks_seen)
def connect_tagged(port, target, tag):
    c = socket.create_connection(('127.0.0.1', port), 10); c.sendall(f'CONNECT {target} HTTP/1.1\r\nX-Cachy-Isolation: {tag}\r\n\r\n'.encode())
    r = c.recv(4096); c.close(); return int(r.split(b' ')[1])
base = list(socks_auth); seen = [connect_tagged(tp1, 'pkg.site-a.org:443', x * 32) for x in 'aab']; new = socks_auth[len(base):]; del socks_auth[len(base):]
check('Tor mode: a tag narrows the circuit of a host, the same tag keeps it', seen == [200] * 3 and new[0] == new[1] != new[2] and not set(new) & set(base), new)
check('Tor mode: a tag does not open what is refused', connect_tagged(tp1, '192.168.1.254:80', 'a' * 32) == 403)
c, st, _ = connect(tp1, '192.168.1.254:80'); c.close()
check('Tor mode: router IP refused', st == 403)
t2, tp2 = tor_stack('tor2')
c, st, _ = connect(tp2, f'{ONION}:80'); c.close()
check('Tor mode: every session uses SOCKS credentials', len(socks_auth) == 3 and all(a.startswith('cachy-') for a in socks_auth), socks_auth)
check('Tor mode: different hosts and different sessions get different credentials (separate circuits)', len(set(socks_auth)) == 3, socks_auth)
t1.close(); t2.close()
health['ok'] = False
tries = []
def shaky():
    tries.append(1)
    if len(tries) < 3: raise P.UpstreamError('SSLEOFError')
    return {'exit': '192.0.2.7'}
nap, P.time.sleep = P.time.sleep, lambda s: None
try:
    hn4 = P.HostNet(tmp / 'shaky.sock', tmp / 'shaky.log', logf=lambda *a: None, upstream=UP, health=shaky, mode='tor')
    check('Tor: a check that fails twice is tried again', hn4._first_health() == {'exit': '192.0.2.7'} and len(tries) == 3)
    tries.clear(); hn4.health = lambda: (tries.append(1), (_ for _ in ()).throw(P.UpstreamError('no')))
    check('Tor: three failed checks refuse', raises(P.UpstreamError, hn4._first_health) is not None and len(tries) == 3 and not hn4.healthy)
finally: P.time.sleep = nap
e = raises(P.NetError, P.HostNet(tmp / 'notor.sock', tmp / 'notor.log', upstream=UP, health=hcheck, mode='tor').start)
check('Tor mode: start refuses without verified Tor (no fallback)', e and 'tor' in e and 'no direct fallback' in e, e)
health['ok'] = True
check('unknown mode refused', raises(P.NetError, lambda: P.HostNet(tmp / 'x.sock', tmp / 'x.log', mode='vpn')))

# ------------------------------------------------------------------ service channel (host -> one guest port)
gport_srv = listener(); serve_forever(gport_srv, internet)        # stands in for SearXNG on the guest's 127.0.0.1:PORT
ha, gb = socket.socketpair()
threading.Thread(target=S.guest_serve, args=(M.Mux(gb.recv, M.sock_writer(gb)), gport_srv.getsockname()[1]), daemon=True).start()
hs = S.HostService(tmp / 'svcq.sock', tmp / 'svcpub.sock', logf=lambda *a: None); hs.attach(ha.recv, M.sock_writer(ha))
cl, sv = socket.socketpair(); threading.Thread(target=hs.bridge, args=(sv,), daemon=True).start()
cl.sendall(b'GET /search?q=x&format=json HTTP/1.1\r\nHost: searxng.cachy\r\n\r\n'); cl.settimeout(5)
got = b''
try:
    while (d := cl.recv(4096)): got += d
except socket.timeout: pass
check('service channel: host reaches the guest port', got.startswith(b'HTTP/1.1 200') and b'GET /search?q=x' in got, got[:80])
a2, b2 = socket.socketpair()
hs2 = S.HostService(tmp / 'q2.sock', tmp / 'p2.sock', logf=lambda *a: None); hs2.attach(a2.recv, M.sock_writer(a2))
b2.sendall(M.encode(M.OPEN, 1, b'x')); time.sleep(0.5)
check('service channel: a guest that opens streams is cut off', hs2.mux.dead)
c3, d3 = socket.socketpair()
t3 = threading.Thread(target=S.guest_serve, args=(M.Mux(d3.recv, M.sock_writer(d3)), 1), daemon=True); t3.start()
c3.sendall(M.encode(M.OPEN, 1, b'svc'))
r3 = M.Reader(c3.recv).frame()
check('service channel: guest refuses when nothing listens (only its own port)', r3[0] == M.FAIL, r3)

# the scout's filter maps <session>.cachy:80 to that session's service socket
pub = tmp / 'searx-pub.sock'
us = socket.socket(socket.AF_UNIX); us.bind(str(pub)); us.listen(8); serve_forever(us, internet)
hn5, gp5, _ = stack('svcmap', services={'searxng.cachy': pub})
body = urllib.request.build_opener(urllib.request.ProxyHandler({'http': f'http://127.0.0.1:{gp5}'})).open('http://searxng.cachy/search?q=a&format=json', timeout=10).read()
check('filter: http://searxng.cachy/ reaches the service socket', body.startswith(b'GET /search?q=a&format=json'), body[:80])
c, st, _ = connect(gp5, 'searxng.cachy:443'); c.close()
check('filter: service only on port 80', st == 403)
c, st, _ = connect(gp5, 'other.cachy:80'); c.close()
check('filter: unlisted .cachy name refused', st == 403)
hn5.close()
check('bad service name refused', raises(P.NetError, lambda: P.HostNet(tmp / 'y.sock', tmp / 'y.log', services={'../x': '/tmp/x'})))
# per-host Tor circuit isolation credentials
a1 = P.host_auth('secret1', 'SiteA.onion')
a1b = P.host_auth('secret1', 'sitea.onion')
a2 = P.host_auth('secret1', 'siteb.onion')
a3 = P.host_auth('secret2', 'sitea.onion')
check('tor: per-host SOCKS auth isolates different hosts and sessions', a1 == a1b and a1 != a2 and a1 != a3, (a1, a2, a3))
# Regression: 20 simultaneous OPENs must send stream ids strictly in order (no ProtocolError channel kill).
from concurrent.futures import ThreadPoolExecutor
hn_r, gp_r, _ = stack('race')
def _hit_r(_):
    try:
        c, st, _ = connect(gp_r, '127.0.0.1:80'); c.close(); return st
    except Exception as e:
        return str(e)
with ThreadPoolExecutor(max_workers=20) as ex:
    sts = list(ex.map(_hit_r, range(20)))
check('race: 20 parallel proxy requests keep channel alive (strictly ordered stream ids)',
      all(s == 403 for s in sts) and not hn_r.mux.dead, (sts, hn_r.mux.dead))
hn_r.close()

print('NET UNIT:', 'PASS' if ok_all else 'FAIL')
sys.exit(0 if ok_all else 1)
