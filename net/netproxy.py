"""Host side of network = "internet" (Cloudflare WARP) and network = "tor": a filter between the guest's virtio port
'net0' and one SOCKS5 upstream on loopback.

Tor mode differs from WARP mode only where Tor needs it: names (and .onion addresses, allowed only here) are sent to Tor
unresolved, so no DNS query leaves this machine; each session authenticates to Tor with random SOCKS credentials, so it
gets circuits of its own (IsolateSOCKSAuth, on by default); health = check.torproject.org reports IsTor.

The guest has no network card. Each guest connection arrives as OPEN "host port" on the framed channel (netmux.py).
This filter:
  - allows TCP ports 80 and 443 only, and refuses names that are local by convention (.local, .lan, .internal, ...);
  - resolves names with DNS-over-HTTPS to 1.1.1.1 *through* WARP (no DNS query leaves on the real network);
  - refuses unless every resolved address is public (no LAN, loopback, link-local, CGNAT/Tailscale, multicast, reserved),
    then connects to the checked address, so a name cannot be re-pointed at the LAN between check and connect;
  - opens every outbound connection through WARP's local SOCKS5 port only. There is no direct path in this code;
  - verifies WARP (https://1.1.1.1/cdn-cgi/trace says warp=on|plus) before the VM starts and every HEALTH_EVERY s.
    While unverified it refuses new connections and resets open ones (fail closed, never the real IP);
  - caps streams and total bytes per session and logs every connection (JSON lines, runtime dir only).
"""
import hashlib, http.client, importlib.util, ipaddress, json, os, re, secrets, socket, ssl, struct, threading, time
from pathlib import Path

_s = importlib.util.spec_from_file_location('netmux', Path(__file__).resolve().parent / 'netmux.py')
M = importlib.util.module_from_spec(_s); _s.loader.exec_module(M)

UPSTREAM = os.environ.get('CACHY_NET_SOCKS', '127.0.0.1:40000')     # warp-cli mode proxy; warp-cli proxy port 40000
TOR_UPSTREAM = os.environ.get('CACHY_TOR_SOCKS', '127.0.0.1:9050')   # tor service, SocksPort on loopback
MODES = ('warp', 'tor')
ONION_RE = re.compile(r'(?:[a-z0-9-]{1,63}\.)*[a-z2-7]{56}\.onion')   # v3 onion services only (v2 is dead and weak)
PORTS = {80, 443}
MAX_STREAMS = 64
BYTE_CAP = int(os.environ.get('CACHY_NET_BYTE_CAP', 8 * 2**30))      # per session, both directions
CONNECT_TIMEOUT = 15
TOR_CONNECT_TIMEOUT = 90
HEALTH_EVERY = 60
LOG_CAP = 16 * 2**20
DOH_IP, DOH_NAME = '1.1.1.1', 'cloudflare-dns.com'
TRACE_NAME = 'one.one.one.one'
DENY_SUFFIX = ('localhost', 'local', 'lan', 'home', 'internal', 'intranet', 'corp', 'private', 'arpa', 'onion', 'test', 'invalid', 'cachy',
               'example', 'localdomain', 'ts.net', 'home.arpa')
HOST_RE = re.compile(r'(?=.{1,253}$)(?:[a-z0-9_](?:[a-z0-9_-]{0,61}[a-z0-9])?\.)+[a-z](?:[a-z0-9-]{0,61}[a-z0-9])?')


class Refused(Exception): pass          # policy: the guest asked for something it may not have
class _Direct(Exception):               # internal: a local service socket was opened instead of an upstream connection
    def __init__(self, sock, ip): self.sock, self.ip = sock, ip
class UpstreamError(Exception): pass    # WARP / SOCKS / DoH failed
class NetError(Exception): pass         # cannot start: no verified upstream (WARP or Tor)


