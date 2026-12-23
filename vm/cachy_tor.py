#!/usr/bin/env python3
"""cachy-tor: Tor Browser in a throwaway VM; its screen comes out as RFB (VNC) on a private Unix socket.

  cachy-tor check                                          {"ready":true} and exit 0, or {"ready":false,"why":"…"} and exit 1
  cachy-tor run [--pictures] [--scripts] [--size WxH]      commands as JSON lines on stdin, states as JSON lines on stdout

in:   {"open":"http://…"}   {"pictures":true}   {"scripts":false}   {"stop":true}      the end of stdin also stops it
out:  {"state":"starting","text":"…"}  {"state":"ready","socket":"…","width":1280,"height":800}  {"state":"open","url":"…"}
      {"state":"error","text":"…"}  {"state":"ended"}

The VM is a cachy session (network = "tor", tool_profile = "tor-window") whose files are only in memory, below
$XDG_RUNTIME_DIR. It is deleted however this program ends: a helper process waits for that and cleans up after a crash.
"""
import argparse, base64, fcntl, json, os, queue, re, shutil, signal, socket, subprocess as sp, sys, threading, time
from pathlib import Path
from types import SimpleNamespace
from urllib.parse import urlsplit

STORE = Path(os.environ.get('XDG_RUNTIME_DIR', f'/run/user/{os.getuid()}')) / 'cachy-tor'      # in memory, only for this user
os.environ['CACHY_HOME'] = str(STORE / 'sessions')                                             # read when launcher is loaded
sys.path.insert(0, str(Path(__file__).resolve().parent))
from launcher import commands                                              # noqa: E402
from launcher.files import _load                                           # noqa: E402
from launcher.manifest import image_path, trusted                          # noqa: E402
from launcher.session import Session                                       # noqa: E402
from launcher.settings import KERNEL, RUNTIME, TOP, CachyError             # noqa: E402

BASE = 'base-tor-16.0.4'
NAME_RE = re.compile(r'torwin-[0-9a-f]{8}')          # only names of this form are ever cleaned up
MEMORY_MB, OVERHEAD_MB, SPARE_MB = 2048, 150, 1536
RFB_PORT = 5900
SIZE_MIN, SIZE_MAX, SIZE = (640, 480), (2560, 1600), (1280, 800)
URL_MAX, LINE_MAX = 2048, 16384


