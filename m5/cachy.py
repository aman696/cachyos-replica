#!/usr/bin/env python3
"""cachy: disposable CachyOS KVM sessions for agents.
OS changes vanish at every stop; the workspace disk, explicitly imported files and conversation history persist.
No shared folders, no network card, no GPU. Model access (optional) only through the restricted relay to a verified offline engine.
network = "internet" (opt-in) gives an HTTP(S) proxy whose only exit is a host filter that dials through Cloudflare WARP
(network = "tor": through the local Tor service instead, .onion allowed, own circuits per session):
public sites on ports 80/443 only, never the LAN or the host, no connection at all unless WARP is verified (net/netproxy.py).

  cachy create MANIFEST.toml        cachy start NAME [--attach]     cachy stop NAME [--force]
  cachy resume NAME                 cachy shell NAME                cachy exec NAME -- CMD...
  cachy checkpoint NAME [-m LABEL]  cachy rollback NAME ID [--history]
  cachy import NAME PATH... [--to DIR]   cachy export NAME PATH... --out DIR [--force]
  cachy list    cachy status NAME [--measure SECONDS]    cachy history NAME [--transcript]    cachy destroy NAME [--yes]
"""
import argparse, base64, hashlib, importlib.util, json, os, re, secrets, select, shlex, shutil, signal, socket, stat, subprocess as sp
import sys, termios, threading, time, tomllib, tty
from pathlib import Path

VERSION = '1.0.0'
HERE = Path(__file__).resolve().parent
TOP = HERE.parent
HOME = Path(os.environ.get('CACHY_HOME', '/mnt/shared/AI/vm/cachy-sessions'))
VM_ROOT = Path(os.environ.get('CACHY_IMAGES', '/mnt/shared/AI/vm/cachy-m3'))
TRUST = Path(os.environ.get('CACHY_TRUST', Path.home() / 'cachyos-replica' / 'trust' / 'base-images.json'))   # btrfs /home, read-only
RUNTIME = Path(os.environ.get('XDG_RUNTIME_DIR', f'/run/user/{os.getuid()}')) / 'cachy'
CACHE = Path(os.environ.get('XDG_CACHE_HOME', Path.home() / '.cache')) / 'cachy'
KERNEL = Path('/boot/vmlinuz-linux-cachyos')
NAME_RE = re.compile(r'[a-z0-9][a-z0-9-]{0,23}')
FILE_NAME = re.compile(r'[A-Za-z0-9._+@-]+(/[A-Za-z0-9._+@-]+)*')
IMPORT_MAX_FILE, IMPORT_MAX_TOTAL, IMPORT_MAX_COUNT = 64 * 2**20, 128 * 2**20, 2000
EXPORT_MAX_FILE, EXPORT_MAX_TOTAL = 64 * 2**20, 256 * 2**20
HISTORY_MAX = 32 * 2**20
CONSOLE_LOG_CAP = 4 * 2**20
SENSITIVE = [re.compile(p, re.I) for p in (r'/\.ssh(/|$)', r'/\.gnupg(/|$)', r'/\.pi/agent/auth\.json$', r'/\.config/gh(/|$)', r'/\.aws(/|$)',
             r'/\.netrc$', r'/\.git-credentials$', r'/\.mozilla(/|$)', r'/\.zen(/|$)', r'/\.local/share/keyrings(/|$)', r'/\.password-store(/|$)',
             r'/\.claude(/|$)', r'/\.codex(/|$)', r'/\.docker/config\.json$', r'/\.kube(/|$)', r'(^|/)\.env(\..*)?$', r'\.(pem|key|p12|pfx|kdbx)$',
             r'(^|/)id_(rsa|ed25519|ecdsa|dsa)(\.pub)?$', r'^/etc/(shadow|gshadow|sudoers)', r'^/(proc|sys|dev|run)(/|$)')]

class CachyError(Exception): pass

PROXY_VARS = {'http_proxy', 'https_proxy', 'all_proxy', 'no_proxy', 'ftp_proxy'}

def _load(name, path):
    s = importlib.util.spec_from_file_location(name, path); m = importlib.util.module_from_spec(s); s.loader.exec_module(m); return m

def size_bytes(v, what):
    m = re.fullmatch(r'(\d{1,6})([KMG])', str(v))
    if not m: raise CachyError(f'{what}: use a size like 512M or 4G, got {v!r}')
    return int(m.group(1)) * {'K': 2**10, 'M': 2**20, 'G': 2**30}[m.group(2)]

def human(n):
    for u in ('B', 'KiB', 'MiB', 'GiB'):
        if abs(n) < 1024 or u == 'GiB': return f'{n:.0f} {u}' if u == 'B' else f'{n:.1f} {u}'
        n /= 1024

def allocated(p):
    try: return os.lstat(p).st_blocks * 512
    except OSError: return 0

def tree_allocated(p):
    total = 0
    for root, dirs, files in os.walk(p):
        total += sum(allocated(os.path.join(root, f)) for f in files)
    return total

def sha256_file(p):
    h = hashlib.sha256()
    with open(p, 'rb') as f:
        for c in iter(lambda: f.read(4 << 20), b''): h.update(c)
    return h.hexdigest()

def atomic_write(p, data):
    p = Path(p); tmp = p.with_name(p.name + f'.tmp{os.getpid()}')
    with open(tmp, 'wb') as f: f.write(data if isinstance(data, bytes) else data.encode()); f.flush(); os.fsync(f.fileno())
    os.replace(tmp, p)

# ---------------------------------------------------------------- manifest
MANIFEST_KEYS = {'name', 'base', 'disks', 'layers', 'cpus', 'memory', 'storage', 'os_overlay', 'model', 'tool_profile', 'network', 'serve', 'services', 'import', 'env', 'setup'}
LAYERS_TRUST = Path(os.environ.get('CACHY_LAYERS_TRUST', Path.home() / 'cachyos-replica' / 'trust' / 'layers.json'))
LAYER_REF_RE = re.compile(r'[a-z0-9][a-z0-9-]{0,23}@[0-9a-f]{16,64}')
NETWORK_MODES = ('none', 'internet', 'tor')
TOOL_PROFILE_MODES = ('pi', 'scout')
MOZILLA_TRUST = Path('/usr/share/ca-certificates/trust-source/mozilla.trust.p11-kit')   # ca-certificates-mozilla

def trusted():
    return json.loads(TRUST.read_text())

def image_path(rec):
    d = VM_ROOT / rec
    imgs = sorted(d.glob('*.img'))
    if len(imgs) != 1: raise CachyError(f'trusted image {rec}: expected one .img in {d}')
    return imgs[0]

