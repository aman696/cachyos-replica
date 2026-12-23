#!/usr/bin/env python3
"""Live test of bin/cachy-tor (vm/cachy_tor.py): needs KVM, the image base-tor-* and the Tor service. Not part of `make test`.
Usage: nice -n 10 scripts/test-tor-window.py [FOLDER]     FOLDER gets the screenshots (PNG with ImageMagick, else PPM)

It opens only https://check.torproject.org and the Tor Project's own onion site, and drives the screen like kestrel gui does."""
import json, os, re, shutil, signal, subprocess as sp, sys, tempfile, threading, time
from pathlib import Path

TOP = Path(__file__).resolve().parent.parent
RUN = Path(os.environ.get('XDG_RUNTIME_DIR', f'/run/user/{os.getuid()}'))
os.environ['CACHY_HOME'] = str(RUN / 'cachy-tor' / 'sessions')
sys.path[:0] = [str(TOP / 'vm'), str(TOP / 'vm' / 'torwin')]
import rfb                                      # noqa: E402
from launcher.session import Session            # noqa: E402
from cachy_tor import processes                 # noqa: E402

CHECK = 'https://check.torproject.org/'
ONION = 'http://2gzyxa5ihm7nsggfxnu52rck2vv4rvmdlkiu3zzui5du4xyclen53wid.onion/'
GREEN, LIME = 0x0400, 0x6646                    # RGB565 of "Congratulations…" (0,128,0) and of the onion picture (98,202,49)
shots = Path(sys.argv[1] if len(sys.argv) > 1 else tempfile.mkdtemp(prefix='tor-window-')); shots.mkdir(parents=True, exist_ok=True)
bad = 0
def check(name, ok, detail=''):
    global bad; bad += not ok
    print(('PASS ' if ok else 'FAIL ') + name + (f'  [{detail}]' if detail else ''), flush=True)

class Tor:
    def __init__(self, *args):
        self.t0 = time.monotonic(); self.events, self.cv = [], threading.Condition()
        self.p = sp.Popen([str(TOP / 'bin' / 'cachy-tor'), 'run', *args], stdin=sp.PIPE, stdout=sp.PIPE, text=True, bufsize=1)
        threading.Thread(target=self._read, daemon=True).start()
    def _read(self):
        for line in self.p.stdout:
            with self.cv: self.events.append(dict(json.loads(line), at=time.monotonic() - self.t0)); self.cv.notify_all()
    def tell(self, **c): self.p.stdin.write(json.dumps(c) + '\n')
    def wait(self, state, n=1, seconds=150):
        def there(): return [e for e in self.events if e['state'] == state]
        with self.cv:
            self.cv.wait_for(lambda: len(there()) >= n or any(e['state'] == 'ended' for e in self.events), seconds)
            if len(there()) < n: raise SystemExit(f'FAIL waiting for {state}: {self.events}')
            return there()[n - 1]
    def open(self): r = self.wait('ready'); self.name = Path(r['socket']).parent.name; self.c = rfb.Client(r['socket']); self.c.request(False); return self.c
    def guest(self, cmd): return Session(self.name).request('exec', timeout=60, cmd=cmd, run_timeout=30)['output']
    def until(self, ok, seconds=90):
        """Follows the screen until ok(), and returns the seconds since the start of the program, or None."""
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            self.c.watch(0.3)
            if ok(): return time.monotonic() - self.t0
        return None
    def count(self, colour, near=0):
        px = memoryview(self.c.fb).cast('H'); n = 0
        for v in px: n += v == colour if not near else abs((v >> 11) - (colour >> 11)) <= near and abs((v >> 5 & 63) - (colour >> 5 & 63)) <= 2 * near and abs((v & 31) - (colour & 31)) <= near
        return n
    def shot(self, name):
        p = shots / f'{name}.ppm'; self.c.ppm(p)
        if shutil.which('magick'): sp.run(['magick', str(p), str(p.with_suffix('.png'))], check=True); p.unlink()

def left(name):
    """What is left of a session: processes, systemd units and files."""
    units = sp.run(['systemctl', '--user', 'list-units', '--all', '--plain', '--no-legend', f'cachy-{name}*'], capture_output=True, text=True).stdout.split('\n')[0]
    return [p for p in processes() if p[0] == name] + [units] * bool(units) + [str(p) for d in ('cachy', 'cachy-tor', 'cachy-tor/sessions') for p in (RUN / d).glob(f'*{name}*')]

def gone(name, seconds=10):
    end = time.monotonic() + seconds
    while left(name) and time.monotonic() < end: time.sleep(0.1)
    return left(name)

