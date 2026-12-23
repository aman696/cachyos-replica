"""Guest end of network = "internet": an HTTP proxy on 127.0.0.1:3128 whose only way out is virtio port 'net0'.
The guest has no network interface. CONNECT host:port (HTTPS, git, pip, npm, pacman) and plain http:// requests become
OPEN "host port" frames; the host filter decides, resolves names and connects through Cloudflare WARP.
Usage: python3 net_guest.py [DEVICE] [PORT]"""
import importlib.util, os, socket, sys, threading
from pathlib import Path
from urllib.parse import urlsplit

_s = importlib.util.spec_from_file_location('netmux', Path(__file__).resolve().parent / 'netmux.py')
M = importlib.util.module_from_spec(_s); _s.loader.exec_module(M)

MAX_HEAD = 65536
OPEN_TIMEOUT = 40
ISOLATED_OPEN_TIMEOUT = 100      # Tor Browser waits for slow onion sites; the host filter gives up after 90 s
ISOLATION = b'x-cachy-isolation'   # network = "tor": connections with another tag get another Tor circuit
DROP = {b'proxy-connection', b'proxy-authorization', b'connection', b'keep-alive', ISOLATION}


def find_port(name='net0'):
    for p in Path('/sys/class/virtio-ports').glob('*/name'):
        if p.read_text().strip() == name: return '/dev/' + p.parent.name
    sys.exit(f'virtio port {name} not found')


def split_hostport(s, default):
    if s.startswith('['):
        host, _, rest = s[1:].partition(']')
        port = rest[1:] if rest.startswith(':') else ''
    else:
        host, _, port = s.rpartition(':') if s.count(':') == 1 else (s, '', '')
    if not port:
        if default is None: raise ValueError('port required')
        port = str(default)
    if not port.isdigit() or not host: raise ValueError('bad host:port')
    return host, int(port)


def parse_head(head):
    """Returns (host, port, prefix_bytes, is_connect). prefix = what to send upstream before piping (plain HTTP only)."""
    lines = head.split(b'\r\n')
    parts = lines[0].split(b' ')
    if len(parts) != 3 or not parts[2].startswith(b'HTTP/'): raise ValueError('bad request line')
    method, target, ver = parts
    if method == b'CONNECT':
        host, port = split_hostport(target.decode('ascii'), None)
        return host, port, b'', True
    u = urlsplit(target.decode('ascii'))
    if u.scheme != 'http' or not u.hostname: raise ValueError('only CONNECT and absolute http:// URLs')
    path = (u.path or '/') + (f'?{u.query}' if u.query else '')
    keep = [l for l in lines[1:] if l and l.split(b':', 1)[0].strip().lower() not in DROP]
    prefix = b' '.join((method, path.encode('ascii'), ver)) + b'\r\n' + b''.join(l + b'\r\n' for l in keep) + b'Connection: close\r\n\r\n'
    host = u.hostname if ':' not in u.hostname else f'[{u.hostname}]'
    return host, u.port or 80, prefix, False


def isolation_tag(head):
    """The isolation tag of a request (32 hex digits), or ''. Anything else in that header is ignored."""
    for line in head.split(b'\r\n')[1:]:
        k, _, v = line.partition(b':'); v = v.strip()
        if k.strip().lower() == ISOLATION and len(v) == 32 and not v.strip(b'0123456789abcdef'): return v.decode()
    return ''


class GuestNet:
    def __init__(self, mux):
        self.mux, self.lock = mux, threading.Lock()
        self.next_sid, self.pending, self.streams = 1, {}, {}

    def reader(self):
        try:
            while True:
                t, sid, p = self.mux.frame()
                if t in (M.OK, M.FAIL):
                    w = self.pending.get(sid)
                    if w: w[1] = (t, p.decode('utf-8', 'replace')); w[0].set()
                else:
                    st = self.streams.get(sid)
                    if st: st.feed(t, p)
        except (EOFError, OSError, M.ProtocolError) as e:
            print('net: channel closed:', e, flush=True)
        finally:
            self.mux.dead = True
            for w in list(self.pending.values()): w[1] = (M.FAIL, 'failed: channel closed'); w[0].set()
            for st in list(self.streams.values()): st.close('channel closed', send_rst=False)

    def handle(self, c):
        try:
            c.settimeout(30)
            head = b''
            while b'\r\n\r\n' not in head:
                d = c.recv(8192)
                if not d or len(head) > MAX_HEAD: raise ValueError('incomplete request head')
                head += d
            head, _, rest = head.partition(b'\r\n\r\n')
            host, port, prefix, is_connect = parse_head(head); tag = isolation_tag(head)
        except (ValueError, UnicodeDecodeError, OSError) as e:
            self._reply(c, 400, f'cachy proxy: {e}'); return
        with self.lock:
            sid = self.next_sid; self.next_sid += 1
            w = self.pending[sid] = [threading.Event(), None]
            try: self.mux.send(M.OPEN, sid, f'{host} {port}{" " + tag if tag else ""}'.encode('ascii'))
            except (OSError, M.ProtocolError, UnicodeEncodeError) as e:
                self.pending.pop(sid, None); self._reply(c, 502, f'cachy proxy: {e}'); return
        ok = w[0].wait(ISOLATED_OPEN_TIMEOUT if tag else OPEN_TIMEOUT); self.pending.pop(sid, None)
        if not ok:
            try: self.mux.send(M.RST, sid)
            except OSError: pass
            self._reply(c, 504, 'cachy proxy: host filter did not answer'); return
        t, msg = w[1]
        if t == M.FAIL:
            self._reply(c, 403 if msg.startswith('refused') else 502, f'cachy network filter {msg}'); return
        c.settimeout(None)
        if is_connect:
            try: c.sendall(b'HTTP/1.1 200 Connection established\r\n\r\n')
            except OSError: return
        st = M.Stream(self.mux, sid, c, prefix=prefix + rest, done=lambda st, why: self.streams.pop(st.sid, None))
        self.streams[sid] = st
        st.start()

    @staticmethod
    def _reply(c, code, text):
        reason = {400: 'Bad Request', 403: 'Forbidden', 502: 'Bad Gateway', 504: 'Gateway Timeout'}[code]
        body = (text + '\n').encode('utf-8', 'replace')
        try: c.sendall(f'HTTP/1.1 {code} {reason}\r\nContent-Type: text/plain\r\nContent-Length: {len(body)}\r\nConnection: close\r\n\r\n'.encode() + body)
        except OSError: pass
        c.close()


def serve(mux, port, ready=None):
    g = GuestNet(mux)
    threading.Thread(target=g.reader, daemon=True).start()
    srv = socket.socket(); srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    srv.bind(('127.0.0.1', port)); srv.listen(128)
    if ready: ready(srv)
    while True:
        c, _ = srv.accept()
        threading.Thread(target=g.handle, args=(c,), daemon=True).start()


if __name__ == '__main__':
    dev = sys.argv[1] if len(sys.argv) > 1 else find_port()
    port = int(sys.argv[2]) if len(sys.argv) > 2 else 3128
    fd = os.open(dev, os.O_RDWR)
    print(f'NET_GUEST listening on 127.0.0.1:{port} via {dev}', flush=True)
    serve(M.Mux(lambda n: os.read(fd, n), M.fd_writer(fd)), port)
