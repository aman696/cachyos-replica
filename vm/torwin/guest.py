"""The guest side of the Tor window (docs/decisions/0014-tor-window.md). Runs in the throwaway VM, started by the session's setup.

  torwin.py serve WxH     as root: makes the folders, then goes on as the user `agent`: SOCKS5 front, Xvnc, openbox, Tor Browser
  torwin.py send BASE64   one command (JSON) to the running server; prints its answer (JSON)

Commands: {"op":"start","url":"…" or null,"pictures":bool,"scripts":bool}   a new browser with these switches
          {"op":"open","url":"…"}                                          a new tab in the running one
Tor Browser has no network of its own here. It uses the SOCKS5 front on 127.0.0.1:9150, which passes each connection to
cachy's proxy on 127.0.0.1:3128 with the name unresolved. The host filter then connects through Tor.
"""
import base64, ctypes, hashlib, json, os, re, shutil, signal, socket, struct, subprocess as sp, sys, threading, time
from pathlib import Path

RUN = Path('/run/torwin')
DOWNLOADS = RUN / 'tmp'                      # small and in memory: a download can go nowhere else, and cannot fill the VM
CTL = RUN / 'ctl'
BROWSER = Path('/opt/tor-browser/Browser')
UID = 1000
SOCKS_PORT, PROXY_PORT, RFB_PORT = 9150, 3128, 5900
SAFEST, SAFER = 1, 2                         # browser.security_level.security_slider
# What SecurityLevel.sys.mjs of Tor Browser 16.0.4 expects for the two levels. If a value differs from its table at the
# start, the browser calls the level "custom" and asks for a restart.
LEVEL_PREFS = {'javascript.options.ion': (False, False), 'javascript.options.baselinejit': (False, False), 'javascript.options.native_regexp': (False, False),
               'mathml.disabled': (True, True), 'gfx.font_rendering.graphite.enabled': (False, False), 'gfx.font_rendering.opentype_svg.enabled': (False, False),
               'svg.disabled': (True, False), 'javascript.options.asmjs': (False, False), 'javascript.options.wasm': (True, True)}
OPENBOX = '''<?xml version="1.0" encoding="UTF-8"?>
<openbox_config xmlns="http://openbox.org/3.4/rc">
<focus><focusNew>yes</focusNew><followMouse>no</followMouse><focusLast>yes</focusLast></focus>
<placement><policy>Smart</policy><center>yes</center></placement>
<desktops><number>1</number><popupTime>0</popupTime></desktops>
<resize><popupShow>Never</popupShow></resize>
<keyboard></keyboard>
<mouse><context name="Client"><mousebind button="Left" action="Press"><action name="Focus"/><action name="Raise"/></mousebind></context></mouse>
<applications>
<application class="*"><decor>no</decor><focus>yes</focus></application>
<application type="normal"><decor>no</decor><maximized>yes</maximized><focus>yes</focus></application>
</applications>
</openbox_config>
'''
# A bus only for `firefox --allow-remote -new-tab`, which reaches the running browser over D-Bus. It starts no services.
BUS = f'''<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig><type>session</type><listen>unix:path={RUN}/bus</listen><auth>EXTERNAL</auth>
<policy context="default"><allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/><allow own="*"/></policy></busconfig>
'''


# ------------------------------------------------------------------ SOCKS5 front
class SocksError(Exception):
    def __init__(self, code, why): super().__init__(why); self.code = code

def recvn(s, n):
    b = b''
    while len(b) < n:
        c = s.recv(n - len(b))
        if not c: raise EOFError('closed')
        b += c
    return b