def memory(pid):
    return int(re.search(r'^Pss:\s+(\d+)', Path(f'/proc/{pid}/smaps_rollup').read_text(), re.M).group(1)) / 1024

# ------------------------------------------------------------------ one long session
r = sp.run([str(TOP / 'bin' / 'cachy-tor'), 'check'], capture_output=True, text=True); check('cachy-tor check', r.returncode == 0, r.stdout.strip())
if r.returncode: sys.exit(1)
t = Tor(); t.tell(open=CHECK); c = t.open()
check('RFB: security type None, name', 1 in c.security, f'security {c.security}, {c.w}x{c.h}, name {c.name!r}, native pixel format {c.native.hex()}')
at = t.until(lambda: t.count(GREEN) > 500)
check('the page says that it uses Tor', at is not None, f'ready after {t.wait("ready")["at"]:.1f} s, page after {at or 0:.1f} s')
c.watch(5, 1.5); t.shot('1-check-defaults')
check('pictures are off', t.count(LIME, 1) < 100, f'{t.count(LIME, 1)} pixels of the onion picture')
two = sp.run([str(TOP / 'bin' / 'cachy-tor'), 'run'], stdin=sp.DEVNULL, capture_output=True, text=True).stdout
check('a second window is refused', 'already open' in two and '"ended"' in two)
check('no network card in the guest', t.guest('ls /sys/class/net').split() == ['lo'])
check('the browser runs as the user, sandboxed', re.findall(r'(\d+) (\d)', t.guest(
    'for p in $(pgrep -f isForBrowser 2>/dev/null || grep -l isForBrowser /proc/[0-9]*/cmdline | cut -d/ -f3); do awk \'/^Uid/{u=$2} /^Seccomp:/{print u, $2}\' /proc/$p/status; done'))[:1] == [('1000', '2')])

a = time.monotonic(); t.tell(pictures=True); t.wait('open', 2); b = time.monotonic(); at = t.until(lambda: t.count(LIME, 1) > 500)
check('pictures on', at is not None, f'browser back after {b - a:.1f} s, picture after {time.monotonic() - a:.1f} s'); c.watch(5, 1.5); t.shot('2-check-pictures')
a = time.monotonic(); t.tell(scripts=True); t.wait('open', 3); at = t.until(lambda: t.count(LIME, 1) > 500); c.watch(5, 1.5); t.shot('3-check-pictures-scripts')
check('scripts on (look at the picture: no "JavaScript is disabled")', at is not None, f'{time.monotonic() - a:.1f} s')

a = time.monotonic(); t.tell(open=ONION); t.wait('open', 4); c.watch(45, 4); t.shot('4-onion')
check('the onion site opens in a new tab', t.count(GREEN) < 100, f'quiet after {time.monotonic() - a:.1f} s')
before = bytes(c.fb); c.wheel(640, 500, n=5); c.watch(4, 1); t.shot('5-onion-scrolled'); check('the wheel scrolls', bytes(c.fb) != before)

def type_slowly(text):                          # the browser needs a moment to move the focus; keys that come at once go to the page
    c.watch(0.4)
    for ch in text: c.press(ch); time.sleep(0.03)
c.press('Control', 'l'); type_slowly('check.torproject.org'); c.watch(2, 0.7); t.shot('6-typed'); c.press('Return')
check('an address typed in the address bar opens', t.until(lambda: t.count(GREEN) > 500) is not None); c.watch(3, 1); t.shot('7-typed-opened')
c.cut_text('CLIPBOARD-FROM-THE-LAPTOP'); time.sleep(0.5); c.press('Control', 't'); c.watch(3, 1); before = bytes(c.fb)
c.press('Control', 'v'); c.watch(2, 0.7); t.shot('8-pasted'); check('nothing comes in from the clipboard', sum(x != y for x, y in zip(before, c.fb)) < 400)
c.type('secret'); c.press('Control', 'a'); c.press('Control', 'c'); c.watch(2, 0.7); check('nothing goes out to the clipboard', c.cut_texts == 0)
c.set_size(1000, 700); c.watch(4, 1); check('another screen size', (c.w, c.h, c.set_size_result) == (1000, 700, 0), f'{c.w}x{c.h}, result {c.set_size_result}'); t.shot('9-size')
c.set_size(1280, 800); c.watch(4, 1)

