"""Service channel: lets the host reach ONE fixed TCP port inside a guest (for example SearXNG on 127.0.0.1:8888), over
virtio port 'svc0' with the netmux framing. The direction is the reverse of net0: here only the host sends OPEN, the guest
only answers OK/FAIL, and the guest connects to nothing but its own configured loopback port.

Host:  HostService(qemu_sock, public_sock).start()   QEMU connects to qemu_sock; local clients (another session's network
       filter) connect to public_sock (mode 0600), and each client connection becomes one stream into the guest.
Guest: python3 svc.py guest DEVICE PORT
"""
import importlib.util, os, socket, sys, threading
from pathlib import Path

_s = importlib.util.spec_from_file_location('netmux', Path(__file__).resolve().parent / 'netmux.py')
M = importlib.util.module_from_spec(_s); _s.loader.exec_module(M)

MAX_STREAMS = 32
OPEN_TIMEOUT = 15


class HostService:
    def __init__(self, qemu_sock, public_sock, logf=print, max_streams=MAX_STREAMS):
        self.qemu_sock, self.public_sock, self.logf, self.max_streams = Path(qemu_sock), Path(public_sock), logf, max_streams
        self.mux = None; self.ready = threading.Event(); self.lock = threading.Lock()
        self.next_sid, self.pending, self.streams = 1, {}, {}
        self.stop_ev = threading.Event()

    def start(self):
        self.qsrv = socket.socket(socket.AF_UNIX); self.qsrv.bind(str(self.qemu_sock)); self.qsrv.listen(1); os.chmod(self.qemu_sock, 0o600)
        threading.Thread(target=self._accept_qemu, daemon=True).start()

    def attach(self, read, write):
        """Use an existing byte channel instead of QEMU's socket (tests)."""
        self.mux = M.Mux(read, write); self.ready.set()
        threading.Thread(target=self._reader, daemon=True).start()

    def _accept_qemu(self):
        try: c, _ = self.qsrv.accept()
        except OSError: return
        self.qsrv.close(); self.qconn = c
        self.attach(c.recv, M.sock_writer(c))
        try: self.public_sock.unlink()
        except OSError: pass
        self.psrv = socket.socket(socket.AF_UNIX); self.psrv.bind(str(self.public_sock)); self.psrv.listen(16); os.chmod(self.public_sock, 0o600)
        threading.Thread(target=self._accept_clients, daemon=True).start()

    def _accept_clients(self):
        while not self.stop_ev.is_set():
            try: c, _ = self.psrv.accept()
            except OSError: return
            threading.Thread(target=self.bridge, args=(c,), daemon=True).start()

    def bridge(self, c):
        """Open one stream into the guest and pipe the client socket through it."""
        def _done(st_obj, why):
            with self.lock: self.streams.pop(st_obj.sid, None)
        with self.lock:
            if len(self.streams) + len(self.pending) >= self.max_streams: c.close(); return
            sid = self.next_sid; self.next_sid += 1
            st = M.Stream(self.mux, sid, c, done=_done)
            w = self.pending[sid] = [threading.Event(), None, st]
        try: self.mux.send(M.OPEN, sid, b'svc')
        except OSError:
            with self.lock: self.pending.pop(sid, None)
            c.close(); return
        if not w[0].wait(OPEN_TIMEOUT) or w[1] != M.OK:
            with self.lock:
                self.pending.pop(sid, None)
                self.streams.pop(sid, None)
            try: self.mux.send(M.RST, sid)
            except OSError: pass
            c.close(); return
        st.start()

    def _reader(self):
        try:
            while True:
                t, sid, p = self.mux.frame()
                if t in (M.OK, M.FAIL):
                    with self.lock:
                        w = self.pending.pop(sid, None)
                        if w and t == M.OK:
                            self.streams[sid] = w[2]   # register before waking bridge so early frames never drop
                    if w: w[1] = t; w[0].set()
                elif t == M.OPEN: raise M.ProtocolError('guest may not open streams on the service channel')
                else:
                    with self.lock: st = self.streams.get(sid)
                    if st: st.feed(t, p)
        except (EOFError, OSError, M.ProtocolError) as e:
            self.logf('svc: channel closed:', e)
        finally:
            if self.mux: self.mux.dead = True
            with self.lock:
                pend = list(self.pending.values()); self.pending.clear()
                strs = list(self.streams.values()); self.streams.clear()
            for w in pend: w[1] = M.FAIL; w[0].set()
            for st in strs: st.close('channel closed', send_rst=False)

    def close(self):
        self.stop_ev.set()
        for x in ('qsrv', 'psrv', 'qconn'):
            try: getattr(self, x).close()
            except (AttributeError, OSError): pass
        for s in (self.public_sock, self.qemu_sock):
            try: s.unlink()
            except OSError: pass


def guest_serve(mux, port):
    """Guest side: every OPEN connects to 127.0.0.1:port, and only there."""
    streams = {}
    try:
        while True:
            t, sid, p = mux.frame()
            if t == M.OPEN:
                try: s = socket.create_connection(('127.0.0.1', port), 5)
                except OSError: mux.send(M.FAIL, sid, b'service not listening'); continue
                s.settimeout(None)
                st = M.Stream(mux, sid, s, done=lambda st, why: streams.pop(st.sid, None))
                streams[sid] = st; mux.send(M.OK, sid); st.start()
            elif t in (M.OK, M.FAIL): raise M.ProtocolError('host sent OK/FAIL on the service channel')
            else:
                st = streams.get(sid)
                if st: st.feed(t, p)
    except (EOFError, OSError, M.ProtocolError) as e:
        print('svc: channel closed:', e, flush=True)


if __name__ == '__main__' and len(sys.argv) == 4 and sys.argv[1] == 'guest':
    port = int(sys.argv[3])
    if not 1024 <= port <= 65535: sys.exit('port must be 1024..65535')
    fd = os.open(sys.argv[2], os.O_RDWR)
    print(f'SVC_GUEST forwarding host streams to 127.0.0.1:{port}', flush=True)
    guest_serve(M.Mux(lambda n: os.read(fd, n), M.fd_writer(fd)), port)