def socks_request(s):
    """Reads one SOCKS5 greeting and CONNECT request. Returns (host, port, tag); tag stands for the user name and password,
    which Tor Browser sets per site (the host turns it into a Tor circuit of its own). Names stay unresolved."""
    ver, n = recvn(s, 2)
    if ver != 5: raise SocksError(1, 'not SOCKS5')
    methods, tag = recvn(s, n), ''
    if 2 in methods:
        s.sendall(b'\x05\x02')
        if recvn(s, 1) != b'\x01': raise SocksError(1, 'bad login')
        user = recvn(s, recvn(s, 1)[0]); pw = recvn(s, recvn(s, 1)[0]); s.sendall(b'\x01\x00')
        tag = hashlib.sha256(bytes([len(user)]) + user + pw).hexdigest()[:32]
    elif 0 in methods: s.sendall(b'\x05\x00')
    else: s.sendall(b'\x05\xff'); raise EOFError('no common login method')
    ver, cmd, _, kind = recvn(s, 4)
    if ver != 5 or cmd != 1: raise SocksError(7, 'only CONNECT')
    if kind == 3: host = recvn(s, recvn(s, 1)[0]).decode('ascii', 'replace')
    elif kind == 1: host = socket.inet_ntop(socket.AF_INET, recvn(s, 4))
    elif kind == 4: host = '[' + socket.inet_ntop(socket.AF_INET6, recvn(s, 16)) + ']'
    else: raise SocksError(8, 'bad address type')
    port = struct.unpack('>H', recvn(s, 2))[0]
    if not re.fullmatch(r'[A-Za-z0-9._-]{1,253}|\[[0-9a-f:.]{2,45}\]', host): raise SocksError(8, 'bad host name')
    return host, port, tag

def proxy_connect(host, port, tag, proxy):
    s = socket.create_connection(proxy, 10); s.settimeout(120)
    try:
        s.sendall(f'CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\n'.encode() + (f'X-Cachy-Isolation: {tag}\r\n'.encode() if tag else b'') + b'\r\n')
        head = b''
        while b'\r\n\r\n' not in head:                       # byte by byte: what follows belongs to the browser
            c = s.recv(1)
            if not c or len(head) > 8192: raise SocksError(1, 'proxy closed the connection')
            head += c
        code = head.split(b' ', 2)[1:2]
        if code != [b'200']: raise SocksError({b'403': 2, b'504': 6}.get(code[0] if code else b'', 4), 'refused')
        s.settimeout(None); return s
    except BaseException: s.close(); raise

def pump(a, b):
    try:
        while d := a.recv(65536): b.sendall(d)
    except OSError: pass
    try: b.shutdown(socket.SHUT_WR)
    except OSError: pass

def socks_client(c, proxy):
    try:
        with c:
            c.settimeout(30)
            try: up = proxy_connect(*socks_request(c), proxy)
            except SocksError as e: c.sendall(bytes([5, e.code, 0, 1]) + bytes(6)); return
            except OSError: c.sendall(b'\x05\x01\x00\x01' + bytes(6)); return
            with up:
                c.sendall(b'\x05\x00\x00\x01' + bytes(6)); c.settimeout(None)
                t = threading.Thread(target=pump, args=(c, up), daemon=True); t.start(); pump(up, c); t.join()
    except (OSError, EOFError): pass

def socks_serve(srv, proxy=('127.0.0.1', PROXY_PORT)):
    while True:
        c, _ = srv.accept()
        threading.Thread(target=socks_client, args=(c, proxy), daemon=True).start()


# ------------------------------------------------------------------ the browser
def user_js(pictures, scripts):
    """The only settings that differ from a fresh Tor Browser. No setting of its fingerprint protection is touched."""
    level = SAFER if scripts else SAFEST
    prefs = {'browser.security_level.security_slider': level, 'browser.security_level.security_custom': False,
             **{k: v[level - 1] for k, v in LEVEL_PREFS.items()},
             'permissions.default.image': 1 if pictures else 2,
             # downloads: no questions; the folder is in the VM's memory and goes away with it
             'browser.download.useDownloadDir': True, 'browser.download.folderList': 2, 'browser.download.dir': str(DOWNLOADS),
             'browser.download.always_ask_before_handling_new_types': False,
             'browser.startup.homepage': 'about:blank', 'intl.language_notification.shown': True}
    return ''.join(f'user_pref({json.dumps(k)}, {json.dumps(v)});\n' for k, v in prefs.items())