# ------------------------------------------------------------------ policy (pure functions, unit-tested)
def parse_upstream(s):
    host, _, port = s.rpartition(':')
    host = host.strip('[]')
    try: ip = ipaddress.ip_address(host); p = int(port)
    except ValueError: raise NetError(f'upstream must be loopback-ip:port, got {s!r}')
    if not ip.is_loopback or not 1 <= p <= 65535: raise NetError(f'upstream must be a loopback SOCKS5 port, got {s!r}')
    return str(ip), p


def public_ip(a):
    """The address if it is globally routable unicast, else None. IPv4-mapped IPv6 is judged as the IPv4 address."""
    try: ip = ipaddress.ip_address(a)
    except ValueError: return None
    if ip.version == 6 and ip.ipv4_mapped: ip = ip.ipv4_mapped
    if ip.version == 6 and (ip.sixtofour or ip.teredo): return None
    if not ip.is_global or ip.is_multicast or ip.is_reserved or ip.is_unspecified: return None
    return ip


def check_target(host, port, tor=False):
    """Validates an OPEN request. Returns (kind, value): ('ip', ip_address) or ('name', lowercase name). Raises Refused."""
    if port not in PORTS: raise Refused(f'port {port} not allowed (only 80 and 443)')
    if not isinstance(host, str) or not host or len(host) > 253: raise Refused('bad host')
    h = host.strip().lower().rstrip('.')
    lit = h[1:-1] if h.startswith('[') and h.endswith(']') else h
    try: ipaddress.ip_address(lit); is_ip = True
    except ValueError: is_ip = False
    if is_ip:
        ip = public_ip(lit)
        if ip is None: raise Refused(f'{lit} is not a public address')
        return 'ip', ip
    if h.endswith('.onion'):
        if not tor: raise Refused(f'{h}: .onion addresses need network = "tor"')
        if not ONION_RE.fullmatch(h): raise Refused(f'{h}: not a v3 onion address')
        return 'onion', h
    if not HOST_RE.fullmatch(h): raise Refused('bad host name')
    if any(h == s or h.endswith('.' + s) for s in DENY_SUFFIX): raise Refused(f'{h}: local or special-use name')
    labels = h.split('.')
    if labels[-1].isdigit(): raise Refused('bad host name')
    return 'name', h


def choose_ip(name, addrs):
    """All resolved addresses must be public (a mixed answer is a rebinding attempt). Prefers IPv4."""
    if not addrs: raise Refused(f'{name}: no address')
    ips = []
    for a in addrs:
        ip = public_ip(a)
        if ip is None: raise Refused(f'{name} resolves to non-public address {a}')
        ips.append(ip)
    return sorted(ips, key=lambda i: i.version)[0]


def parse_open(p):
    host, port, _ = parse_open_tag(p)
    return host, port


def parse_open_tag(p):
    """OPEN "host port" or "host port tag": the tag (32 hex digits) only asks for a Tor circuit apart from those of other tags."""
    try: host, port, *rest = p.decode('ascii').split(' ')
    except (UnicodeDecodeError, ValueError): raise Refused('bad OPEN')
    if not port.isdigit() or len(port) > 5: raise Refused('bad port')
    if rest and (len(rest) != 1 or not re.fullmatch(r'[0-9a-f]{32}', rest[0])): raise Refused('bad OPEN')
    return host, int(port), rest[0] if rest else ''


# ------------------------------------------------------------------ upstream (WARP SOCKS5 only)
def _recvn(s, n):
    b = b''
    while len(b) < n:
        c = s.recv(n - len(b))
        if not c: raise UpstreamError('SOCKS proxy closed the connection')
        b += c
    return b