def load_manifest(path, name_override=None):
    try: m = tomllib.loads(Path(path).read_text())
    except (OSError, tomllib.TOMLDecodeError) as e: raise CachyError(f'manifest: {e}')
    extra = set(m) - MANIFEST_KEYS
    if extra: raise CachyError(f'manifest: unknown key(s) {sorted(extra)}')
    if name_override: m['name'] = name_override
    out = {}
    out['name'] = m.get('name')
    if not isinstance(out['name'], str) or not NAME_RE.fullmatch(out['name']): raise CachyError('manifest: name must match [a-z0-9][a-z0-9-]{0,23}')
    t = trusted()
    out['base'] = m.get('base')
    if out['base'] not in t or not out['base'].startswith('base-'): raise CachyError(f'manifest: base must be a trusted base image ({", ".join(k for k in t if k.startswith("base-"))})')
    out['disks'] = m.get('disks', [])
    if not isinstance(out['disks'], list) or len(out['disks']) > 4 or any(d not in t or d.startswith('base-') or len(d) > 17 for d in out['disks']):
        raise CachyError('manifest: disks must be a list of up to 4 trusted non-base images')
    out['layers'] = m.get('layers', [])
    if not isinstance(out['layers'], list) or len(out['layers']) > 8 or any(not isinstance(x, str) or not LAYER_REF_RE.fullmatch(x) for x in out['layers']):
        raise CachyError('manifest: layers must be a list of up to 8 "<name>@<hex>" references')
    if out['layers']:
        lt = json.loads(LAYERS_TRUST.read_text()) if LAYERS_TRUST.is_file() else {}
        missing = [x for x in out['layers'] if x not in lt]
        if missing:
            raise CachyError(f'manifest: untrusted layer(s): {missing}')
    ncpu = os.cpu_count() or 1
    out['cpus'] = m.get('cpus', 2)
    if not isinstance(out['cpus'], int) or isinstance(out['cpus'], bool) or not 1 <= out['cpus'] <= max(1, ncpu - 1):
        raise CachyError(f'manifest: cpus must be 1..{max(1, ncpu - 1)} (one host core stays free)')
    memtotal = int(re.search(r'MemTotal:\s+(\d+)', Path('/proc/meminfo').read_text()).group(1)) * 1024
    out['memory'] = m.get('memory', '1536M'); mb = size_bytes(out['memory'], 'memory')
    if not 256 * 2**20 <= mb <= memtotal // 2: raise CachyError(f'manifest: memory must be 256M..{memtotal // 2 // 2**20}M (half of host RAM)')
    out['storage'] = m.get('storage', '2G'); sb = size_bytes(out['storage'], 'storage')
    if not 64 * 2**20 <= sb <= 64 * 2**30: raise CachyError('manifest: storage must be 64M..64G')
    out['os_overlay'] = m.get('os_overlay', '1024M'); ob = size_bytes(out['os_overlay'], 'os_overlay')
    if not 64 * 2**20 <= ob <= 4 * 2**30: raise CachyError('manifest: os_overlay must be 64M..4G')
    out['model'] = m.get('model', False)
    if not isinstance(out['model'], bool): raise CachyError('manifest: model must be true or false')
    out['tool_profile'] = m.get('tool_profile', 'pi')
    if out['tool_profile'] not in TOOL_PROFILE_MODES: raise CachyError('manifest: tool_profile must be "pi" or "scout"')
    if out['model'] and out['tool_profile'] == 'pi' and not any(d.startswith('pi-') for d in out['disks']): raise CachyError('manifest: model = true needs a pi-* disk')
    out['network'] = m.get('network', 'none')
    if out['network'] not in NETWORK_MODES: raise CachyError('manifest: network must be "none", "internet" (Cloudflare WARP) or "tor"')
    out['serve'] = m.get('serve', 0)       # one guest port the host (and listed sessions) may reach, e.g. SearXNG 8888
    if not isinstance(out['serve'], int) or isinstance(out['serve'], bool) or not (out['serve'] == 0 or 1024 <= out['serve'] <= 65535):
        raise CachyError('manifest: serve must be a port 1024..65535')
    out['services'] = m.get('services', [])  # other sessions whose served port this session reaches as http://<name>.cachy/
    if not isinstance(out['services'], list) or len(out['services']) > 4 or not all(isinstance(x, str) and NAME_RE.fullmatch(x) for x in out['services']):
        raise CachyError('manifest: services must be a list of up to 4 session names')
    if out['services'] and out['network'] == 'none': raise CachyError('manifest: services need network = "internet" or "tor"')
    imp = m.get('import', {})
    if not isinstance(imp, dict) or set(imp) - {'files', 'to'}: raise CachyError('manifest: [import] takes files and to')
    out['import_files'] = imp.get('files', [])
    if not isinstance(out['import_files'], list) or not all(isinstance(x, str) for x in out['import_files']): raise CachyError('manifest: import.files must be a list of paths')
    out['import_to'] = imp.get('to', '/workspace/import')
    if not isinstance(out['import_to'], str) or not re.fullmatch(r'/workspace(/[A-Za-z0-9._+@-]+)*', out['import_to']) or '/..' in out['import_to']:
        raise CachyError('manifest: import.to must be a path under /workspace')
    env = m.get('env', {})
    if not isinstance(env, dict) or len(env) > 64 or not all(isinstance(k, str) and re.fullmatch(r'[A-Z_][A-Z0-9_]{0,63}', k) and isinstance(v, str) and len(v) <= 4096 for k, v in env.items()):
        raise CachyError('manifest: env must be a table of UPPER_CASE = "string"')
    if set(env) & {'PATH', 'HOME', 'LD_PRELOAD', 'LD_LIBRARY_PATH'}: raise CachyError('manifest: env may not set PATH, HOME or LD_*')
    if any(k.lower() in PROXY_VARS for k in env): raise CachyError('manifest: env may not set proxy variables (the network mode sets them)')
    out['env'] = env
    setup = m.get('setup', [])
    if not isinstance(setup, list) or len(setup) > 64 or not all(isinstance(x, str) and len(x) <= 4096 for x in setup): raise CachyError('manifest: setup must be a list of shell commands')
    out['setup'] = setup
    return out

# ---------------------------------------------------------------- imports (explicit host file selection)
def sensitive(path):
    s = str(path)
    hit = next((p.pattern for p in SENSITIVE if p.search(s)), None)
    if hit: return hit
    try:
        rs = os.path.realpath(s)
        if rs != s:
            return next((p.pattern for p in SENSITIVE if p.search(rs)), None)
    except OSError:
        pass
    return None

def _safe_rel(rel):
    if not rel or rel.startswith('/') or '\\' in rel: return False
    parts = rel.split('/')
    return all(part not in ('', '.', '..') for part in parts) and bool(FILE_NAME.fullmatch(rel))

def plan_import(paths):
    """Expand explicitly named files/directories into (src, rel) pairs. Symlinks, special files and credential-like paths are refused."""
    plan, refused, total, seen_rel = [], [], 0, set()
    for raw in paths:
        p = Path(os.path.expanduser(raw)).absolute()
        try: st = os.lstat(p)
        except OSError: refused.append((raw, 'does not exist')); continue
        if stat.S_ISLNK(st.st_mode): refused.append((raw, 'is a symlink: name the real file')); continue
        if p.name in ('.', '..'): refused.append((raw, 'unsafe path segment')); continue
        if (why := sensitive(p)): refused.append((raw, f'looks like credentials or system state ({why})')); continue
        if stat.S_ISREG(st.st_mode): items = [(p, p.name)]
        elif stat.S_ISDIR(st.st_mode):
            items = []
            for root, dirs, files in os.walk(p):
                for dn in list(dirs):
                    q = Path(root) / dn
                    if os.path.islink(q) or sensitive(q): refused.append((str(q), 'symlink or sensitive directory')); dirs.remove(dn)
                for fn in sorted(files):
                    q = Path(root) / fn; qs = os.lstat(q)
                    if not stat.S_ISREG(qs.st_mode): refused.append((str(q), 'not a regular file')); continue
                    if (why := sensitive(q)): refused.append((str(q), f'looks like credentials ({why})')); continue
                    items.append((q, p.name + '/' + str(q.relative_to(p))))
        else: refused.append((raw, 'not a regular file or directory')); continue
        for src, rel in items:
            if not _safe_rel(rel): refused.append((str(src), 'file name has unsafe characters')); continue
            sz = os.lstat(src).st_size
            if sz > IMPORT_MAX_FILE: refused.append((str(src), f'over {human(IMPORT_MAX_FILE)}')); continue
            if total + sz > IMPORT_MAX_TOTAL or len(plan) >= IMPORT_MAX_COUNT: refused.append((str(src), 'import total over cap')); continue
            if rel in seen_rel: refused.append((str(src), f'duplicate name {rel}')); continue
            plan.append((src, rel)); seen_rel.add(rel); total += sz
    return plan, refused, total

def stage_import(sdir, paths, to):
    plan, refused, total = plan_import(paths)
    pend = sdir / 'imports' / 'pending'
    (pend / 'files').mkdir(parents=True, exist_ok=True)
    mf = pend / 'manifest.tsv'
    rows = [l.split('\t') for l in mf.read_text().splitlines() if l.strip()] if mf.exists() else []
    have = {r[1] for r in rows}
    cur_bytes = sum((pend / 'files' / r[1]).stat().st_size for r in rows if (pend / 'files' / r[1]).is_file())
    cur_count = len(rows)
    staged = []
    for src, rel in plan:
        rel = (to.rstrip('/')[len('/workspace'):].lstrip('/') + '/' + rel).lstrip('/') if to != '/workspace' else rel
        if not _safe_rel(rel): refused.append((str(src), 'unsafe destination path')); continue
        if rel in have: refused.append((str(src), f'already staged as {rel}')); continue
        if cur_count >= IMPORT_MAX_COUNT: refused.append((str(src), 'staged file count over cap')); continue
        if sensitive(src): refused.append((str(src), 'looks like credentials')); continue
        fd = os.open(src, os.O_RDONLY | os.O_NOFOLLOW | getattr(os, 'O_NONBLOCK', 0))
        with os.fdopen(fd, 'rb') as f:
            if not stat.S_ISREG(os.fstat(f.fileno()).st_mode):
                refused.append((str(src), 'not a regular file')); continue
            data = f.read(IMPORT_MAX_FILE + 1)
        if len(data) > IMPORT_MAX_FILE: refused.append((str(src), 'grew past the cap')); continue
        if cur_bytes + len(data) > IMPORT_MAX_TOTAL: refused.append((str(src), 'cumulative staged total over cap')); continue
        dest = pend / 'files' / rel; dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_bytes(data); h = hashlib.sha256(data).hexdigest()
        rows.append([h, rel]); have.add(rel); cur_bytes += len(data); cur_count += 1
        staged.append((str(src), rel, len(data), h))
    atomic_write(mf, ''.join(f'{h}\t{r}\n' for h, r in rows))
    return staged, refused