def valid_url(u):     # the host has checked it; this only keeps an option or a second word from reaching the command line
    return isinstance(u, str) and len(u) <= 2048 and re.fullmatch(r'https?://[\x21-\x7e]+', u) is not None

class Message(ctypes.Structure):                   # XClientMessageEvent, filled up to the size of an XEvent
    _fields_ = [('type', ctypes.c_int), ('serial', ctypes.c_ulong), ('send_event', ctypes.c_int), ('display', ctypes.c_void_p), ('window', ctypes.c_ulong),
                ('message_type', ctypes.c_ulong), ('format', ctypes.c_int), ('data', ctypes.c_long * 5), ('room', ctypes.c_long * 24)]

def maximize(window):
    """Asks openbox to maximize a window (_NET_WM_STATE)."""
    X = ctypes.CDLL('libX11.so.6'); X.XOpenDisplay.restype = ctypes.c_void_p; X.XDefaultRootWindow.restype = X.XInternAtom.restype = ctypes.c_ulong
    d = ctypes.c_void_p(X.XOpenDisplay(b':0'))
    if not d: return
    def atom(n): return X.XInternAtom(d, n, 0)
    m = Message(type=33, send_event=1, window=window, message_type=atom(b'_NET_WM_STATE'), format=32)       # 33 = ClientMessage
    m.data[:] = [1, atom(b'_NET_WM_STATE_MAXIMIZED_VERT'), atom(b'_NET_WM_STATE_MAXIMIZED_HORZ'), 2, 0]
    X.XSendEvent(d, ctypes.c_ulong(X.XDefaultRootWindow(d)), 0, ctypes.c_long(1 << 19 | 1 << 20), ctypes.byref(m)); X.XCloseDisplay(d)

