"""Build a synthetic pacman database (local + sync) and a matching fake root for host-only tests."""
import gzip, hashlib, io, os, tarfile
from pathlib import Path


class FakeDB:
    def __init__(self, root: Path, db: Path):
        self.root, self.db = Path(root), Path(db)

    def pkg(self, name, version, files=(), depends=(), provides=(), optdepends=(), validation='pgp', links=None, modes=None, write=True):
        d = self.db / 'local' / f'{name}-{version}'; d.mkdir(parents=True, exist_ok=True)
        sec = lambda k, v: f'%{k}%\n' + ''.join(x + '\n' for x in v) + '\n' if v else ''
        (d / 'desc').write_text(sec('NAME', [name]) + sec('VERSION', [version]) + sec('SIZE', ['1048576']) +
                                sec('VALIDATION', [validation]) + sec('DEPENDS', depends) + sec('PROVIDES', provides) +
                                sec('OPTDEPENDS', optdepends))
        dirs = sorted({'/'.join(f.split('/')[:i]) + '/' for f in files for i in range(1, f.count('/') + 1)})
        (d / 'files').write_text(sec('FILES', dirs + list(files)))
        lines = ['#mtree', '/set type=file uid=0 gid=0 mode=644']
        for dd in dirs: lines.append(f'./{dd.rstrip("/")} type=dir mode=755')
        for f in files:
            if links and f in links:
                lines.append(f'./{f} type=link link={links[f]}'); continue
            data = f'{name}:{f}\n'.encode(); mode = (modes or {}).get(f, 0o644)
            lines.append(f'./{f} mode={mode:o} size={len(data)} sha256digest={hashlib.sha256(data).hexdigest()}')
            if write: (self.root / f).parent.mkdir(parents=True, exist_ok=True); (self.root / f).write_bytes(data)
        (d / 'mtree').write_bytes(gzip.compress(('\n'.join(lines) + '\n').encode()))

    def sync(self, repo, names):
        (self.db / 'sync').mkdir(parents=True, exist_ok=True)
        buf = io.BytesIO()
        with tarfile.open(fileobj=buf, mode='w') as tf:
            for n, v in names:
                data = f'%NAME%\n{n}\n\n%VERSION%\n{v}\n\n'.encode()
                ti = tarfile.TarInfo(f'{n}-{v}/desc'); ti.size = len(data); tf.addfile(ti, io.BytesIO(data))
        (self.db / 'sync' / f'{repo}.db').write_bytes(gzip.compress(buf.getvalue()))
