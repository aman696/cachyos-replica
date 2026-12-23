"""A small RFB (VNC) client for the tests of the Tor window: standard library only, no window. Encodings raw, copyrect, ZRLE.
Every size and length from the server is checked. Colours are RGB565, little endian, as kestrel gui asks for them."""
import select, socket, struct, time, zlib

RAW, COPYRECT, ZRLE, DESKTOP_SIZE, EXT_DESKTOP_SIZE = 0, 1, 16, -223, -308
MAX_SIDE, MAX_RECT = 4096, 64 * 2**20
KEYS = {'Return': 0xff0d, 'Escape': 0xff1b, 'BackSpace': 0xff08, 'Tab': 0xff09, 'Down': 0xff54, 'Up': 0xff52, 'Page_Down': 0xff56, 'Page_Up': 0xff55,
        'Home': 0xff50, 'End': 0xff57, 'Control': 0xffe3, 'Shift': 0xffe1, 'F6': 0xffc3}

class RfbError(Exception): pass

class Client:
    def __init__(self, path=None, sock=None, encodings=(COPYRECT, ZRLE, RAW, EXT_DESKTOP_SIZE, DESKTOP_SIZE), decode=True, timeout=30):
        self.s = sock or socket.socket(socket.AF_UNIX); self.s.settimeout(timeout)
        if path: self.s.connect(str(path))
        self.buf = bytearray(); self.decode, self.z = decode, zlib.decompressobj()
        self.bytes = self.updates = self.cut_texts = self.bells = 0; self.rects = {}; self.set_size_result = None; self.screens = b''
        if self.read(12)[:4] != b'RFB ': raise RfbError('not RFB')
        self.s.sendall(b'RFB 003.008\n')
        n = self.read(1)[0]
        if not n: raise RfbError(self.read(struct.unpack('>I', self.read(4))[0] & 1023).decode('utf-8', 'replace'))
        self.security = tuple(self.read(n))
        if 1 not in self.security: raise RfbError(f'no "None" security, only {self.security}')
        self.s.sendall(b'\x01')
        if self.read(4) != bytes(4): raise RfbError('refused')
        self.s.sendall(b'\x01')                                         # shared
        w, h = struct.unpack('>HH', self.read(4)); self.native = self.read(16); self.name = self.read(min(4096, struct.unpack('>I', self.read(4))[0]))
        self.resize(w, h)
        self.s.sendall(struct.pack('>BxxxBBBBHHHBBBxxx', 0, 16, 16, 0, 1, 31, 63, 31, 11, 5, 0))
        self.s.sendall(struct.pack('>BxH', 2, len(encodings)) + b''.join(struct.pack('>i', e) for e in encodings))
    def read(self, n):
        while len(self.buf) < n:
            d = self.s.recv(1 << 18)
            if not d: raise RfbError('closed')
            self.buf += d; self.bytes += len(d)
        b = bytes(self.buf[:n]); del self.buf[:n]; return b
    def resize(self, w, h):
        if not 0 < w <= MAX_SIDE or not 0 < h <= MAX_SIDE: raise RfbError(f'bad size {w}x{h}')
        self.w, self.h, self.fb = w, h, bytearray(w * h * 2)
    # ---- to the server
    def request(self, incremental=True): self.s.sendall(struct.pack('>BBHHHH', 3, incremental, 0, 0, self.w, self.h))
    def pointer(self, x, y, buttons=0): self.s.sendall(struct.pack('>BBHH', 5, buttons, x, y))
    def click(self, x, y, button=1): self.pointer(x, y); self.pointer(x, y, 1 << button - 1); self.pointer(x, y)
    def wheel(self, x, y, down=True, n=1):
        for _ in range(n): self.pointer(x, y, 16 if down else 8); self.pointer(x, y)
    def key(self, sym, down): self.s.sendall(struct.pack('>BBxxI', 4, down, sym))
    def press(self, *names):
        syms = [KEYS.get(n) or ord(n) for n in names]
        for k in syms: self.key(k, 1)
        for k in reversed(syms): self.key(k, 0)
    def type(self, text):
        for ch in text: self.press(ch)
    def cut_text(self, text): b = text.encode('latin-1'); self.s.sendall(struct.pack('>BxxxI', 6, len(b)) + b)
    def set_size(self, w, h): self.s.sendall(struct.pack('>BxHHBx', 251, w, h, 1) + struct.pack('>IHHHHI', 0, 0, 0, w, h, 0))
    # ---- from the server
    def message(self):
        """Reads one message. Returns True if it was a framebuffer update."""
        t = self.read(1)[0]
        if t == 2: self.bells += 1; return False
        if t == 3:
            n = struct.unpack('>xxxi', self.read(7))[0]
            if abs(n) > MAX_RECT: raise RfbError('cut text too long')
            self.read(abs(n)); self.cut_texts += 1; return False
        if t != 0: raise RfbError(f'unknown message {t}')
        for _ in range(struct.unpack('>xH', self.read(3))[0]): self.rect()
        self.updates += 1; return True
    def rect(self):
        x, y, w, h, enc = struct.unpack('>HHHHi', self.read(12)); self.rects[enc] = self.rects.get(enc, 0) + 1
        if enc == DESKTOP_SIZE: self.resize(w, h); return
        if enc == EXT_DESKTOP_SIZE:
            n = self.read(4)[0]; self.screens = self.read(16 * n)
            if x == 1: self.set_size_result = y                          # the answer to our SetDesktopSize: 0 = done
            if (w, h) != (self.w, self.h) and not (x == 1 and y): self.resize(w, h)
            return
        if x + w > self.w or y + h > self.h: raise RfbError('rectangle outside the screen')
        if enc == COPYRECT:
            sx, sy = struct.unpack('>HH', self.read(4))
            if sx + w > self.w or sy + h > self.h: raise RfbError('copy from outside the screen')
            rows = [self.fb[((sy + i) * self.w + sx) * 2:((sy + i) * self.w + sx + w) * 2] for i in range(h)]
            for i, r in enumerate(rows): self.put(x, y + i, r)
        elif enc == RAW:
            d = self.read(w * h * 2)
            for i in range(h): self.put(x, y + i, d[i * w * 2:(i + 1) * w * 2])
        elif enc == ZRLE:
            n = struct.unpack('>I', self.read(4))[0]
            if n > MAX_RECT: raise RfbError('ZRLE data too long')
            d = self.read(n)
            if self.decode: self.zrle(x, y, w, h, d)
        else: raise RfbError(f'encoding {enc} was not asked for')
    def put(self, x, y, row): o = (y * self.w + x) * 2; self.fb[o:o + len(row)] = row
    def zrle(self, x, y, w, h, data):
        limit = w * h * 3 + 65536                                          # more than any valid rectangle needs
        d = self.z.decompress(data, limit); p = 0
        if self.z.unconsumed_tail: raise RfbError('ZRLE data grows too much')
        for ty in range(0, h, 64):
            for tx in range(0, w, 64):
                tw, th = min(64, w - tx), min(64, h - ty); n = tw * th; sub = d[p]; p += 1
                if sub == 0: px = d[p:p + n * 2]; p += n * 2
                elif sub == 1: px = d[p:p + 2] * n; p += 2
                elif sub <= 16:
                    pal = [d[p + 2 * i:p + 2 * i + 2] for i in range(sub)]; p += 2 * sub; bits = 1 if sub == 2 else 2 if sub <= 4 else 4; out = []
                    for _ in range(th):
                        row = d[p:p + (tw * bits + 7) // 8]; p += len(row)
                        out += [pal[row[i * bits >> 3] >> (8 - bits - (i * bits & 7)) & (1 << bits) - 1] for i in range(tw)]
                    px = b''.join(out)
                elif sub == 128 or sub >= 130:
                    pal = [d[p + 2 * i:p + 2 * i + 2] for i in range(sub - 128)]; p += 2 * (sub - 128); out = []; k = 0
                    while k < n:
                        if pal: i = d[p]; p += 1; c = pal[i & 127]; long = i & 128
                        else: c = d[p:p + 2]; p += 2; long = True
                        run = 1
                        while long: b = d[p]; p += 1; run += b; long = b == 255
                        out.append(c * run); k += run
                    px = b''.join(out)
                else: raise RfbError(f'bad ZRLE tile {sub}')
                if len(px) != n * 2: raise RfbError('bad ZRLE tile length')
                for i in range(th): self.put(x + tx, y + ty + i, px[i * tw * 2:(i + 1) * tw * 2])
        if p != len(d): raise RfbError('ZRLE data left over')
    def watch(self, seconds, quiet=None):
        """Follows the screen for some seconds, or until nothing changed for `quiet` seconds."""
        end = time.monotonic() + seconds; last = time.monotonic(); self.request()
        while (now := time.monotonic()) < end and not (quiet and now - last > quiet):
            if not self.buf and not select.select([self.s], [], [], 0.05)[0]: continue
            if self.message(): last = time.monotonic(); self.request()
    def ppm(self, path):
        out = bytearray()
        for (v,) in struct.iter_unpack('<H', self.fb): out += bytes(((v >> 11) * 255 // 31, (v >> 5 & 63) * 255 // 63, (v & 31) * 255 // 31))
        with open(path, 'wb') as f: f.write(b'P6\n%d %d\n255\n' % (self.w, self.h) + out)
    def close(self): self.s.close()