class Window:
    def __init__(self, size):
        self.size, self.pictures, self.scripts, self.url, self.n = size, False, False, None, 0
        self.home = RUN / 'home'; self.proc = None; self.lock = threading.Lock()
        self.env = {'PATH': '/usr/bin', 'HOME': str(self.home), 'LANG': 'C.UTF-8', 'DISPLAY': ':0', 'TMPDIR': str(DOWNLOADS), 'XDG_RUNTIME_DIR': str(RUN),
                    'TOR_PROVIDER': 'none', 'TOR_SOCKS_HOST': '127.0.0.1', 'TOR_SOCKS_PORT': str(SOCKS_PORT),     # no tor of its own, no connection assistant
                    'DBUS_SESSION_BUS_ADDRESS': f'unix:path={RUN}/bus', 'GSETTINGS_BACKEND': 'memory', 'NO_AT_BRIDGE': '1', 'GTK_A11Y': 'none', 'MOZ_CRASHREPORTER_DISABLE': '1', 'MOZ_ENABLE_WAYLAND': '0'}
    def screen(self):
        self.home.mkdir()
        w, h = self.size
        self.x = sp.Popen(['Xvnc', ':0', '-geometry', f'{w}x{h}', '-depth', '24', '-dpi', '96', '-rfbport', str(RFB_PORT), '-localhost', '-SecurityTypes', 'None',
                           '-nolisten', 'tcp', '-SendCutText=0', '-AcceptCutText=0', '-SendPrimary=0', '-SetPrimary=0', '-AlwaysShared', '-DisconnectClients=0',
                           '-UseBlacklist=0', '-FrameRate=30', '-IdleTimeout=0', '-s', '0', '-br', '-desktop', 'Tor'], env=self.env, stdin=sp.DEVNULL)
        self.wait(lambda: Path('/tmp/.X11-unix/X0').exists() and self.client_list() is not None, 20, 'the screen did not start')
        bus = RUN / 'bus.xml'; bus.write_text(BUS)
        sp.Popen(['dbus-daemon', '--nofork', '--nopidfile', '--config-file', str(bus)], env=self.env, stdin=sp.DEVNULL)
        self.wait(lambda: (RUN / 'bus').exists(), 10, 'the message bus did not start')
        rc = RUN / 'openbox.xml'; rc.write_text(OPENBOX)
        sp.Popen(['openbox', '--sm-disable', '--config-file', str(rc)], env=self.env, stdin=sp.DEVNULL)
        self.wait(lambda: '_NET_CLIENT_LIST(WINDOW)' in (self.client_list() or ''), 20, 'the window manager did not start')
    def client_list(self):
        r = sp.run(['xprop', '-root', '_NET_CLIENT_LIST'], env=self.env, capture_output=True, text=True)
        return r.stdout if r.returncode == 0 else None
    @staticmethod
    def wait(ok, seconds, why):
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            if ok(): return
            time.sleep(0.05)
        raise RuntimeError(why)
    def windows(self): return [int(x, 16) for x in re.findall(r'0x[0-9a-f]+', self.client_list() or '')]
    def browser(self, *args):
        return ['./firefox', '--allow-remote', '-profile', str(self.profile), *args]
    def start(self):
        """A new browser with a new profile. The address is one argument of its own; there is no shell."""
        self.stop(); self.n += 1
        self.profile = self.home / 'TorBrowser' / 'Data' / 'Browser' / f'profile{self.n}'; self.profile.mkdir(mode=0o700, parents=True)
        (self.profile / 'user.js').write_text(user_js(self.pictures, self.scripts))
        self.proc = sp.Popen(self.browser(*([self.url] if self.url else [])), cwd=BROWSER, env=self.env, stdin=sp.DEVNULL, stdout=sp.DEVNULL, stderr=sp.DEVNULL, start_new_session=True)
        self.wait(self.windows, 60, 'Tor Browser did not start')
        threading.Thread(target=self.fill, args=(self.windows()[0],), daemon=True).start()
    def fill(self, window):
        """Tor Browser always starts smaller than the screen and sets that size a moment after its window is there. When it is
        maximized, its letterboxing keeps the page at one of its common sizes."""
        good = 0
        for _ in range(40):
            r = sp.run(['xprop', '-id', hex(window), '_NET_WM_STATE'], env=self.env, capture_output=True, text=True)
            if r.returncode: return
            if 'MAXIMIZED_VERT' in r.stdout: good += 1
            else: good = 0; maximize(window)
            if good == 10: return
            time.sleep(0.15)
    def stop(self):
        if not self.proc: return
        try: os.killpg(self.proc.pid, signal.SIGKILL)
        except ProcessLookupError: pass
        self.proc.wait(); self.proc = None
        end = time.monotonic() + 5
        while self.windows() and time.monotonic() < end: time.sleep(0.02)
        shutil.rmtree(self.profile, ignore_errors=True)
    def do(self, c):
        op = c.get('op')
        with self.lock:
            if op == 'open':
                if not valid_url(c.get('url')): return {'error': 'bad address'}
                fresh, self.url = self.url is None, c['url']
                # no address yet, or the user closed the last window: a new browser, without an empty first tab
                if fresh or self.proc is None or self.proc.poll() is not None: self.start()
                else: sp.run(self.browser('-new-tab', self.url), cwd=BROWSER, env=self.env, stdin=sp.DEVNULL, stdout=sp.DEVNULL, stderr=sp.DEVNULL, timeout=30)
                return {'ok': True}
            if op == 'start':
                if c.get('url') is not None and not valid_url(c['url']): return {'error': 'bad address'}
                if type(c.get('pictures')) is not bool or type(c.get('scripts')) is not bool: return {'error': 'bad switch'}
                self.pictures, self.scripts, self.url = c['pictures'], c['scripts'], c.get('url'); self.start()
                return {'ok': True}
        return {'error': 'unknown command'}