def socks5_connect(upstream, target, port, timeout=CONNECT_TIMEOUT, auth=None):
    """CONNECT through the SOCKS5 proxy. WARP mode passes an IP address that was already resolved and checked; Tor mode
    passes the name itself (Tor resolves it at the exit, or it is an .onion). auth = (user, password) for Tor isolation."""
    try: target = ipaddress.ip_address(target)
    except ValueError: target = str(target)
    try: s = socket.create_connection(upstream, timeout)
    except OSError as e: raise UpstreamError(f'SOCKS port {upstream[0]}:{upstream[1]} unreachable: {e.strerror or e}')
    try:
        if auth:
            s.sendall(b'\x05\x01\x02')
            if _recvn(s, 2) != b'\x05\x02': raise UpstreamError('SOCKS proxy refused username/password (isolation) auth')
            u, pw = (x.encode() for x in auth)
            s.sendall(b'\x01' + bytes([len(u)]) + u + bytes([len(pw)]) + pw)
            if _recvn(s, 2)[1] != 0: raise UpstreamError('SOCKS auth failed')
        else:
            s.sendall(b'\x05\x01\x00')
            if _recvn(s, 2) != b'\x05\x00': raise UpstreamError('SOCKS proxy wants authentication or is not SOCKS5')
        if isinstance(target, str):
            n = target.encode('ascii')
            if not 0 < len(n) < 256: raise UpstreamError('bad SOCKS target name')
            addr = b'\x03' + bytes([len(n)]) + n
        else:
            addr = (b'\x01' if target.version == 4 else b'\x04') + target.packed
        s.sendall(b'\x05\x01\x00' + addr + struct.pack('>H', port))
        r = _recvn(s, 4)
        if r[0] != 5 or r[1] != 0: raise UpstreamError(f'SOCKS connect to {target}:{port} failed (reply {r[1]})')
        n = {1: 4, 4: 16}.get(r[3])
        if n is None:
            if r[3] != 3: raise UpstreamError('SOCKS reply with unknown address type')
            n = _recvn(s, 1)[0]
        _recvn(s, n + 2)                              # bound address and port, unused
        s.settimeout(None)
        return s
    except (OSError, UpstreamError) as e:
        s.close()
        raise e if isinstance(e, UpstreamError) else UpstreamError(f'SOCKS: {e}')


class _Via(http.client.HTTPSConnection):
    """HTTPS to `target` (an IP, or a name in Tor mode) through the SOCKS5 proxy, with normal certificate checks for `name`."""
    def __init__(self, upstream, target, name, auth=None, timeout=10):
        super().__init__(name, 443, timeout=timeout, context=ssl.create_default_context())
        self.up, self.target, self.auth, self.to = upstream, target, auth, timeout
    def connect(self):
        self.sock = self._context.wrap_socket(socks5_connect(self.up, self.target, 443, self.to, self.auth), server_hostname=self.host)


def https_get(upstream, ip, name, path, accept='*/*', cap=65536, auth=None, timeout=10):
    c = _Via(upstream, ip, name, auth, timeout)
    try:
        c.request('GET', path, headers={'Accept': accept, 'User-Agent': 'cachy-net', 'Connection': 'close'})
        r = c.getresponse(); body = r.read(cap + 1)
        if r.status != 200 or len(body) > cap: raise UpstreamError(f'https://{name}{path.split("?")[0]}: HTTP {r.status}')
        return body
    except (OSError, ssl.SSLError, http.client.HTTPException) as e:
        raise UpstreamError(f'https://{name}: {e.__class__.__name__}: {e}')
    finally: c.close()


def warp_trace(upstream):
    """Returns the trace fields; raises UpstreamError unless the SOCKS port really egresses through WARP."""
    body = https_get(upstream, DOH_IP, TRACE_NAME, '/cdn-cgi/trace', 'text/plain', 8192).decode('ascii', 'replace')
    f = dict(l.split('=', 1) for l in body.splitlines() if '=' in l)
    if f.get('warp') not in ('on', 'plus'): raise UpstreamError(f'traffic on {upstream[0]}:{upstream[1]} is not going through WARP (warp={f.get("warp")})')
    return f