# ---------------------------------------------------------------- session store
class Session:
    def __init__(self, name):
        if not NAME_RE.fullmatch(name or ''): raise CachyError(f'bad session name {name!r}')
        self.name, self.dir, self.run = name, HOME / name, RUNTIME / name
    @property
    def cfg(self):
        p = self.dir / 'session.json'
        if not p.exists(): raise CachyError(f'no session named {self.name} (see cachy list)')
        return json.loads(p.read_text())
    def state(self):
        st = self.run / 'state.json'
        if not st.exists(): return {'state': 'stopped'}
        s = json.loads(st.read_text())
        try:
            cmd = Path(f'/proc/{s["supervisor_pid"]}/cmdline').read_bytes().split(b'\0')
            if b'_supervise' in cmd and self.name.encode() in cmd: return s
        except (OSError, KeyError): pass
        return {'state': 'stopped', 'stale': True}
    def running(self): return self.state()['state'] != 'stopped'
    def request(self, op, timeout=900, **kw):
        s = socket.socket(socket.AF_UNIX); s.settimeout(timeout)
        try: s.connect(str(self.run / 'sup.sock'))
        except OSError: raise CachyError(f'{self.name} is not running')
        s.sendall((json.dumps(dict(op=op, **kw)) + '\n').encode())
        buf = b''
        while not buf.endswith(b'\n'):
            c = s.recv(1 << 20)
            if not c: break
            buf += c
        s.close()
        r = json.loads(buf or b'{"error":"supervisor closed the connection"}')
        if r.get('error'): raise CachyError(r['error'])
        return r
    def checkpoints(self):
        d = self.dir / 'checkpoints'
        return sorted(p for p in d.iterdir() if re.fullmatch(r'\d{4}', p.name)) if d.exists() else []

def store_history(sdir, files):
    """Replace the host copy of the conversation history (authoritative, independent of OS and workspace)."""
    new = sdir / 'history.new'; shutil.rmtree(new, ignore_errors=True); new.mkdir()
    for name, data in files.items():
        if not re.fullmatch(r'[A-Za-z0-9._@+-]{1,200}\.jsonl', name): continue
        for line in data.decode('utf-8').splitlines():
            if line.strip(): json.loads(line)                      # must be JSON lines
        (new / name).write_bytes(data)
    old = sdir / 'history.old'; shutil.rmtree(old, ignore_errors=True)
    if (sdir / 'history').exists(): os.rename(sdir / 'history', old)
    os.rename(new, sdir / 'history'); shutil.rmtree(old, ignore_errors=True)

def copy_sparse(src, dst):
    sp.run(['cp', '--sparse=always', '--reflink=auto', str(src), str(dst)], check=True)

def make_checkpoint(sess, label, live):
    cdir = sess.dir / 'checkpoints'; cdir.mkdir(exist_ok=True)
    n = max([int(p.name) for p in sess.checkpoints()] + [0]) + 1
    tmp = cdir / f'{n:04d}.tmp'; shutil.rmtree(tmp, ignore_errors=True); tmp.mkdir()
    t0 = time.monotonic()
    if live:
        sess.request('history')
        sess.request('freeze')
        try: copy_sparse(sess.dir / 'workspace.img', tmp / 'workspace.img')
        finally: sess.request('thaw')
    else: copy_sparse(sess.dir / 'workspace.img', tmp / 'workspace.img')
    if (sess.dir / 'history').exists(): shutil.copytree(sess.dir / 'history', tmp / 'history')
    meta = dict(id=f'{n:04d}', label=label, created=time.strftime('%Y-%m-%dT%H:%M:%S%z'), live=live, image_sha256=sha256_file(tmp / 'workspace.img'),
                image_bytes=os.path.getsize(tmp / 'workspace.img'), image_allocated=allocated(tmp / 'workspace.img'), seconds=round(time.monotonic() - t0, 2))
    atomic_write(tmp / 'meta.json', json.dumps(meta, indent=1))
    os.rename(tmp, cdir / f'{n:04d}')
    return meta

# ---------------------------------------------------------------- export stream parser (host side; strict)
class XferParser:
    def __init__(self, session_nonce, staging):
        self.nonce, self.staging, self.done, self.cv = session_nonce, Path(staging), {}, threading.Condition()
    def feed_forever(self, f):
        try:
            while True:
                line = f.readline(512)
                if not line: return
                m = re.fullmatch(rb'XFER v1 session=([0-9a-f]+) id=(\d{1,9}) kind=(ws|history)\n', line)
                if not m or m.group(1).decode() != self.nonce: self._finish(None, error=f'bad transfer header {line[:80]!r}'); return
                self._one(f, int(m.group(2)), m.group(3).decode())
        except (OSError, ValueError) as e:
            self._finish(None, error=f'transfer stream error: {e}')
    def _one(self, f, rid, kind):
        out = self.staging / str(rid); shutil.rmtree(out, ignore_errors=True); out.mkdir(parents=True)
        files, refused, total = {}, [], 0
        cap = HISTORY_MAX if kind == 'history' else EXPORT_MAX_TOTAL
        while True:
            line = f.readline(512)
            if not line: raise ValueError('stream ended inside a transfer')
            if m := re.fullmatch(rb'FILE (\S{1,400}) (\d{1,12}) ([0-9a-f]{64})\n', line):
                name, size, want = m.group(1).decode(), int(m.group(2)), m.group(3).decode()
                if not FILE_NAME.fullmatch(name) or '..' in name.split('/') or name in files: raise ValueError(f'unsafe or duplicate name {name[:80]}')
                if size > EXPORT_MAX_FILE or total + size > cap: raise ValueError(f'{name}: over size cap')
                h, got, dest = hashlib.sha256(), 0, out / 'data' / name
                dest.parent.mkdir(parents=True, exist_ok=True)
                with open(dest, 'xb') as w:
                    while True:
                        l = f.readline(200)
                        if l == b'ENDFILE\n': break
                        if not l or not re.fullmatch(rb'[A-Za-z0-9+/=]{1,76}\n', l): raise ValueError(f'{name}: bad base64 line')
                        b = base64.b64decode(l[:-1], validate=True); got += len(b)
                        if got > size: raise ValueError(f'{name}: more data than declared')
                        h.update(b); w.write(b)
                if got != size or h.hexdigest() != want: raise ValueError(f'{name}: size or sha256 mismatch')
                files[name] = (size, want); total += size
            elif m := re.fullmatch(rb'REFUSED ([A-Za-z0-9+/=]{1,600}) (\S{1,80})\n', line):
                refused.append((base64.b64decode(m.group(1)).decode('utf-8', 'replace'), m.group(2).decode().replace('_', ' ')))
            elif m := re.fullmatch(rb'END (\d+) (\d+)\n', line):
                if int(m.group(1)) != len(files) or int(m.group(2)) != len(refused): raise ValueError('END counts do not match')
                self._finish(rid, kind=kind, files=files, refused=refused, dir=str(out / 'data')); return
            else: raise ValueError(f'unexpected line {line[:60]!r}')
    def _finish(self, rid, **kw):
        with self.cv: self.done[rid] = kw; self.cv.notify_all()
    def wait(self, rid, timeout):
        end = time.monotonic() + timeout
        with self.cv:
            while rid not in self.done and None not in self.done:
                if not self.cv.wait(max(0.1, end - time.monotonic())) and time.monotonic() > end: raise CachyError('transfer timed out')
            return self.done.pop(rid) if rid in self.done else self.done[None]

