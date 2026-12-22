"""Files on the host: sizes, hashes, atomic writes, sparse copies, and loading a module by its path."""
import hashlib, importlib.util, os, re, subprocess as sp
from pathlib import Path

from .settings import CachyError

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

def copy_sparse(src, dst):
    sp.run(['cp', '--sparse=always', '--reflink=auto', str(src), str(dst)], check=True)