def tor_check(upstream, auth=None):
    """Raises UpstreamError unless the SOCKS port is Tor (the Tor Project's own check says IsTor)."""
    body = https_get(upstream, 'check.torproject.org', 'check.torproject.org', '/api/ip', 'application/json', 4096, auth, 60)
    try: j = json.loads(body)
    except ValueError: raise UpstreamError('check.torproject.org: bad answer')
    if j.get('IsTor') is not True: raise UpstreamError(f'traffic on {upstream[0]}:{upstream[1]} is not going through Tor')
    return {'exit': str(j.get('IP', '?'))[:45]}


class DohResolver:
    def __init__(self, upstream): self.up, self.cache, self.lock = upstream, {}, threading.Lock()
    def __call__(self, name):
        with self.lock:
            hit = self.cache.get(name)
            if hit and hit[0] > time.monotonic(): return hit[1]
        addrs, ttl = [], 300
        for qt, code in (('A', 1), ('AAAA', 28)):
            j = json.loads(https_get(self.up, DOH_IP, DOH_NAME, f'/dns-query?name={name}&type={qt}', 'application/dns-json'))
            if j.get('Status') == 3: raise Refused(f'{name}: no such host')
            if j.get('Status') != 0: raise UpstreamError(f'DNS {qt} {name}: status {j.get("Status")}')
            for a in j.get('Answer') or []:
                if a.get('type') == code: addrs.append(str(a.get('data'))); ttl = min(ttl, int(a.get('TTL', 300)))
        with self.lock:
            if len(self.cache) > 4096: self.cache.clear()
            self.cache[name] = (time.monotonic() + max(30, ttl), addrs)
        return addrs


# ------------------------------------------------------------------ the filter
def host_auth(secret, target):
    """Per-destination-host Tor SOCKS5 credentials so IsolateSOCKSAuth gives each site its own exit circuit."""
    h = hashlib.sha256(f'{secret}:{str(target).lower()}'.encode('utf-8')).hexdigest()
    return ('cachy-' + h[:12], h[12:44])


