"""Guest end of the inference relay: HTTP on 127.0.0.1:8095 -> multiplexed framed messages on virtio-serial port 'relay0'.
The guest has no network interface; this port is its only path to a model, and the host decides what passes.
Uses request-ID multiplexing (REQ <id> <len> -> RSP/CHUNK/END <id>) so parallel calls do not block behind PORT.lock."""
import http.server, json, os, queue, sys, threading
from pathlib import Path

def find_port():
    for p in Path('/sys/class/virtio-ports').glob('*/name'):
        if p.read_text().strip() == 'relay0': return '/dev/' + p.parent.name
    sys.exit('relay port not found')

class Port:
    def __init__(self, dev):
        self.fd = os.open(dev, os.O_RDWR)
        self.buf = b''
        self.wlock = threading.Lock()
        self.qlock = threading.Lock()
        self.pending = {}
        self.next_id = 0
        self.dead = False
        threading.Thread(target=self._reader, daemon=True).start()
    def _write(self, b):
        with self.wlock:
            while b:
                n = os.write(self.fd, b)
                b = b[n:]
    def _fill(self):
        c = os.read(self.fd, 65536)
        if not c: raise EOFError('relay port closed')
        self.buf += c
    def _line(self):
        while b'\n' not in self.buf: self._fill()
        l, self.buf = self.buf.split(b'\n', 1)
        return l.decode()
    def _exact(self, n):
        while len(self.buf) < n: self._fill()
        d, self.buf = self.buf[:n], self.buf[n:]
        return d
    def _reader(self):
        try:
            while True:
                parts = self._line().split(' ', 3)
                kind = parts[0]
                if kind == 'RSP' and len(parts) == 4:
                    rid, status, ctype = int(parts[1]), int(parts[2]), parts[3]
                    q = self._get(rid)
                    if q is not None: q.put(('RSP', status, ctype))
                elif kind == 'CHUNK' and len(parts) == 3:
                    rid, n = int(parts[1]), int(parts[2])
                    data = self._exact(n)
                    q = self._get(rid)
                    if q is not None: q.put(('CHUNK', data))
                elif kind == 'END' and len(parts) == 2:
                    rid = int(parts[1])
                    q = self._get(rid)
                    if q is not None: q.put(('END',))
        except Exception as e:
            with self.qlock:
                self.dead = True
                qs = list(self.pending.values())
                self.pending.clear()
            for q in qs: q.put(('ERR', str(e)))
    def _get(self, rid):
        with self.qlock:
            return self.pending.get(rid)
    def request(self, env):
        q = queue.Queue()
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
            n = int(self.headers.get('Content-Length') or 0)
            body = self.rfile.read(n).decode('utf-8', 'replace') if n else ''
            env = json.dumps({'method': method, 'path': self.path, 'body': body}).encode()
            rid, q = port.request(env)
            try:
                msg = q.get()
                if msg[0] != 'RSP':
                    self.send_response(502); self.send_header('Content-Type', 'application/json'); self.send_header('Connection', 'close'); self.end_headers()
                    self.wfile.write(b'{"error":{"message":"relay port closed"}}'); return
                _, status, ctype = msg
                self.send_response(status); self.send_header('Content-Type', ctype); self.send_header('Connection', 'close'); self.end_headers()
                while True:
                    ev = q.get()
                    if ev[0] == 'END': break
                    if ev[0] == 'ERR': break
                    try: self.wfile.write(ev[1]); self.wfile.flush()
                    except BrokenPipeError: pass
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