# ------------------------------------------------------------------ checks (unit-tested)
def parse_size(s):
    m = re.fullmatch(r'(\d{3,4})x(\d{3,4})', s)
    if not m: raise argparse.ArgumentTypeError('use WIDTHxHEIGHT, like 1280x800')
    return tuple(max(lo, min(hi, int(v))) // 2 * 2 for v, lo, hi in zip(m.groups(), SIZE_MIN, SIZE_MAX))

def check_url(u):
    """The address if it may be opened, else CachyError with a sentence for the user."""
    if not isinstance(u, str) or not u: raise CachyError('That is not an address.')
    if len(u.encode('utf-8', 'surrogatepass')) > URL_MAX: raise CachyError('That address is too long (more than 2048 bytes).')
    if not re.fullmatch(r'[\x21-\x7e]+', u) or '\\' in u: raise CachyError('That address has characters that are not allowed.')
    try:
        p = urlsplit(u); port = p.port
    except ValueError: raise CachyError('That is not a valid address.')
    if p.scheme not in ('http', 'https') or not u.lower().startswith(p.scheme + '://'): raise CachyError('Only http and https addresses can be opened.')
    if '@' in p.netloc: raise CachyError('Addresses with a user name are not opened.')
    if port not in (None, 80, 443): raise CachyError('Only the ports 80 and 443 can be opened.')
    N = _load('netproxy', TOP / 'net' / 'netproxy.py')
    try: N.check_target(p.hostname or '', port or 443, tor=True)
    except N.Refused: raise CachyError('That address is local or not valid, so it is not opened.')
    return u

def mem_available_mb(text=None):
    return int(re.search(r'^MemAvailable:\s+(\d+)', text or Path('/proc/meminfo').read_text(), re.M).group(1)) // 1024

def memory_problem(available_mb):
    need = MEMORY_MB + OVERHEAD_MB + SPARE_MB
    if available_mb >= need: return None
    return f'Not enough free memory for the Tor window: {available_mb / 1024:.1f} GB is free and it needs {need / 1024:.1f} GB. Close something and try again.'

def tor_answers():
    """Only whether a SOCKS5 server with login is there. That it really is Tor is checked at every start, before the VM boots."""
    N = _load('netproxy', TOP / 'net' / 'netproxy.py')
    try:
        with socket.create_connection(N.parse_upstream(N.TOR_UPSTREAM), 3) as s:
            s.settimeout(3); s.sendall(b'\x05\x01\x02'); return N._recvn(s, 2) == b'\x05\x02'
    except (OSError, N.UpstreamError, N.NetError): return False

def problem():
    """Why the Tor window cannot start on this machine, or None. Quick: the image's sha256 is checked at every start."""
    if not os.access('/dev/kvm', os.R_OK | os.W_OK): return 'Virtual machines are not available here (/dev/kvm).'
    if not shutil.which('qemu-system-x86_64') or not KERNEL.exists(): return 'QEMU or its kernel is missing.'
    try: rec = trusted().get(BASE)
    except (OSError, ValueError): rec = None
    if not rec: return 'The Tor Browser image is not in the list of trusted images. Build it with vm/images/build_tor_image.py.'
    try: size = image_path(BASE).stat().st_size
    except (OSError, CachyError): return 'The Tor Browser image is missing. Is the shared drive mounted?'
    if size != rec.get('bytes'): return 'The Tor Browser image has changed since it was built. Build it again.'
    if not tor_answers(): return 'The Tor service is not running. Start it with: sudo systemctl start tor'
    return None


# ------------------------------------------------------------------ clean-up
def owner(argv):
    """The session a process of cachy belongs to, if its name is one of ours, else None."""
    if '_supervise' in argv:
        i = argv.index('_supervise'); name = argv[i + 1] if i + 1 < len(argv) else ''
        if not any(Path(a).name == 'cachy.py' for a in argv[:i]): return None
    elif any(Path(a).name == 'qemu-system-x86_64' for a in argv):
        name = next((w[len('cachy.name='):] for i, a in enumerate(argv[:-1]) if a == '-append' for w in argv[i + 1].split() if w.startswith('cachy.name=')), '')
    else: return None
    return name if NAME_RE.fullmatch(name) else None

def processes():
    out = []
    for p in Path('/proc').iterdir():
        if not p.name.isdigit(): continue
        try:
            if p.stat().st_uid != os.getuid(): continue
            argv = (p / 'cmdline').read_bytes().decode('utf-8', 'replace').split('\0')
        except OSError: continue
        name = owner(argv)
        if name: out.append((name, int(p.name), '_supervise' in argv))
    return out

def clean(name):
    """Ends the session's processes (the supervisor first, so it starts nothing new) and deletes its files."""
    if not NAME_RE.fullmatch(name): raise ValueError(name)
    end = time.monotonic() + 15
    while time.monotonic() < end:
        mine = [(not sup, pid) for n, pid, sup in processes() if n == name]
        if not mine: break
        for _, pid in sorted(mine):
            try: os.kill(pid, signal.SIGKILL)
            except ProcessLookupError: pass
        time.sleep(0.05)
    sessions = Path(os.environ['CACHY_HOME'])
    for d in (sessions / name, sessions / f'.{name}.creating', RUNTIME / name): shutil.rmtree(d, ignore_errors=True)

def clean_leftovers():
    """After a crash. Called while holding the lock, so no session of ours can be in use."""
    names = {n for n, _, _ in processes()}
    for d in (Path(os.environ['CACHY_HOME']), RUNTIME):
        if d.is_dir(): names |= {m.group() for p in d.iterdir() if (m := NAME_RE.search(p.name)) and p.name in (m.group(), f'.{m.group()}.creating')}
    for n in names: clean(n)
    return names

def reap(name):
    """Helper process: waits until the main program is gone (its end of the pipe closes), then cleans up."""
    for s in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP): signal.signal(s, signal.SIG_IGN)
    while os.read(0, 64): pass
    clean(name)