class HostNet:
    """Listens on a unix socket for QEMU's chardev (QEMU connects as client), serves exactly one guest."""
    def __init__(self, sock_path, log_path, logf=print, upstream=None, resolver=None, connector=None, health=None,
                 byte_cap=BYTE_CAP, max_streams=MAX_STREAMS, health_every=HEALTH_EVERY, mode='warp', services=None):
        if mode not in MODES: raise NetError(f'unknown network mode {mode!r}')
        self.mode, self.tor = mode, mode == 'tor'
        # local services of other sessions: '<session>.cachy' on port 80 -> that session's service socket (net/svc.py)
        self.services = {k.lower(): Path(v) for k, v in (services or {}).items()}
        for k in self.services:
            if not re.fullmatch(r'[a-z0-9][a-z0-9-]{0,23}\.cachy', k): raise NetError(f'bad service name {k!r}')
        self.what = 'Tor' if self.tor else 'WARP'
        self.sock_path, self.log_path, self.logf = Path(sock_path), Path(log_path), logf
        self.upstream = parse_upstream(upstream or (TOR_UPSTREAM if self.tor else UPSTREAM))
        # Tor: random per-session secret -> per-destination-host SOCKS credentials (IsolateSOCKSAuth isolates each site's circuit)
        self._tor_secret = secrets.token_hex(16) if self.tor else None
        self.auth = host_auth(self._tor_secret, '__health__') if self.tor else None
        self.resolve = resolver or (None if self.tor else DohResolver(self.upstream))
        to = TOR_CONNECT_TIMEOUT if self.tor else CONNECT_TIMEOUT
        # a tag is added to the target, never used instead of it: circuits get narrower, not wider
        self.connect = connector or (lambda target, port, tag='': socks5_connect(
            self.upstream, target, port, to, host_auth(self._tor_secret, f'{target}|{tag}' if tag else target) if self.tor else None))
        self.health = health or ((lambda: tor_check(self.upstream, self.auth)) if self.tor else (lambda: warp_trace(self.upstream)))
        self.byte_cap, self.max_streams, self.health_every = byte_cap, max_streams, health_every
        self.lock = threading.Lock()
        self.streams, self.pending, self.last_sid = {}, set(), 0
        self.total = 0
        self.stats = dict(opened=0, refused=0, failed=0, bytes_up=0, bytes_down=0)
        self.healthy, self.health_why = False, 'not checked'
        self.stop_ev = threading.Event()
        self.mux = None; self.srv = None

    # -- lifecycle
    def _first_health(self):
        """A Tor circuit can break in the very moment of the check. Another try gets another circuit; nothing starts before one try passes."""
        for wait in ((1, 3) if self.tor else ()):
            try: return self.health()
            except UpstreamError as e: self.logf('net: Tor check failed, trying again:', e)
            time.sleep(wait)
        return self.health()
    def start(self):
        try: self.trace = self._first_health()
        except UpstreamError as e:
            if self.tor:
                raise NetError(f'network = "tor" needs the tor service with its SOCKS port on {self.upstream[0]}:{self.upstream[1]} '
                               f'and refuses to start without it (no direct fallback): {e}')
            raise NetError(f'network = "internet" needs Cloudflare WARP in proxy mode on {self.upstream[0]}:{self.upstream[1]} '
                           f'and refuses to start without it (no direct fallback): {e}')
        self.healthy = True
        self.health_why = f'Tor verified (exit {self.trace.get("exit", "?")})' if self.tor else f'WARP verified (colo {self.trace.get("colo", "?")})'
        self.logf('net:', self.health_why)
        self.srv = socket.socket(socket.AF_UNIX); self.srv.bind(str(self.sock_path)); self.srv.listen(1)
        os.chmod(self.sock_path, 0o600)
        threading.Thread(target=self._accept, daemon=True).start()
        threading.Thread(target=self._health_loop, daemon=True).start()

    def close(self):
        self.stop_ev.set()
        for st in list(self.streams.values()): st.abort('session stopping')
        for x in (self.srv, getattr(self, 'conn', None)):
            try: x and x.close()
            except OSError: pass

    def _health_loop(self):
        while not self.stop_ev.wait(self.health_every):
            try: self.health(); ok, why = True, f'{self.what} verified'
            except Exception as e: ok, why = False, str(e)
            if ok != self.healthy:
                self.logf('net:', why if ok else f'{self.what} check failed, refusing and resetting connections: {why}')
                self._log(dict(event='health', ok=ok, why=why[:300]))
            self.healthy, self.health_why = ok, why
            if not ok:
                for st in list(self.streams.values()): st.abort(f'{self.what} not verified')

    def _accept(self):
        try: c, _ = self.srv.accept()
        except OSError: return
        self.srv.close(); self.conn = c
        self.serve(c.recv, M.sock_writer(c))

    # -- frames from the guest
    def serve(self, read, write):
        self.mux = M.Mux(read, write)
        try:
            while not self.stop_ev.is_set():
                t, sid, p = self.mux.frame()
                if t == M.OPEN: self._on_open(sid, p)
                elif t in (M.OK, M.FAIL): raise M.ProtocolError(f'guest sent {M.NAMES[t]}')
                else:
                    st = self.streams.get(sid)
                    if st: st.feed(t, p)
                    elif sid in self.pending and t != M.RST: raise M.ProtocolError(f'{M.NAMES[t]} before OK on stream {sid}')
                    elif sid > self.last_sid: raise M.ProtocolError(f'{M.NAMES[t]} on unknown stream {sid}')
                    # else: late frame for a stream that already ended; ignore
        except (EOFError, OSError): pass
        except M.ProtocolError as e:
            self.logf('net: protocol error from guest, closing channel:', e); self._log(dict(event='protocol', why=str(e)[:300]))
        finally:
            self.mux.dead = True
            for st in list(self.streams.values()): st.close('channel closed', send_rst=False)

    def _on_open(self, sid, p):
        with self.lock:
            if sid <= self.last_sid: raise M.ProtocolError(f'stream id {sid} reused or not increasing')
            self.last_sid = sid
            if len(self.streams) + len(self.pending) >= self.max_streams:
                self.stats['refused'] += 1; self._fail(sid, 'too many connections', None); return
            self.pending.add(sid)
        threading.Thread(target=self._open, args=(sid, p), daemon=True).start()

    def _fail(self, sid, why, req, kind='refused'):
        self._log(dict(event=kind, sid=sid, target=req, why=why[:300]))
        try: self.mux.send(M.FAIL, sid, f'{kind}: {why}'.encode()[:1024])
        except OSError: pass

    def _open(self, sid, p):
        t0 = time.monotonic(); req = None
        try:
            host, port, tag = parse_open_tag(p); req = f'{host}:{port}'
            if host.lower() in self.services:
                if port != 80: raise Refused('services are reachable on port 80 only')
                s = socket.socket(socket.AF_UNIX)
                try: s.settimeout(10); s.connect(str(self.services[host.lower()])); s.settimeout(None)
                except OSError as e: s.close(); raise UpstreamError(f'service {host} is not running ({e.strerror or e})')
                ip = 'local-service'
                raise _Direct(s, ip)
            if not self.healthy: raise UpstreamError(f'{self.what} not verified: {self.health_why}')
            kind, v = check_target(host, port, self.tor)
            if kind == 'ip' or self.tor: ip = v                # Tor resolves names (and reaches .onion) itself
            else: ip = choose_ip(v, self.resolve(v))
            s = self.connect(ip, port, tag) if tag and self.tor else self.connect(ip, port)
        except _Direct as d:
            s, ip = d.sock, d.ip
        except Refused as e:
            with self.lock: self.pending.discard(sid); self.stats['refused'] += 1
            self._fail(sid, str(e), req); return
        except (UpstreamError, OSError) as e:
            with self.lock: self.pending.discard(sid); self.stats['failed'] += 1
            self._fail(sid, str(e), req, 'failed'); return
        except Exception as e:                       # never let a bad request kill the filter
            with self.lock: self.pending.discard(sid); self.stats['failed'] += 1
            self._fail(sid, f'internal error {e.__class__.__name__}', req, 'failed'); return
        st = M.Stream(self.mux, sid, s, count=self._count, done=lambda st, why: self._done(st, why, req, str(ip), t0))
        with self.lock:
            self.pending.discard(sid)
            if not self.healthy or self.stop_ev.is_set():
                s.close(); self._fail(sid, f'{self.what} not verified', req, 'failed'); return
            self.streams[sid] = st; self.stats['opened'] += 1
        try: self.mux.send(M.OK, sid, str(ip).encode())
        except OSError: st.close('channel closed', send_rst=False); return
        st.start()

    def _count(self, direction, n):
        with self.lock:
            self.total += n
            self.stats['bytes_up' if direction == 'down' else 'bytes_down'] += n    # host 'down' = guest -> internet
            return self.total <= self.byte_cap

    def _done(self, st, why, req, ip, t0):
        with self.lock: self.streams.pop(st.sid, None)
        self._log(dict(event='closed', sid=st.sid, target=req, ip=ip, sent=st.bytes['down'], received=st.bytes['up'],
                       seconds=round(time.monotonic() - t0, 2), why=why))

    def _log(self, rec):
        rec = dict(time=time.strftime('%Y-%m-%dT%H:%M:%S'), **rec)
        try:
            with open(self.log_path, 'a') as f:
                if f.tell() < LOG_CAP: f.write(json.dumps(rec) + '\n')
        except OSError: pass
