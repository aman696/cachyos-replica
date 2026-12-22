"""Guest end of the inference relay: HTTP on 127.0.0.1:8095 -> multiplexed framed messages on virtio-serial port 'relay0'.
The guest has no network interface; this port is its only path to a model, and the host decides what passes.
Uses request-ID multiplexing (REQ <id> <len> -> RSP/CHUNK/END <id>) so parallel calls do not block behind PORT.lock."""
import http.server, json, os, queue, sys, threading, time
from pathlib import Path

MAX_REQ = 2 * 2**20
MAX_CHUNK = 256 * 2**10
QUEUE_TIMEOUT = 900
STALL_TIMEOUT = 30              # drop a request whose client took nothing for this long

def find_port():
    for p in Path('/sys/class/virtio-ports').glob('*/name'):
        try:
            if p.read_text().strip() == 'relay0': return '/dev/' + p.parent.name
        except OSError:
            continue
    sys.exit('relay port not found')

class Port:
    def __init__(self, dev):
        self.fd = os.open(dev, os.O_RDWR)
        self.buf = bytearray()
        self.wlock = threading.Lock()
        self.qlock = threading.Lock()
        self.pending = {}
        self.next_id = 0
        self.dead = False
        threading.Thread(target=self._reader, daemon=True).start()
    def _write(self, b):
        with self.wlock:
            view = memoryview(b)
            while view:
                n = os.write(self.fd, view)
                if n <= 0: raise OSError('short write on relay port')
                view = view[n:]
    def _fill(self):
        c = os.read(self.fd, 65536)
        if not c: raise EOFError('relay port closed')
        self.buf.extend(c)
    def _line(self):
        while b'\n' not in self.buf: self._fill()
        i = self.buf.index(b'\n')
        l = bytes(self.buf[:i]); del self.buf[:i + 1]
        return l.decode('utf-8', 'replace')
    def _exact(self, n):
        if n < 0 or n > MAX_CHUNK: raise ValueError(f'bad chunk length {n}')
        while len(self.buf) < n: self._fill()
        d = bytes(self.buf[:n]); del self.buf[:n]
        return d
    def _reader(self):
        try:
            while True:
                parts = self._line().split(' ', 3)
                kind = parts[0]
                if kind == 'RSP' and len(parts) == 4:
                    try: rid, status, ctype = int(parts[1]), int(parts[2]), parts[3]
                    except ValueError: continue
                    q = self._get(rid)
                    if q is not None: self._put(rid, q, ('RSP', status, ctype))
                elif kind == 'CHUNK' and len(parts) == 3:
                    try: rid, n = int(parts[1]), int(parts[2])
                    except ValueError: continue
                    data = self._exact(n)
                    q = self._get(rid)
                    if q is not None: self._put(rid, q, ('CHUNK', data))
                elif kind == 'END' and len(parts) == 2:
                    try: rid = int(parts[1])
                    except ValueError: continue
                    q = self._get(rid)
                    if q is not None: self._put(rid, q, ('END',))
        except Exception as e:
            with self.qlock:
                self.dead = True
                qs = list(self.pending.values())
                self.pending.clear()
            for q in qs:
                try: q.put_nowait(('ERR', str(e)))
                except queue.Full: pass
    def _put(self, rid, q, item):
        """Queue one event. The single reader serves all requests, so it never waits forever for one client: it gives up
        when that request is finished, and drops it when the client took nothing for STALL_TIMEOUT."""
        end = time.monotonic() + STALL_TIMEOUT
        while True:
            try: q.put(item, timeout=0.2); return
            except queue.Full: pass
            if self._get(rid) is not q: return
            if time.monotonic() > end:
                self.done(rid)
                try: q.get_nowait()                          # make room, so the handler learns the reply was cut
                except queue.Empty: pass
                try: q.put_nowait(('ERR', 'client too slow'))
                except queue.Full: pass
                return
    def _get(self, rid):
        with self.qlock:
            return self.pending.get(rid)
    def request(self, env):
        q = queue.Queue(maxsize=256)
        with self.qlock:
            if self.dead: raise EOFError('relay port closed')
            self.next_id += 1
            rid = self.next_id
            self.pending[rid] = q
        try:
            self._write(f'REQ {rid} {len(env)}\n'.encode() + env)
        except Exception:
            with self.qlock: self.pending.pop(rid, None)
            raise
        return rid, q
    def done(self, rid):
        with self.qlock:
            self.pending.pop(rid, None)

def make_handler(port):
    class H(http.server.BaseHTTPRequestHandler):
        protocol_version = 'HTTP/1.1'
        def log_message(self, *a): pass
        def _relay(self, method):
            try: n = int(self.headers.get('Content-Length') or 0)
            except ValueError:
                self.send_response(400); self.send_header('Connection', 'close'); self.end_headers(); return
            if n < 0 or n > MAX_REQ:
                self.send_response(413); self.send_header('Connection', 'close'); self.end_headers(); return
            body = self.rfile.read(n).decode('utf-8', 'replace') if n else ''
            env = json.dumps({'method': method, 'path': self.path, 'body': body}).encode()
            rid, q = port.request(env)
            try:
                try: msg = q.get(timeout=QUEUE_TIMEOUT)
                except queue.Empty:
                    self.send_response(504); self.send_header('Connection', 'close'); self.end_headers(); return
                if msg[0] != 'RSP':
                    self.send_response(502); self.send_header('Content-Type', 'application/json'); self.send_header('Connection', 'close'); self.end_headers()
                    self.wfile.write(b'{"error":{"message":"relay port closed"}}'); return
                _, status, ctype = msg
                self.send_response(status); self.send_header('Content-Type', ctype); self.send_header('Connection', 'close'); self.end_headers()
                while True:
                    try: ev = q.get(timeout=QUEUE_TIMEOUT)
                    except queue.Empty: break
                    if ev[0] == 'END': break
                    if ev[0] == 'ERR': break
                    try: self.wfile.write(ev[1]); self.wfile.flush()
                    except (BrokenPipeError, ConnectionResetError): break
            finally:
                port.done(rid)
                self.close_connection = True
        def do_GET(self): self._relay('GET')
        def do_POST(self): self._relay('POST')
    return H

if __name__ == '__main__':
    PORT = Port(find_port())
    srv = http.server.ThreadingHTTPServer(('127.0.0.1', 8095), make_handler(PORT))
    print('RELAY_GUEST listening on 127.0.0.1:8095 (mux)', flush=True)
    srv.serve_forever()
