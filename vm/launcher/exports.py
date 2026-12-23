"""Exports: the strict parser of what the guest sends (untrusted), and writing checked files to the user's folder."""
import base64, hashlib, os, re, shutil, threading, time
from pathlib import Path

from .settings import FILE_NAME, CachyError

EXPORT_MAX_FILE, EXPORT_MAX_TOTAL = 64 * 2**20, 256 * 2**20
HISTORY_MAX = 32 * 2**20
# above what xfer.py sends: empty files and refusals cost the guest nothing, but the host inodes and memory
EXPORT_MAX_FILES, EXPORT_MAX_REFUSED = 2048, 512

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
                if len(files) >= EXPORT_MAX_FILES: raise ValueError(f'more than {EXPORT_MAX_FILES} files')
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
                if len(refused) >= EXPORT_MAX_REFUSED: raise ValueError(f'more than {EXPORT_MAX_REFUSED} refused names')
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
