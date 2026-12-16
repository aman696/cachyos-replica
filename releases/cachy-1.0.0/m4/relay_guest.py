"""Guest end of the inference relay: HTTP on 127.0.0.1:8095 -> framed messages on the virtio-serial port 'relay0'.
The guest has no network interface; this port is its only path to a model, and the host decides what passes."""
import http.server, json, os, sys, threading
from pathlib import Path

def find_port():
    for p in Path('/sys/class/virtio-ports').glob('*/name'):
        if p.read_text().strip() == 'relay0': return '/dev/' + p.parent.name
    sys.exit('relay port not found')

class Port:
    def __init__(self, dev): self.fd = os.open(dev, os.O_RDWR); self.buf = b''; self.lock = threading.Lock()
    def write(self, b):
        while b: n = os.write(self.fd, b); b = b[n:]
    def _fill(self):
        c = os.read(self.fd, 65536)
        if not c: raise EOFError
        self.buf += c
    def line(self):
        while b'\n' not in self.buf: self._fill()
        l, self.buf = self.buf.split(b'\n', 1); return l.decode()
    def exact(self, n):
        while len(self.buf) < n: self._fill()
        d, self.buf = self.buf[:n], self.buf[n:]; return d

PORT = Port(find_port())

class H(http.server.BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'
    def log_message(self, *a): pass
    def _relay(self, method):
        n = int(self.headers.get('Content-Length') or 0)
        body = self.rfile.read(n).decode('utf-8', 'replace') if n else ''
        env = json.dumps({'method': method, 'path': self.path, 'body': body}).encode()
        with PORT.lock:
            PORT.write(f'REQ {len(env)}\n'.encode() + env)
            _, status, ctype = PORT.line().split(' ', 2)
            self.send_response(int(status)); self.send_header('Content-Type', ctype); self.send_header('Connection', 'close'); self.end_headers()
            while True:
                l = PORT.line()
                if l == 'END': break
                data = PORT.exact(int(l.split()[1]))
                try: self.wfile.write(data); self.wfile.flush()
                except BrokenPipeError: pass
        self.close_connection = True
    def do_GET(self): self._relay('GET')
    def do_POST(self): self._relay('POST')

srv = http.server.HTTPServer(('127.0.0.1', 8095), H)
print('RELAY_GUEST listening on 127.0.0.1:8095', flush=True)
srv.serve_forever()