# ------------------------------------------------------------------ start and commands
def leave_chroot():
    """init.c starts the guest's programs in a chroot, and Linux gives a process in a chroot no user namespaces. The browser's
    own sandbox needs them. So this process gets a mount namespace of its own whose root is the guest's root."""
    os.unshare(os.CLONE_NEWNS)
    libc = ctypes.CDLL(None, use_errno=True)
    def mount(src, dst, flags):
        if libc.mount(src, dst, None, ctypes.c_ulong(flags), None): raise OSError(ctypes.get_errno(), 'mount')
    mount(None, b'/', 1 << 14 | 1 << 18)                    # MS_REC | MS_PRIVATE
    RUN.mkdir(parents=True, exist_ok=True); os.chdir('/'); os.chroot(RUN)
    for _ in range(4): os.chdir('..')                       # the working folder is above the new root: up to the initramfs
    os.chroot('.'); os.chdir('newroot')
    mount(b'.', b'/', 1 << 13)                              # MS_MOVE, as switch_root does
    os.chroot('.'); os.chdir('/')

def serve(size):
    leave_chroot()                        # an error ends this program: without its sandbox the browser is not started
    for d, mode in ((RUN, 0o755), (DOWNLOADS, 0o700)): d.mkdir(parents=True, exist_ok=True); d.chmod(mode)
    sp.run(['mount', '-t', 'tmpfs', '-o', 'size=64m,mode=0700,nosuid,nodev,noexec', 'tmpfs', str(DOWNLOADS)], check=True)
    for d in (RUN, DOWNLOADS): os.chown(d, UID, UID)
    Path('/tmp/.X11-unix').mkdir(mode=0o1777, exist_ok=True); os.chmod('/tmp/.X11-unix', 0o1777)
    os.setgroups([]); os.setresgid(UID, UID, UID); os.setresuid(UID, UID, UID)
    srv = socket.socket(); srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1); srv.bind(('127.0.0.1', SOCKS_PORT)); srv.listen(128)
    threading.Thread(target=socks_serve, args=(srv,), daemon=True).start()
    w = Window(size); w.lock.acquire()          # commands wait until the screen is there
    ctl = socket.socket(socket.AF_UNIX); ctl.bind(str(CTL)); ctl.listen(8)
    failed = []
    def begin():
        try: w.screen()
        except Exception as e: failed.append(str(e)); print('torwin:', e, flush=True)
        finally: w.lock.release()
    threading.Thread(target=begin, daemon=True).start()
    def answer(c):
        with c:
            try:
                r = w.do(json.loads(c.makefile('rb').readline(65536)))
                if failed: r = {'error': failed[0]}
            except Exception as e: r = {'error': str(e)[:200] or e.__class__.__name__}
            try: c.sendall(json.dumps(r).encode() + b'\n')
            except OSError: pass
    while True:
        c, _ = ctl.accept()
        threading.Thread(target=answer, args=(c,), daemon=True).start()

def send(b64):
    s = socket.socket(socket.AF_UNIX); end = time.monotonic() + 10
    while True:
        try: s.connect(str(CTL)); break
        except OSError:
            if time.monotonic() > end: print(json.dumps({'error': 'the Tor window did not start in the VM'})); return
            time.sleep(0.05)
    s.sendall(base64.b64decode(b64, validate=True) + b'\n')
    print(s.makefile('r').readline().strip())

if __name__ == '__main__':
    if len(sys.argv) == 3 and sys.argv[1] == 'serve': serve(tuple(int(x) for x in sys.argv[2].split('x')))
    elif len(sys.argv) == 3 and sys.argv[1] == 'send': send(sys.argv[2])
    else: sys.exit(__doc__)