def write_exports(src_dir, files, out, force):
    """Copy validated export files into the user's chosen directory via dir_fd traversal (no symlink TOCTOU)."""
    out = Path(out).absolute(); out.mkdir(parents=True, exist_ok=True)
    written, refused = [], []
    base_fd = os.open(out, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        for name in files:
            parts = name.split('/')
            if any(pt in ('', '.', '..') for pt in parts):
                refused.append((name, 'unsafe path segment')); continue
            dfd = os.dup(base_fd); bad = False
            try:
                for p in parts[:-1]:
                    try: os.mkdir(p, 0o755, dir_fd=dfd)
                    except FileExistsError: pass
                    try: ndfd = os.open(p, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=dfd)
                    except OSError: bad = True; break
                    os.close(dfd); dfd = ndfd
                if bad:
                    refused.append((name, 'destination path collision or symlink')); continue
                leaf = parts[-1]
                flags = os.O_WRONLY | os.O_CREAT | os.O_NOFOLLOW | (os.O_TRUNC if force else os.O_EXCL)
                try: fd = os.open(leaf, flags, 0o644, dir_fd=dfd)
                except FileExistsError: refused.append((name, 'exists (use --force)')); continue
                except (IsADirectoryError, NotADirectoryError, OSError): refused.append((name, 'destination path collision or symlink')); continue
                with os.fdopen(fd, 'wb') as w, open(Path(src_dir) / name, 'rb') as r: shutil.copyfileobj(r, w)
                written.append(str(out / name))
            finally:
                os.close(dfd)
    finally:
        os.close(base_fd)
    return written, refused

# ---------------------------------------------------------------- supervisor (one detached process per running session)
def build_initramfs(sess, cfg, nonce, helper, rundir):
    root = rundir / 'initramfs'; shutil.rmtree(root, ignore_errors=True)
    for x in ('dev', 'proc', 'sys', 'cachy/history', 'cachy/import'): (root / x).mkdir(parents=True)
    CACHE.mkdir(parents=True, exist_ok=True)
    src = (HERE / 'init.c').read_bytes(); init = CACHE / f'init-{hashlib.sha256(src).hexdigest()[:16]}'
    if not init.exists():
        sp.run(['gcc', '-O2', '-static', '-s', '-o', str(init) + '.tmp', str(HERE / 'init.c')], check=True, env={'PATH': '/usr/bin', 'LC_ALL': 'C'})
        os.replace(str(init) + '.tmp', init)
    shutil.copyfile(init, root / 'init'); os.chmod(root / 'init', 0o755)
    shutil.copyfile(f'/usr/lib/modules/{os.uname().release}/kernel/fs/overlayfs/overlay.ko.zst', root / 'overlay.ko.zst')
    for f in ('agent.sh', 'xfer.py'): shutil.copyfile(HERE / f, root / 'cachy' / f)
    shutil.copyfile(TOP / 'm4' / 'relay_guest.py', root / 'cachy' / 'relay_guest.py')
    net = cfg.get('network', 'none') in ('internet', 'tor') and not helper
    if net:
        for f in ('netmux.py', 'net_guest.py'): shutil.copyfile(TOP / 'net' / f, root / 'cachy' / f)
        # HTTPS needs root certificates; the M3 base images lack ca-certificates-mozilla. Copy only the packaged, public
        # Mozilla list (never /etc/ca-certificates: locally added CAs stay on the host); the guest extracts the bundle.
        if MOZILLA_TRUST.is_file(): shutil.copyfile(MOZILLA_TRUST, root / 'cachy' / 'mozilla.trust.p11-kit')
    serve = cfg.get('serve', 0) if not helper else 0
    if serve:
        for f in ('netmux.py', 'svc.py'): shutil.copyfile(TOP / 'net' / f, root / 'cachy' / f)
    pi = next((d for d in cfg['disks'] if d.startswith('pi-')), '')
    conf = dict(CACHY_NAME=cfg['name'], CACHY_SESSION=nonce, CACHY_PI=f'/opt/{pi}' if pi else '', CACHY_IMPORT_TO=cfg['import_to'], CACHY_NET='1' if net else '', CACHY_SERVE=str(serve or ''))
    (root / 'cachy' / 'config.sh').write_text(''.join(f'{k}={shlex.quote(v)}\n' for k, v in conf.items()))
    (root / 'cachy' / 'env.sh').write_text(''.join(f'export {k}={shlex.quote(v)}\n' for k, v in cfg['env'].items()))
    (root / 'cachy' / 'setup.sh').write_text('' if helper else 'set -e\n' + ''.join(c + '\n' for c in cfg['setup']))
    if (sess.dir / 'history').exists():
        for f in (sess.dir / 'history').glob('*.jsonl'): shutil.copyfile(f, root / 'cachy' / 'history' / f.name)
    pend = sess.dir / 'imports' / 'pending'
    n_import = 0
    if not helper and (pend / 'manifest.tsv').exists():
        shutil.copytree(pend / 'files', root / 'cachy' / 'import' / 'files')
        shutil.copyfile(pend / 'manifest.tsv', root / 'cachy' / 'import' / 'manifest.tsv')
        n_import = len((pend / 'manifest.tsv').read_text().splitlines())
    files = ['.'] + [str(p.relative_to(root)) for p in sorted(root.rglob('*'))]
    blob = sp.run(['cpio', '--null', '-o', '--format=newc', '--owner=0:0', '--quiet'], cwd=root, input=('\0'.join(files) + '\0').encode(), capture_output=True, check=True).stdout
    out = rundir / 'initramfs.cpio.gz'
    out.write_bytes(sp.run(['gzip', '-n', '-1'], input=blob, capture_output=True, check=True).stdout)
    shutil.rmtree(root)
    return out, n_import

class Supervisor:
    def __init__(self, name, helper):
        self.sess = Session(name); self.cfg = self.sess.cfg; self.helper = helper
        self.run = self.sess.run; self.nonce = secrets.token_hex(8)
        self.replies, self.cv, self.next_id, self.lock = {}, threading.Condition(), 1, threading.Lock()
        self.ready = None; self.qemu = None; self.events = []; self.active = 0
    def log(self, *a):
        with open(self.run / 'supervisor.log', 'a') as f: f.write(time.strftime('%H:%M:%S ') + ' '.join(map(str, a)) + '\n')
    def state(self, **kw):
        s = dict(state='starting', supervisor_pid=os.getpid(), nonce=self.nonce, helper=self.helper, started=time.time())
        old = self.run / 'state.json'
        if old.exists(): s.update(json.loads(old.read_text()))
        s.update(kw); atomic_write(old, json.dumps(s))
    def ctl(self, verb, *args, timeout=60):
        with self.cv: rid = self.next_id; self.next_id += 1
        self.ctlf.write(f'{rid} {verb} {" ".join(args)}\n'.encode())
        end = time.monotonic() + timeout
        with self.cv:
            while rid not in self.replies:
                if self.qemu.poll() is not None: raise CachyError('VM exited')
                self.cv.wait(0.5)
                if time.monotonic() > end: raise CachyError(f'guest did not answer {verb} in {timeout} s')
            r = self.replies.pop(rid)
        return rid, r
    def _ctl_reader(self):
        for line in self.ctlr:
            line = line.decode('utf-8', 'replace').rstrip('\n')
            m = re.fullmatch(r'(\d{1,9}) (.*)', line)
            if not m: continue
            rid, rest = int(m.group(1)), m.group(2)
            with self.cv:
                if rid == 0: self.events.append(rest)
                else: self.replies[rid] = rest
                self.cv.notify_all()
    def _serial_reader(self, f):
        n = 0
        with open(self.run / 'console.log', 'ab') as log:
            for chunk in iter(lambda: f.read1(65536), b''):
                if n < CONSOLE_LOG_CAP: log.write(chunk[:CONSOLE_LOG_CAP - n]); log.flush()
                n += len(chunk)
    def _connect(self, path, timeout=20):
        end = time.monotonic() + timeout
        while True:
            try:
                s = socket.socket(socket.AF_UNIX); s.connect(str(path)); return s
            except OSError:
                if time.monotonic() > end or (self.qemu and self.qemu.poll() is not None): raise CachyError(f'cannot connect to {path.name}')
                time.sleep(0.02)
    def main(self):
        import fcntl
        self.run.mkdir(parents=True, exist_ok=True); os.chmod(self.run, 0o700)
        self._suplock = open(self.run / 'supervisor.lock', 'a+')
        try: fcntl.flock(self._suplock.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError: raise CachyError(f'session {self.sess.name} already has a running supervisor')
        for p in self.run.iterdir():
            if p.name in ('supervisor.out', 'supervisor.lock'): continue
            if p.is_dir(): shutil.rmtree(p)
            else: p.unlink()
        self.state(state='starting')
        t0 = time.monotonic()
        t = trusted(); disks = []
        for rec in [self.cfg['base']] + self.cfg['disks']:
            p = image_path(rec)
            if sha256_file(p) != t[rec]['sha256']: raise CachyError(f'{p} does not match its trusted record {rec}; refusing to boot')
            disks.append((rec, p))
        layers_attached = []
        if self.cfg.get('layers'):
            lt = json.loads(LAYERS_TRUST.read_text()) if LAYERS_TRUST.is_file() else {}
            lstore = Path(os.environ.get('CACHY_LAYERS_DIR', '/mnt/shared/AI/vm/cachy-layers'))
            for lref in self.cfg['layers']:
                if lref not in lt: raise CachyError(f'untrusted layer {lref}; refusing to boot')
                lp = lstore / f'{lt[lref]["key"]}.img'
                if not lp.is_file(): raise CachyError(f'layer image missing: {lp}')
                if sha256_file(lp) != lt[lref]['image_sha256']: raise CachyError(f'{lp} does not match its trusted record {lref}; refusing to boot')
                layers_attached.append((lref, lp))
            try:
                LMOD = _load('m6_layers', TOP / 'm6' / 'layers.py')
                LMOD.LayerStore(lstore, LAYERS_TRUST).touch(self.cfg['layers'])
            except Exception:
                pass
        verify_s = time.monotonic() - t0
        initrd, n_import = build_initramfs(self.sess, self.cfg, self.nonce, self.helper, self.run)
        relay = None
        if self.cfg['model'] and not self.helper:
            relay = GatedRelay(self.run / 'relay.sock', 8095, [], self.log, tool_profile=self.cfg.get('tool_profile', 'pi')); relay.start()
        self.net = None
        if self.cfg.get('network', 'none') in ('internet', 'tor') and not self.helper:
            N = _load('netproxy', TOP / 'net' / 'netproxy.py')
            self.net = N.HostNet(self.run / 'net.sock', self.run / 'net.log', logf=self.log,
                                 mode='tor' if self.cfg['network'] == 'tor' else 'warp',
                                 services={f'{n}.cachy': RUNTIME / n / 'svc.sock' for n in self.cfg.get('services', [])})
            try: self.net.start()            # verifies WARP first; refuses to boot without it (no direct fallback)
            except N.NetError as e:
                if relay: relay.close()
                raise CachyError(str(e))
        mem = self.cfg['memory']; cpus = self.cfg['cpus']
        append = f'console=ttyS0 panic=-1 loglevel=4 cachy.name={self.cfg["name"]} cachy.overlay={self.cfg["os_overlay"].lower()} cachy.session={self.nonce}'
        if self.helper: append += ' cachy.workro=1'
        q = ['qemu-system-x86_64', '-nodefaults', '-no-user-config', '-display', 'none', '-vga', 'none', '-nic', 'none', '-no-reboot',
             '-sandbox', 'on,obsolete=deny,elevateprivileges=deny,spawn=deny,resourcecontrol=deny',
             '-machine', 'q35,accel=kvm', '-cpu', 'host', '-smp', str(cpus), '-m', mem,
             '-kernel', str(KERNEL), '-initrd', str(initrd), '-append', append,
             '-chardev', f'socket,id=ser0,path={self.run}/serial.sock,server=on,wait=on', '-serial', 'chardev:ser0']
        for i, (rec, p) in enumerate(disks):
            q += ['-drive', f'file={p},if=none,id=d{i},format=raw,readonly=on', '-device', f'virtio-blk-pci,drive=d{i},serial={"base" if i == 0 else "ro-" + rec}']
        for i, (_, lp) in enumerate(layers_attached, 1):
            q += ['-drive', f'file={lp},if=none,id=l{i},format=raw,readonly=on', '-device', f'virtio-blk-pci,drive=l{i},serial=layer-{i}']
        q += ['-drive', f'file={self.sess.dir}/workspace.img,if=none,id=dw,format=raw,discard=unmap' + (',readonly=on' if self.helper else ''),
              '-device', 'virtio-blk-pci,drive=dw,serial=work', '-device', 'virtio-serial-pci,id=vs0',
              '-chardev', f'socket,id=con0,path={self.run}/console.sock,server=on,wait=off', '-device', 'virtconsole,chardev=con0',
              '-chardev', f'socket,id=ctl0,path={self.run}/ctl.sock,server=on,wait=on', '-device', 'virtserialport,chardev=ctl0,name=ctl',
              '-chardev', f'socket,id=xf0,path={self.run}/xfer.sock,server=on,wait=on', '-device', 'virtserialport,chardev=xf0,name=xfer']
        if relay: q += ['-chardev', f'socket,id=rl0,path={self.run}/relay.sock', '-device', 'virtserialport,chardev=rl0,name=relay0']
        if self.net: q += ['-chardev', f'socket,id=nt0,path={self.run}/net.sock', '-device', 'virtserialport,chardev=nt0,name=net0']
        self.svc = None
        if self.cfg.get('serve') and not self.helper:
            S = _load('svc', TOP / 'net' / 'svc.py')
            self.svc = S.HostService(self.run / 'svcq.sock', self.run / 'svc.sock', logf=self.log); self.svc.start()
            q += ['-chardev', f'socket,id=sv0,path={self.run}/svcq.sock', '-device', 'virtserialport,chardev=sv0,name=svc0']
        scope = []
        if shutil.which('systemd-run'):
            limit = size_bytes(mem, 'memory') + 768 * 2**20     # guest RAM + QEMU overhead
            scope = ['systemd-run', '--user', '--scope', '--quiet', '--collect', f'--unit=cachy-{self.cfg["name"]}-{self.nonce[:6]}',
                     '-p', f'MemoryMax={limit}', '-p', 'MemorySwapMax=0', '-p', f'CPUQuota={cpus * 100}%', '-p', 'TasksMax=256']
        self.unit = scope[5][7:] if scope else None
        qlog = open(self.run / 'qemu.log', 'wb')
        self.qemu = sp.Popen(scope + q, stdin=sp.DEVNULL, stdout=qlog, stderr=sp.STDOUT, start_new_session=True)
        ser = self._connect(self.run / 'serial.sock'); threading.Thread(target=self._serial_reader, args=(ser.makefile('rb'),), daemon=True).start()
        ctl = self._connect(self.run / 'ctl.sock'); self.ctlf = ctl.makefile('wb', buffering=0); self.ctlr = ctl.makefile('rb')
        threading.Thread(target=self._ctl_reader, daemon=True).start()
        xs = self._connect(self.run / 'xfer.sock'); self.xfer = XferParser(self.nonce, self.run / 'xfer')
        threading.Thread(target=self.xfer.feed_forever, args=(xs.makefile('rb'),), daemon=True).start()
        self.state(state='booting', qemu_pid=self.qemu.pid, unit=self.unit, verify_s=round(verify_s, 2),
                   network=(f'{self.cfg["network"]} via {self.net.what}: ' + self.net.health_why) if self.net else 'none')
        end = time.monotonic() + 90
        with self.cv:
            while not any(e.startswith('EVENT ready') for e in self.events):
                if self.qemu.poll() is not None or time.monotonic() > end: break
                self.cv.wait(0.2)
        ev = next((e for e in self.events if e.startswith('EVENT ready')), None)
        if not ev:
            self.log('guest never became ready'); self._kill(); self.state(state='failed'); return 1
        info = dict(kv.split('=', 1) for kv in ev.split()[2:])
        if not self.helper and n_import:
            if int(info.get('imported', -1)) == n_import:
                pend = self.sess.dir / 'imports' / 'pending'; done = self.sess.dir / 'imports' / 'done' / time.strftime('%Y%m%d-%H%M%S')
                done.parent.mkdir(parents=True, exist_ok=True); os.rename(pend, done)
            else: self.log('import receipt mismatch', info, n_import)
        self.state(state='running', boot_s=round(time.monotonic() - t0, 2), guest=info)
        srv = socket.socket(socket.AF_UNIX); srv.bind(str(self.run / 'sup.sock')); os.chmod(self.run / 'sup.sock', 0o600); srv.listen(8)
        threading.Thread(target=self._serve, args=(srv,), daemon=True).start()
        rc = self.qemu.wait()
        self.log('qemu exited', rc)
        end = time.monotonic() + 10
        while self.active and time.monotonic() < end: time.sleep(0.05)      # let in-flight replies (e.g. stop) go out
        if relay: relay.close()
        if self.net: self.net.close()
        if self.svc: self.svc.close()
        logs = self.sess.dir / 'logs'; logs.mkdir(exist_ok=True)
        shutil.copyfile(self.run / 'console.log', logs / f'{time.strftime("%Y%m%d-%H%M%S")}-console.log')
        for old in sorted(logs.glob('*-console.log'))[:-5]: old.unlink()
        con = (self.run / 'console.log').read_bytes()
        clean = b'workspace_unmounted=1' in con
        last = dict(ended=time.strftime('%Y-%m-%dT%H:%M:%S%z'), qemu_rc=rc, clean_poweroff=clean, helper=self.helper)
        atomic_write(self.sess.dir / 'last-run.json', json.dumps(last, indent=1))
        for p in list(self.run.iterdir()):
            if p.name not in ('supervisor.log', 'supervisor.out'): (shutil.rmtree(p) if p.is_dir() else p.unlink())
        return 0
    def _kill(self):
        if self.qemu and self.qemu.poll() is None:
            self.qemu.terminate()
            try: self.qemu.wait(10)
            except sp.TimeoutExpired: self.qemu.kill(); self.qemu.wait()
    def _serve(self, srv):
        while True:
            c, _ = srv.accept()
            threading.Thread(target=self._handle, args=(c,), daemon=True).start()
    def _handle(self, c):
        self.active += 1
        try:
            f = c.makefile('rwb', buffering=0); req = json.loads(f.readline(1 << 20)); op = req.get('op')
            try: r = getattr(self, 'op_' + op)(req) if re.fullmatch(r'[a-z]+', op or '') and hasattr(self, 'op_' + op) else {'error': f'unknown op {op}'}
            except CachyError as e: r = {'error': str(e)}
            f.write((json.dumps(r) + '\n').encode())
        except Exception as e:
            self.log('handler error', repr(e))
        finally: c.close(); self.active -= 1
    def op_status(self, req):
        return dict(state='running', qemu_pid=self.qemu.pid, events=self.events[-3:])
    def op_exec(self, req):
        t = int(req.get('run_timeout', 600))
        cmd = base64.b64encode(req['cmd'].encode()).decode()
        rid, r = self.ctl('RUN', cmd, str(t), timeout=t + 30)
        m = re.fullmatch(r'OK (\d+) ([A-Za-z0-9+/=]*)', r)
        if not m: raise CachyError(f'exec failed: {r[:200]}')
        return dict(rc=int(m.group(1)), output=base64.b64decode(m.group(2)).decode('utf-8', 'replace'))
    def _xfer(self, verb, *args, timeout=300):
        with self.lock:
            rid, r = self.ctl(verb, *args, timeout=timeout)
            if not r.startswith('OK'): raise CachyError(f'{verb}: {r}')
            res = self.xfer.wait(rid, 30)
            if res.get('error'): raise CachyError(res['error'])
            return res
    def op_history(self, req):
        res = self._xfer('HISTORY')
        store_history(self.sess.dir, {n: (Path(res['dir']) / n).read_bytes() for n in res['files']})
        return dict(files=len(res['files']))
    def op_export(self, req):
        paths = req['paths']
        if not isinstance(paths, list) or not paths or len(paths) > 256: raise CachyError('export needs 1..256 paths')
        res = self._xfer('EXPORT', base64.b64encode(json.dumps(paths).encode()).decode())
        written, refused = write_exports(res['dir'], res['files'], req['out'], req.get('force', False))
        return dict(written=written, refused=res['refused'] + refused)
    def op_freeze(self, req):
        self.lock.acquire()
        try:
            rid, r = self.ctl('FREEZE')
            if not r.startswith('OK'): raise CachyError(r)
        except BaseException: self.lock.release(); raise
        self._frozen = True
        self.frozen_at = time.monotonic(); return {}
    def op_thaw(self, req):
        try: rid, r = self.ctl('THAW')
        finally:
            if getattr(self, '_frozen', False):
                self._frozen = False
                if self.lock.locked(): self.lock.release()
        return {} if r.startswith('OK') else {'error': r}
    def op_winsize(self, req):
        self.ctl('WINSIZE', str(int(req['rows'])), str(int(req['cols']))); return {}
    def op_stop(self, req):
        t = int(req.get('timeout', 60))
        try:
            with self.lock:
                rid, r = self.ctl('STOP', timeout=t)
                if r.startswith('OK'):
                    res = self.xfer.wait(rid, 30)
                    if not res.get('error'): store_history(self.sess.dir, {n: (Path(res['dir']) / n).read_bytes() for n in res['files']})
        except CachyError as e:
            self.log('clean stop failed:', e); self._kill(); return dict(clean=False, reason=str(e))
        try: self.qemu.wait(t)
        except sp.TimeoutExpired: self._kill(); return dict(clean=False, reason='VM did not power off in time')
        return dict(clean=True)

def make_gated_relay():
    R = _load('relay', TOP / 'm4' / 'relay.py'); G = _load('engine_gate', TOP / 'm4' / 'engine_gate.py')
    mock_path = str(HERE / 'mockserver.py')
    class GatedRelay(R.HostRelay):
        """Every forwarded request first re-checks the engine on the backend port: a Strata server with --offline and no MCP,
        or this repo's scripted mock server. Anything else gets 503 and nothing is forwarded."""
        def __init__(self, sock, port, log, logf, tool_profile='pi'):
            super().__init__(sock, port, log, tool_profile=tool_profile); self.logf = logf
        def gate(self):
            pid = G.listener_pid(self.backend_port)
            if pid is not None:
                try:
                    c = [a.decode() for a in Path(f'/proc/{pid}/cmdline').read_bytes().split(b'\0') if a]
                    if c[1:4] == ['-I', '-B', mock_path]: return True, 'test mock server'
                except (OSError, IndexError): pass
            ok, d = G.verify_port(self.backend_port, pid=pid)
            return ok, '; '.join(d.get('problems', [])) or 'verified offline Strata engine'
        def _serve(self, f, raw, rid=None):
            ok, why = self.gate()
            if not ok:
                self.logf('relay gate refused:', why); self.log.append({'status': 503, 'denied': 'engine gate: ' + why})
                self._reply(f, 503, 'application/json', json.dumps({'error': {'message': 'relay: model engine failed verification: ' + why}}).encode(), rid=rid); return
            super()._serve(f, raw, rid=rid)
    return GatedRelay

GatedRelay = None
def supervise(name, helper):
    global GatedRelay
    GatedRelay = make_gated_relay()
    sup = Supervisor(name, helper)
    try: return sup.main()
    except Exception as e:
        sup.log('supervisor failed:', repr(e)); sup._kill(); sup.state(state='failed', error=str(e)); return 1

# ---------------------------------------------------------------- commands
def cmd_create(a):
    cfg = load_manifest(a.manifest, a.name)
    sess = Session(cfg['name'])
    if sess.dir.exists(): raise CachyError(f'session {cfg["name"]} already exists')
    for rec in [cfg['base']] + cfg['disks']: image_path(rec)
    plan, refused, total = plan_import(cfg['import_files']) if cfg['import_files'] else ([], [], 0)
    HOME.mkdir(parents=True, exist_ok=True)
    tmp = HOME / f'.{cfg["name"]}.creating'; shutil.rmtree(tmp, ignore_errors=True); tmp.mkdir()
    img = tmp / 'workspace.img'
    with open(img, 'wb') as f: f.truncate(size_bytes(cfg['storage'], 'storage'))
    sp.run(['mkfs.ext4', '-q', '-F', '-L', 'workspace', '-m', '0', '-E', 'root_owner=0:0,lazy_itable_init=1,lazy_journal_init=1', str(img)], check=True)
    shutil.copyfile(a.manifest, tmp / 'manifest.toml')
    atomic_write(tmp / 'session.json', json.dumps(dict(cfg, created=time.strftime('%Y-%m-%dT%H:%M:%S%z')), indent=1))
    (tmp / 'history').mkdir()
    os.rename(tmp, sess.dir)
    print(f'created {cfg["name"]}: {cfg["cpus"]} CPU, {cfg["memory"]} RAM, {cfg["storage"]} workspace, OS overlay {cfg["os_overlay"]}, '
          f'base {cfg["base"]}{", disks " + ", ".join(cfg["disks"]) if cfg["disks"] else ""}{", model via relay" if cfg["model"] else ""}, network {cfg["network"]}')
    if cfg['import_files']: _report_import(*stage_import(sess.dir, cfg['import_files'], cfg['import_to']), cfg['import_to'])

def _report_import(staged, refused, to):
    for src, rel, n, h in staged: print(f'  import {src} -> /workspace/{rel} ({human(n)}, sha256 {h[:12]})')
    for src, why in refused: print(f'  REFUSED {src}: {why}')
    if staged: print(f'  {len(staged)} file(s) staged; copied into the guest at the next start')

def cmd_import(a):
    sess = Session(a.name); cfg = sess.cfg
    to = a.to or cfg['import_to']
    if not re.fullmatch(r'/workspace(/[A-Za-z0-9._+@-]+)*', to) or '/..' in to: raise CachyError('--to must be under /workspace')
    _report_import(*stage_import(sess.dir, a.paths, to), to)
    if sess.running(): print('  (session is running: stop and start it to apply)')

def wait_state(sess, want, timeout):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        s = sess.state()
        if s.get('state') in want: return s
        time.sleep(0.1)
    return sess.state()

def start(sess, helper=False):
    if sess.running(): return sess.state()
    sess.cfg
    RUNTIME.mkdir(parents=True, exist_ok=True); os.chmod(RUNTIME, 0o700)
    sess.run.mkdir(parents=True, exist_ok=True)
    log = open(sess.run / 'supervisor.out', 'ab')
    sp.Popen([sys.executable, '-I', '-B', str(Path(__file__).resolve()), '_supervise', sess.name] + (['--helper'] if helper else []),
             stdin=sp.DEVNULL, stdout=log, stderr=sp.STDOUT, start_new_session=True, close_fds=True)
    s = wait_state(sess, ('running', 'failed'), 180)
    if s.get('state') != 'running':
        tail = (sess.run / 'supervisor.log').read_text()[-1500:] if (sess.run / 'supervisor.log').exists() else ''
        raise CachyError(f'{sess.name} failed to start: {s.get("error", "")}\n{tail}')
    return s

def cmd_start(a):
    sess = Session(a.name)
    was = sess.running(); s = start(sess)
    g = s.get('guest', {})
    if not was:
        print(f'{a.name} running: boot {s["boot_s"]} s (image check {s["verify_s"]} s), {g.get("nproc")} CPU, {int(g.get("mem_kib", 0)) // 1024} MiB RAM, '
              f'workspace {int(g.get("workspace_kib", 0)) // 1024} MiB, imported {g.get("imported")} file(s), {g.get("history")} conversation(s)')
    else: print(f'{a.name} is already running')
    if a.attach: return shell(sess)

def qemu_matches_session(argv, name):
    """Return True iff argv is a qemu-system-x86_64 process whose -append contains the exact token cachy.name=<name>."""
    if not any(Path(x).name == 'qemu-system-x86_64' for x in argv if x):
        return False
    want = f'cachy.name={name}'
    for i, tok in enumerate(argv):
        if tok == '-append' and i + 1 < len(argv):
            return want in argv[i + 1].split()
    return False

def cmd_stop(a):
    sess = Session(a.name)
    if not sess.running(): print(f'{a.name} is not running'); return
    if a.force:
        s = sess.state(); pid = s.get('qemu_pid')
        if pid:
            try:
                argv = Path(f'/proc/{pid}/cmdline').read_bytes().decode('utf-8', 'replace').split('\0')
                if qemu_matches_session(argv, a.name):
                    os.killpg(pid, signal.SIGKILL)
                else:
                    print(f'{a.name}: stale or mismatched PID {pid}; refusing to kill unrelated process', file=sys.stderr)
                    return
            except (OSError, ProcessLookupError):
                print(f'{a.name}: PID {pid} no longer exists', file=sys.stderr)
                return
        wait_state(sess, ('stopped',), 30); print(f'{a.name} killed (history since the last checkpoint/stop is lost)'); return
    r = sess.request('stop', timeout=120)
    wait_state(sess, ('stopped',), 30)
    print(f'{a.name} stopped {"cleanly; conversation history saved on the host" if r.get("clean") else "by force: " + r.get("reason", "")}')

def shell(sess):
    if not sys.stdin.isatty(): raise CachyError('shell needs a terminal')
    s = socket.socket(socket.AF_UNIX)
    try: s.connect(str(sess.run / 'console.sock'))
    except OSError: raise CachyError(f'{sess.name} is not running (or another terminal is attached)')
    def winsize(*_):
        try:
            cols, rows = os.get_terminal_size(); sess.request('winsize', timeout=10, rows=rows, cols=cols)
        except Exception: pass
    print(f'[cachy] attached to {sess.name}. Ctrl-] detaches (the session keeps running).\r')
    old = termios.tcgetattr(0); tty.setraw(0)
    signal.signal(signal.SIGWINCH, winsize); winsize()
    try:
        s.sendall(b'\r')
        while True:
            r, _, _ = select.select([0, s], [], [])
            if 0 in r:
                d = os.read(0, 4096)
                if not d or b'\x1d' in d:
                    if d and d.split(b'\x1d')[0]: s.sendall(d.split(b'\x1d')[0])
                    break
                s.sendall(d)
            if s in r:
                d = s.recv(65536)
                if not d: break
                os.write(1, d)
    finally:
        termios.tcsetattr(0, termios.TCSADRAIN, old); signal.signal(signal.SIGWINCH, signal.SIG_DFL); s.close()
    print(f'\n[cachy] detached from {sess.name}')

def cmd_shell(a): shell(Session(a.name))

def cmd_resume(a):
    sess = Session(a.name)
    if not sess.running():
        s = start(sess); g = s.get('guest', {})
        print(f'{a.name} resumed: boot {s["boot_s"]} s; workspace kept, fresh OS, {g.get("history")} conversation(s) restored')
    if sys.stdin.isatty(): shell(sess)

def cmd_exec(a):
    sess = Session(a.name)
    cmd = a.command[1:] if a.command[:1] == ['--'] else a.command
    if not cmd: raise CachyError('nothing to run')
    r = sess.request('exec', timeout=a.timeout + 60, cmd=cmd[0] if len(cmd) == 1 else shlex.join(cmd), run_timeout=a.timeout)
    sys.stdout.write(r['output']); sys.stdout.flush()
    return r['rc']

def cmd_checkpoint(a):
    sess = Session(a.name); sess.cfg
    m = make_checkpoint(sess, a.m or '', sess.running())
    print(f'checkpoint {m["id"]} of {a.name}{" (live, workspace frozen " + str(m["seconds"]) + " s)" if m["live"] else ""}: '
          f'{human(m["image_allocated"])} on disk, history included')

def cmd_rollback(a):
    sess = Session(a.name)
    if sess.running(): raise CachyError('stop the session first (rollback replaces the workspace disk)')
    ck = sess.dir / 'checkpoints' / a.id
    if not re.fullmatch(r'\d{4}', a.id) or not ck.is_dir(): raise CachyError(f'no checkpoint {a.id}')
    meta = json.loads((ck / 'meta.json').read_text())
    if sha256_file(ck / 'workspace.img') != meta['image_sha256']: raise CachyError(f'checkpoint {a.id} is corrupt (hash mismatch); not restoring')
    pre = make_checkpoint(sess, f'automatic, before rollback to {a.id}', False)
    tmp = sess.dir / 'workspace.img.rollback'; copy_sparse(ck / 'workspace.img', tmp); os.replace(tmp, sess.dir / 'workspace.img')
    if a.history and (ck / 'history').exists():
        store_history(sess.dir, {p.name: p.read_bytes() for p in (ck / 'history').glob('*.jsonl')})
    print(f'{a.name}: workspace rolled back to {a.id} ({meta["label"] or "no label"}); previous state saved as {pre["id"]}; '
          f'conversation history {"also rolled back" if a.history else "kept as it was"}')

def cmd_export(a):
    sess = Session(a.name)
    helper = not sess.running()
    if helper: start(sess, helper=True)
    try: r = sess.request('export', paths=a.paths, out=a.out, force=a.force)
    finally:
        if helper: sess.request('stop', timeout=60); wait_state(sess, ('stopped',), 30)
    for w in r['written']: print(f'  exported {w}')
    for n, why in r['refused']: print(f'  REFUSED {n}: {why}')
    return 0 if r['written'] and not r['refused'] else 1

def cmd_list(a):
    HOME.mkdir(parents=True, exist_ok=True)
    rows = []
    for d in sorted(HOME.iterdir()):
        if not (d / 'session.json').exists(): continue
        s = Session(d.name); c = s.cfg; st = s.state()
        rows.append((d.name, st['state'], c['base'], c['cpus'], c['memory'], c['storage'], len(s.checkpoints()),
                     len(list((d / 'history').glob('*.jsonl'))) if (d / 'history').exists() else 0, human(tree_allocated(d))))
    hdr = ('NAME', 'STATE', 'BASE', 'CPU', 'RAM', 'DISK', 'CKPT', 'CONV', 'ON DISK')
    w = [max(len(str(r[i])) for r in rows + [hdr]) for i in range(len(hdr))]
    for r in [hdr] + rows: print('  '.join(str(x).ljust(w[i]) for i, x in enumerate(r)))

def proc_cpu_rss(pid):
    st = Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()
    pss = int(re.search(r'^Pss:\s+(\d+)', Path(f'/proc/{pid}/smaps_rollup').read_text(), re.M).group(1)) * 1024
    rss = int(re.search(r'^VmRSS:\s+(\d+)', Path(f'/proc/{pid}/status').read_text(), re.M).group(1)) * 1024
    return (int(st[11]) + int(st[12])) / os.sysconf('SC_CLK_TCK'), rss, pss

def cmd_status(a):
    sess = Session(a.name); c = sess.cfg; s = sess.state()
    d = sess.dir
    store = dict(workspace_apparent=os.path.getsize(d / 'workspace.img'), workspace_on_disk=allocated(d / 'workspace.img'),
                 checkpoints_on_disk=tree_allocated(d / 'checkpoints') if (d / 'checkpoints').exists() else 0,
                 history_bytes=tree_allocated(d / 'history') if (d / 'history').exists() else 0, session_total=tree_allocated(d))
    out = dict(name=a.name, state=s['state'], storage=store)
    if s['state'] != 'stopped':
        out.update(boot_s=s.get('boot_s'), image_check_s=s.get('verify_s'), guest=s.get('guest'))
        if a.measure:
            pids = {'qemu': s['qemu_pid'], 'supervisor': s['supervisor_pid']}
            a0 = {k: proc_cpu_rss(p) for k, p in pids.items()}; t0 = time.monotonic()
            time.sleep(a.measure)
            a1 = {k: proc_cpu_rss(p) for k, p in pids.items()}; dt = time.monotonic() - t0
            out['idle'] = {k: dict(cpu_percent=round(100 * (a1[k][0] - a0[k][0]) / dt, 2), rss=a1[k][1], pss=a1[k][2]) for k in pids}
            out['idle']['seconds'] = round(dt, 1)
    if a.json: print(json.dumps(out, indent=1)); return
    print(f'{a.name}: {s["state"]}' + (f', booted in {s.get("boot_s")} s' if s['state'] != 'stopped' else ''))
    print(f'  limits: {c["cpus"]} CPU, {c["memory"]} RAM, {c["storage"]} workspace, {c["os_overlay"]} OS overlay')
    print(f'  network: {s.get("network", c.get("network", "none"))}' + (f' ({net_summary(sess.run / "net.log")})' if s['state'] != 'stopped' and c.get('network') in ('internet', 'tor') else ''))
    print(f'  storage: workspace {human(store["workspace_on_disk"])} used of {human(store["workspace_apparent"])}, '
          f'checkpoints {human(store["checkpoints_on_disk"])}, history {human(store["history_bytes"])}, total {human(store["session_total"])}')
    if 'idle' in out:
        for k in ('qemu', 'supervisor'):
            i = out['idle'][k]; print(f'  idle {k}: {i["cpu_percent"]} % of one CPU, RSS {human(i["rss"])}, PSS {human(i["pss"])} (over {out["idle"]["seconds"]} s)')

def net_summary(path):
    try: recs = [json.loads(l) for l in path.read_text().splitlines()]
    except (OSError, ValueError): return 'no log'
    closed = [r for r in recs if r.get('event') == 'closed']
    return (f'{len(closed)} connection(s), {human(sum(r.get("sent", 0) for r in closed))} sent, {human(sum(r.get("received", 0) for r in closed))} received, '
            f'{sum(r.get("event") == "refused" for r in recs)} refused; log {path}')

def transcript(b):
    """Readable conversation from a Pi session file (host side, no VM or Pi needed)."""
    lines = []
    for raw in b.decode('utf-8').splitlines():
        if not raw.strip(): continue
        m = json.loads(raw).get('message')
        if not isinstance(m, dict): continue
        role, c = m.get('role', '?'), m.get('content')
        parts = [c] if isinstance(c, str) else []
        for p in (c if isinstance(c, list) else []):
            if not isinstance(p, dict): continue
            if p.get('type') == 'text': parts.append(p.get('text', ''))
            elif p.get('type') in ('toolCall', 'tool_use'): parts.append(f"[tool call {p.get('name')}] {json.dumps(p.get('arguments') or p.get('input'))[:300]}")
        if role == 'toolResult': parts = [f"[tool result {m.get('toolName', '')}] " + ' '.join(parts)[:300]]
        lines.append(f'**{role}**: ' + ' '.join(x.strip() for x in parts if x).strip())
    return '\n\n'.join(lines) + '\n'

def cmd_history(a):
    sess = Session(a.name); sess.cfg
    if sess.running(): sess.request('history')
    files = sorted((sess.dir / 'history').glob('*.jsonl')) if (sess.dir / 'history').exists() else []
    if not files: print('no conversation history yet'); return

    for f in files:
        n = len([l for l in f.read_text().splitlines() if l.strip()])
        print(f'{f.name}: {n} entries, {human(f.stat().st_size)}')
        if a.transcript: print(transcript(f.read_bytes()))

def cmd_destroy(a):
    sess = Session(a.name); sess.cfg
    if not a.yes:
        if not sys.stdin.isatty(): raise CachyError('pass --yes to destroy without a prompt')
        if input(f'Destroy {a.name} with its workspace, {len(sess.checkpoints())} checkpoint(s) and history? Type the name: ') != a.name: print('kept'); return
    if sess.running():
        if not a.force: raise CachyError('session is running: stop it first or pass --force')
        cmd_stop(argparse.Namespace(name=a.name, force=False))
    d = sess.dir.resolve()
    if d.parent != HOME.resolve() or not (d / 'session.json').exists(): raise CachyError('refusing: not a session directory')
    shutil.rmtree(d); shutil.rmtree(sess.run, ignore_errors=True)
    print(f'{a.name} destroyed')

# ---------------------------------------------------------------- layer garbage collection
# Every place sessions live: this cachy home plus cachy-research's (CACHY_GC_HOMES, ':'-separated, overrides).
GC_HOMES = [Path(x) for x in os.environ.get('CACHY_GC_HOMES', f'{HOME}:/mnt/shared/AI/vm/cachy-research').split(':') if x]

def layer_refs_in_use(homes=None):
    """Layer refs named by any session (including half-created '.NAME.creating' ones) in any home. Fails closed: a
    session directory whose session.json is missing or unreadable raises, so GC never runs on a partial picture."""
    refs = set()
    for home in (GC_HOMES if homes is None else homes):
        home = Path(home)
        if not home.is_dir(): continue
        for d in sorted(home.iterdir()):
            if not d.is_dir(): continue
            try:
                cfg = json.loads((d / 'session.json').read_text())
                layers = cfg.get('layers', []) if isinstance(cfg, dict) else None
                if not isinstance(layers, list) or not all(isinstance(x, str) for x in layers): raise ValueError('bad layers')
            except (OSError, ValueError) as e:
                raise CachyError(f'cannot tell which layers {d} uses ({e.__class__.__name__}); refusing to collect layers')
            refs.update(layers)
    return refs

def cmd_gc_layers(a):
    L = _load('layers', TOP / 'm6' / 'layers.py')
    budget = size_bytes(a.budget, 'budget')
    store = L.LayerStore(Path(os.environ.get('CACHY_LAYERS_DIR', '/mnt/shared/AI/vm/cachy-layers')), LAYERS_TRUST)
    in_use = layer_refs_in_use()
    r = store.gc(sorted(in_use), budget_bytes=budget, dry_run=not a.yes)
    verb = 'removed' if a.yes else 'would remove'
    print(f'{len(in_use)} layer(s) in use by sessions (kept); {verb} {len(r["removed"])}: {", ".join(r["removed"]) or "-"}; '
          f'{human(r["remaining_bytes"])} left (budget {a.budget})' + ('' if a.yes else '; dry run, pass --yes to delete'))

def main(argv=None):
    p = argparse.ArgumentParser(prog='cachy', description=__doc__.split('\n')[1])
    p.add_argument('--version', action='version', version=f'cachy {VERSION}')
    sub = p.add_subparsers(dest='cmd', required=True)
    x = sub.add_parser('create', help='create a session from a manifest'); x.add_argument('manifest'); x.add_argument('--name')
    x = sub.add_parser('start', help='boot a session'); x.add_argument('name'); x.add_argument('--attach', action='store_true')
    x = sub.add_parser('stop', help='stop cleanly (saves history)'); x.add_argument('name'); x.add_argument('--force', action='store_true')
    x = sub.add_parser('resume', help='start if needed and open the terminal'); x.add_argument('name')
    x = sub.add_parser('shell', help='interactive terminal (Ctrl-] detaches)'); x.add_argument('name')
    x = sub.add_parser('exec', help='run a command in /workspace'); x.add_argument('name'); x.add_argument('--timeout', type=int, default=600); x.add_argument('command', nargs=argparse.REMAINDER)
    x = sub.add_parser('checkpoint', help='save workspace and history'); x.add_argument('name'); x.add_argument('-m')
    x = sub.add_parser('rollback', help='restore a checkpoint (stopped sessions)'); x.add_argument('name'); x.add_argument('id'); x.add_argument('--history', action='store_true')
    x = sub.add_parser('import', help='stage explicitly chosen host files'); x.add_argument('name'); x.add_argument('paths', nargs='+'); x.add_argument('--to')
    x = sub.add_parser('export', help='copy chosen workspace files out'); x.add_argument('name'); x.add_argument('paths', nargs='+'); x.add_argument('--out', required=True); x.add_argument('--force', action='store_true')
    sub.add_parser('list', help='list sessions')
    x = sub.add_parser('status', help='state, storage, idle cost'); x.add_argument('name'); x.add_argument('--measure', type=float); x.add_argument('--json', action='store_true')
    x = sub.add_parser('history', help='conversation history (host copy)'); x.add_argument('name'); x.add_argument('--transcript', action='store_true')
    x = sub.add_parser('destroy', help='delete a session'); x.add_argument('name'); x.add_argument('--yes', action='store_true'); x.add_argument('--force', action='store_true')
    x = sub.add_parser('gc-layers', help='delete least-recently-used layers no session uses (dry run without --yes)'); x.add_argument('--budget', default='30G'); x.add_argument('--yes', action='store_true')
    x = sub.add_parser('_supervise'); x.add_argument('name'); x.add_argument('--helper', action='store_true')
    a = p.parse_args(argv)
    if a.cmd == '_supervise': return supervise(a.name, a.helper)
    try:
        return globals()['cmd_' + a.cmd.replace('-', '_')](a) or 0
    except CachyError as e:
        print(f'cachy: {e}', file=sys.stderr); return 2

if __name__ == '__main__':
    sys.exit(main())
