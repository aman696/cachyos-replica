"""The session store on the host: configuration, state, conversation history and checkpoints. Asks the supervisor of a running session."""
import json, os, re, shutil, socket, time
from pathlib import Path

from .files import allocated, atomic_write, copy_sparse, sha256_file
from .settings import HOME, NAME_RE, RUNTIME, CachyError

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
    def failure(self, supervisor_pid):
        '''Why a supervisor that has already ended did not start the session.'''
        try: s = json.loads((self.run / 'state.json').read_text())
        except (OSError, ValueError): s = {}
        if s.get('supervisor_pid') != supervisor_pid: s = {}
        return {'error': 'the supervisor ended early', **s, 'state': 'failed'}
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