qemu = next(int(p.name) for p in Path('/proc').iterdir() if p.name.isdigit() and b'cachy.name=' + t.name.encode() in (p / 'cmdline').read_bytes() and b'-append' in (p / 'cmdline').read_bytes())
helpers = [int(p) for p in sp.run(['pgrep', '-f', f'cachy_tor.py run|{t.name}'], capture_output=True, text=True).stdout.split() if int(p) != qemu]
print(f'INFO RAM: QEMU {memory(qemu):.0f} MiB, the {len(helpers)} helper processes {sum(memory(p) for p in helpers):.0f} MiB')

# scrolling: without decoding, so that the speed is that of the VM and the channel and not of this client
t.tell(open=ONION); t.wait('open', 5); c.watch(30, 4); c.close(); time.sleep(1)
# as kestrel gui: a new connection each time the panel is shown again, sometimes before the old one has ended
sock = t.wait('ready')['socket']; kestrel = (rfb.RAW, rfb.COPYRECT, rfb.DESKTOP_SIZE)
old = rfb.Client(sock, encodings=kestrel); old.request(False); old.watch(1); frames = []
for i in range(5):
    new = rfb.Client(sock, encodings=kestrel); new.request(False); new.watch(1); frames.append(len(set(new.fb)) > 8); old.close(); old = new
old.close(); time.sleep(1); check('new connections, also while the old one is open', all(frames) and Session(t.name).running() and t.p.poll() is None)
for name, enc in (('ZRLE + copyrect', (rfb.COPYRECT, rfb.ZRLE)), ('raw + copyrect', (rfb.COPYRECT, rfb.RAW))):
    c = rfb.Client(t.wait('ready')['socket'], encodings=enc, decode=False); c.watch(2, 1); c.request(); n, b, a = c.updates, c.bytes, time.monotonic(); step = 0
    while (now := time.monotonic()) - a < 10:
        if now - a > step * 0.05: c.wheel(640, 500, down=step // 60 % 2 == 0); step += 1
        if rfb.select.select([c.s], [], [], 0.01)[0] or c.buf:
            if c.message(): c.request()
    s = time.monotonic() - a; print(f'INFO scrolling, {name}: {(c.updates - n) / s:.1f} frames/s, {(c.bytes - b) / s / 2**20:.2f} MiB/s, {(c.bytes - b) / max(1, c.updates - n) / 1024:.0f} KiB each; rectangles {c.rects}')
    c.close()
log = (RUN / 'cachy-tor' / 'log').read_text() + ''.join(p.read_text(errors='replace') for p in (RUN / 'cachy' / t.name).glob('*.log'))
check('no address in any log', 'torproject.org/' not in log and '2gzyxa5' not in log)
a = time.monotonic(); t.tell(stop=True); t.wait('ended'); rc = t.p.wait(20); check('stop leaves nothing', not left(t.name) and rc == 0, f'{time.monotonic() - a:.1f} s, {left(t.name)}')

# ------------------------------------------------------------------ the first address only after "ready", as kestrel gui does it
t = Tor(); c = t.open(); a = time.monotonic(); t.tell(pictures=True); t.tell(open=CHECK); at = t.until(lambda: t.count(LIME, 1) > 500)
check('switch and address after ready', at is not None, f'ready after {t.wait("ready")["at"]:.1f} s, page {time.monotonic() - a:.1f} s after the click'); t.shot('10-after-ready')
a = time.monotonic(); t.p.stdin.close(); t.p.wait(30); check('ends when stdin closes', not left(t.name), f'{time.monotonic() - a:.1f} s')

# ------------------------------------------------------------------ all other ways to end
for how in ('SIGTERM', 'stdin closed', 'stop while starting', 'SIGKILL', 'SIGKILL of everything of ours'):
    t = Tor()
    if how == 'stop while starting':
        t.wait('starting'); time.sleep(1.5); names = [p[0] for p in processes()]; t.tell(stop=True); t.wait('ended'); t.p.wait(20); check(how, not any(left(n) for n in names), str(names)); continue
    t.name = Path(t.wait('ready')['socket']).parent.name
    if how == 'SIGTERM': t.p.send_signal(signal.SIGTERM)
    elif how == 'stdin closed': t.p.stdin.close()
    else:
        if 'everything' in how: sp.run(['pkill', '-KILL', '-f', f'_reap {t.name}'])
        t.p.kill()
    if 'everything' in how:
        time.sleep(1); check('  (then the VM is still there)', bool(left(t.name))); t2 = Tor(); t2.wait('ready'); check(how + ': the next start cleans up', not left(t.name)); t2.tell(stop=True); t2.wait('ended'); t2.p.wait(20)
    else: check(how, not gone(t.name), str(left(t.name)))
print('TOR WINDOW:', 'FAIL' if bad else 'PASS', '| screenshots in', shots); sys.exit(bool(bad))