# ------------------------------------------------------------------ run
class Run:
    def __init__(self, a, out):
        self.pictures, self.scripts, self.size, self.out = a.pictures, a.scripts, a.size, out
        self.name = 'torwin-' + os.urandom(4).hex(); self.sess = Session(self.name)
        self.q, self.wake = queue.SimpleQueue(), threading.Event(); self.up = self.failed = False
        self.url, self.opened = None, 0             # what is wanted, with pictures and scripts
        self.shown = (None, None, None, 0)          # what the browser has: pictures, scripts, address, number of addresses opened
    def say(self, state, **kw):
        try: self.out.write(json.dumps(dict(state=state, **kw)) + '\n'); self.out.flush()
        except (OSError, ValueError): self.q.put(('stop', None))
    def lock(self):
        STORE.mkdir(mode=0o700, parents=True, exist_ok=True); STORE.chmod(0o700)
        self.lockf = open(STORE / 'lock', 'a'); end = time.monotonic() + 10       # a window that is just closing needs a moment
        while True:
            try: fcntl.flock(self.lockf, fcntl.LOCK_EX | fcntl.LOCK_NB); return
            except BlockingIOError:
                if time.monotonic() > end: raise CachyError('A Tor window is already open. Close it first.')
                time.sleep(0.1)
    def manifest(self):
        w, h = self.size
        return (f'name = "{self.name}"\nbase = "{BASE}"\ncpus = 2\nmemory = "{MEMORY_MB}M"\nstorage = "64M"\nos_overlay = "768M"\nmodel = false\nnetwork = "tor"\n'
                f'serve = {RFB_PORT}\ntool_profile = "tor-window"\n'
                f'setup = ["python3 -I -B /cachy/torwin.py serve {w}x{h} > /tmp/torwin.log 2>&1 &"]\n')
    def tell(self, **c):
        """One command to the guest. It travels as base64, so nothing of an address is ever read by a shell."""
        b = base64.b64encode(json.dumps(c).encode()).decode()
        r = self.sess.request('exec', timeout=150, cmd=f'python3 -I -B /cachy/torwin.py send {b}', run_timeout=120)
        try: v = json.loads(r['output'])
        except ValueError: v = {}
        if r['rc'] or not isinstance(v, dict) or v.get('ok') is not True: raise CachyError('Tor Browser did not answer in its VM.')
    def boot(self):
        """In a thread, so that a stop works at once, whatever the VM is doing."""
        try:
            m = STORE / f'{self.name}.toml'; m.write_text(self.manifest())
            try: commands.cmd_create(SimpleNamespace(manifest=str(m), name=None))
            finally: m.unlink()
            for attempt in range(3):
                try: commands.start(self.sess); break
                except CachyError as e:                    # one slow circuit fails the launcher's check of Tor; ask again, and never start without it
                    if 'needs the tor service' not in str(e) or attempt == 2: raise
                    time.sleep(1)
            self.say('starting', text='Starting Tor Browser')
            self.show()
            sock = self.sess.run / 'svc.sock'
            if not sock.is_socket(): raise CachyError('The screen of the VM is not there.')
            self.up = True; self.say('ready', socket=str(sock), width=self.size[0], height=self.size[1])
            if self.shown[2]: self.say('open', url=self.shown[2])
            self.work()
        except Exception as e: self.q.put(('failed', self.reason(e)))
    @staticmethod
    def reason(e):
        s = str(e)
        if 'needs the tor service' in s: return 'Tor is not working right now, so the Tor window was not started. Check your connection and the Tor service.'
        if 'does not match its trusted record' in s: return 'The Tor Browser image has changed since it was built, so it was not started. Build it again.'
        print('error:', repr(e), file=sys.stderr, flush=True)
        return s.split('\n')[0][:300] if isinstance(e, CachyError) else 'The Tor window did not start.'
    def read_commands(self):
        f = sys.stdin.buffer
        while line := f.readline(LINE_MAX):
            if not line.endswith(b'\n') and len(line) == LINE_MAX: break                 # not a line of the protocol: stop
            if not line.strip(): continue
            try: c = json.loads(line)
            except ValueError: c = None
            self.q.put(('command', c))
        self.q.put(('stop', None))
    def command(self, c):
        """Returns True to stop."""
        if not isinstance(c, dict) or len(c) != 1: self.say('error', text='The Tor window got a command it does not know.'); return False
        (k, v), = c.items()
        if k == 'stop': return True
        if k == 'open':
            try: self.url = check_url(v)
            except CachyError as e: self.say('error', text=str(e)); return False
            self.opened += 1; self.wake.set()
        elif k in ('pictures', 'scripts') and type(v) is bool:
            setattr(self, k, v); self.wake.set()
        else: self.say('error', text='The Tor window got a command it does not know.')
        return False
    def show(self):
        """Brings the browser to what is wanted now. Another switch needs a new browser (Tor Browser reads its security level
        only at the start); another address only a new tab. Several quick changes become one."""
        want = (self.pictures, self.scripts, self.url, self.opened)
        if self.shown[:2] != want[:2]: self.tell(op='start', url=want[2], pictures=want[0], scripts=want[1])
        elif self.shown[3] != want[3]: self.tell(op='open', url=want[2])
        else: return False
        self.shown = want; return True
    def work(self):
        while True:
            self.wake.wait(); self.wake.clear()
            try:
                if self.show(): self.say('open', url=self.shown[2] or '')
            except (CachyError, OSError) as e:
                self.shown = (*self.shown[:3], self.opened)              # do not try the same thing for ever
                self.say('error', text=str(e) if isinstance(e, CachyError) else 'The Tor VM does not answer.')
    def loop(self):
        while True:
            try: what, v = self.q.get(timeout=1)
            except queue.Empty:
                if self.up and not self.sess.running(): self.say('error', text='The Tor VM stopped by itself.'); return
                continue
            if what == 'stop': return
            if what == 'failed': self.say('error', text=v); self.failed = True; return
            if what == 'command' and self.command(v): return
    def main(self):
        for s in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP): signal.signal(s, lambda *_: self.q.put(('stop', None)))
        reaper = None
        try:
            self.say('starting', text='Starting the Tor VM')
            why = problem()
            if why: raise CachyError(why)
            self.lock(); clean_leftovers(); os.truncate(STORE / 'log', 0)          # the log of the last run
            why = memory_problem(mem_available_mb())
            if why: raise CachyError(why)
            reaper = sp.Popen([sys.executable, '-I', '-B', str(Path(__file__).resolve()), '_reap', self.name], stdin=sp.PIPE, stdout=sp.DEVNULL, stderr=sp.DEVNULL,
                              start_new_session=True, pass_fds=[self.lockf.fileno()])
            threading.Thread(target=self.read_commands, daemon=True).start()
            threading.Thread(target=self.boot, daemon=True).start()
            self.loop()
        except CachyError as e: self.say('error', text=str(e)); self.failed = True
        finally:
            if reaper: clean(self.name); reaper.stdin.close(); reaper.wait(20)
            self.say('ended')
        return 1 if self.failed else 0

