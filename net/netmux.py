"""Framed multiplexer shared by the host filter (netproxy.py) and the guest proxy (net_guest.py).

The guest has no network interface. Its only path out is the virtio-serial port 'net0', which carries frames:
    type (1 byte) | stream id (4 bytes, big endian) | payload length (4 bytes) | payload (at most 64 KiB)
Only the guest opens streams (OPEN "host port"); only the host answers OK or FAIL. DATA is credit-limited per stream
(WINDOW frames in flight), so one slow connection never stalls the others and a peer that ignores credit is cut off.
"""
import queue, socket, struct, threading

OPEN, OK, FAIL, DATA, EOF, RST, CREDIT = range(1, 8)
TYPES = {OPEN, OK, FAIL, DATA, EOF, RST, CREDIT}
NAMES = {OPEN: 'OPEN', OK: 'OK', FAIL: 'FAIL', DATA: 'DATA', EOF: 'EOF', RST: 'RST', CREDIT: 'CREDIT'}
HDR = struct.Struct('>BII')
MAX_PAYLOAD = 65536
WINDOW = 64                      # DATA frames in flight per stream and direction: at most 4 MiB buffered
_STOP = object()


class ProtocolError(Exception): pass


def encode(t, sid, payload=b''):
    if t not in TYPES or not 0 < sid < 2**32 or len(payload) > MAX_PAYLOAD:
        raise ProtocolError(f'cannot encode frame type={t} sid={sid} len={len(payload)}')
    return HDR.pack(t, sid, len(payload)) + payload


class Reader:
    """Parses frames from a byte source read(n) -> bytes ('' at end). Rejects unknown types, stream 0 and oversize."""
    def __init__(self, read):
        self.read, self.buf = read, bytearray()

    def _need(self, n):
        while len(self.buf) < n:
            c = self.read(262144)
            if not c: raise EOFError('mux closed')
            self.buf += c

    def frame(self):
        self._need(HDR.size)
        t, sid, n = HDR.unpack_from(self.buf)
        if t not in TYPES or sid == 0 or n > MAX_PAYLOAD:
            raise ProtocolError(f'bad frame header type={t} sid={sid} len={n}')
        self._need(HDR.size + n)
        p = bytes(self.buf[HDR.size:HDR.size + n]); del self.buf[:HDR.size + n]
        return t, sid, p


class Mux:
    """One frame writer (thread-safe) plus a frame reader over a byte channel."""
    def __init__(self, read, write):
        self.reader, self._write, self.lock, self.dead = Reader(read), write, threading.Lock(), False

    def send(self, t, sid, payload=b''):
        f = encode(t, sid, payload)
        with self.lock:
            if self.dead: raise OSError('mux closed')
            try: self._write(f)
            except OSError: self.dead = True; raise

    def frame(self): return self.reader.frame()


def sock_writer(sock): return sock.sendall


def fd_writer(fd):
    import os
    def w(b):
        mv = memoryview(b)
        while mv: mv = mv[os.write(fd, mv):]
    return w


class Stream:
    """Bridges one TCP socket to one mux stream.
    up:   socket -> DATA frames (waits for credit), then EOF
    down: DATA frames -> socket (returns one credit per frame written), EOF -> shutdown(SHUT_WR)
    count(direction, n) -> bool lets the host enforce byte limits; done(stream, reason) is called exactly once."""
    def __init__(self, mux, sid, sock, prefix=b'', count=None, done=None):
        self.mux, self.sid, self.sock, self.prefix = mux, sid, sock, prefix
        self.count = count or (lambda d, n: True)
        self.done_cb = done
        self.q = queue.Queue()
        self.cv = threading.Condition()
        self.credit = WINDOW
        self.closed = self.eof_in = False
        self.halves = 0                                  # 2 = both directions finished cleanly
        self.bytes = {'up': 0, 'down': 0}
        self.reason = None

    def start(self):
        threading.Thread(target=self._up, daemon=True).start()
        threading.Thread(target=self._down, daemon=True).start()

    # ---- socket -> peer
    def _send_data(self, d):
        for i in range(0, len(d), MAX_PAYLOAD):
            chunk = d[i:i + MAX_PAYLOAD]
            with self.cv:
                while self.credit == 0 and not self.closed: self.cv.wait()
                if self.closed: return False
                self.credit -= 1
            if not self.count('up', len(chunk)): self.abort('byte limit reached'); return False
            self.bytes['up'] += len(chunk)
            self.mux.send(DATA, self.sid, chunk)
        return True

    def _up(self):
        try:
            if self.prefix and not self._send_data(self.prefix): return
            while True:
                d = self.sock.recv(MAX_PAYLOAD)
                if not d: break
                if not self._send_data(d): return
            self.mux.send(EOF, self.sid)
        except OSError as e:
            self.abort(f'local socket: {e.__class__.__name__}'); return
        self._half()

    # ---- peer -> socket
    def _down(self):
        while True:
            d = self.q.get()
            if d is _STOP: return
            if d is None: break
            try:
                self.sock.sendall(d)
                self.mux.send(CREDIT, self.sid, struct.pack('>I', 1))
            except OSError as e:
                self.abort(f'local socket: {e.__class__.__name__}'); return
        try: self.sock.shutdown(socket.SHUT_WR)
        except OSError: pass
        self._half()

    def feed(self, t, p):
        """Called from the mux reader thread. Never blocks."""
        if self.closed: return
        if t == DATA:
            if self.eof_in or self.q.qsize() >= WINDOW: self.abort('peer exceeded its window'); return
            if not self.count('down', len(p)): self.abort('byte limit reached'); return
            self.bytes['down'] += len(p)
            self.q.put(p)
        elif t == EOF:
            if not self.eof_in: self.eof_in = True; self.q.put(None)
        elif t == CREDIT:
            if len(p) != 4: self.abort('bad credit frame'); return
            n = struct.unpack('>I', p)[0]
            with self.cv:
                self.credit += n
                if self.credit > WINDOW: self.credit = WINDOW; self.cv.notify_all(); self.abort('peer over-credited'); return
                self.cv.notify_all()
        elif t == RST:
            self.close('reset by peer', send_rst=False)
        else:
            self.abort(f'unexpected {NAMES.get(t, t)} on open stream')

    def _half(self):
        with self.cv:
            self.halves += 1
            last = self.halves == 2
        if last: self.close('closed', send_rst=False)

    def abort(self, why): self.close(why, send_rst=True)

    def close(self, why, send_rst=True):
        with self.cv:
            if self.closed: return
            self.closed = True; self.reason = why; self.cv.notify_all()
        self.q.put(_STOP)
        try: self.sock.shutdown(socket.SHUT_RDWR)       # wakes a recv() blocked in the up thread
        except OSError: pass
        try: self.sock.close()
        except OSError: pass
        if send_rst:
            try: self.mux.send(RST, self.sid)
            except OSError: pass
        if self.done_cb: self.done_cb(self, why)