def main(argv=None):
    p = argparse.ArgumentParser(prog='cachy-tor', description=__doc__.split('\n')[0])
    sub = p.add_subparsers(dest='cmd', required=True)
    sub.add_parser('check', help='can the Tor window start here?')
    x = sub.add_parser('run', help='start it; commands on stdin'); x.add_argument('--pictures', action='store_true'); x.add_argument('--scripts', action='store_true')
    x.add_argument('--size', type=parse_size, default=SIZE)
    x = sub.add_parser('_reap'); x.add_argument('name')
    a = p.parse_args(argv)
    if a.cmd == 'check':
        why = problem(); print(json.dumps({'ready': False, 'why': why} if why else {'ready': True})); return 1 if why else 0
    if a.cmd == '_reap': reap(a.name); return 0
    os.umask(0o077); STORE.mkdir(mode=0o700, parents=True, exist_ok=True)
    out = os.fdopen(os.dup(1), 'w')                         # stdout is only for the protocol: everything else goes to the log
    log = os.open(STORE / 'log', os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o600); os.dup2(log, 1); os.dup2(log, 2); os.close(log)
    return Run(a, out).main()

if __name__ == '__main__':
    r = main()
    sys.stdout.flush(); os._exit(r)                         # a thread may still wait for a VM that is gone
