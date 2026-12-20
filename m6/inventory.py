"""M6.1 package inventory: ownership, dependency graph, providers, eligibility, mtree verification, diff.

Reads only pacman's database (local/*/{desc,files,mtree,install}, sync/*.db) and, for verification, files
that the database says a package owns. Never runs pacman, package scriptlets or project code. No root.

Library use:   inv = Inventory.load(db_path)          # sqlite index built by `build`
CLI:           inventory.py build  [--db-root R] [--out F]       full or incremental (reuses unchanged packages)
               inventory.py owner  PATH...                        like `pacman -Qo`, offline
               inventory.py closure [--optional N,..] ROOT...     dependency closure with provider choices
               inventory.py which  NAME                           basename -> owning packages (headers, commands)
               inventory.py verify PKG...                         compare owned files with mtree
               inventory.py diff   OLD NEW [--layers F]           package changes and stale layers
               inventory.py stats
"""
from __future__ import annotations
import argparse, gzip, hashlib, io, json, os, re, sqlite3, stat, sys, tarfile, time
from dataclasses import dataclass, field
from pathlib import Path

SCHEMA_VERSION = 1
BUILDER = f'cachy-inventory/{SCHEMA_VERSION}'
DEFAULT_DB_ROOT = Path('/var/lib/pacman')
SHARED = Path('/mnt/shared')
DEFAULT_OUT = Path(os.environ.get('CACHY_INDEX', '/mnt/shared/AI/vm/cachy-index/inventory.sqlite'))
STAGING = Path(os.environ.get('XDG_RUNTIME_DIR', '/tmp')) / 'cachy-staging'      # tmpfs, bounded by the runtime dir quota
# Integrity record for the index: on btrfs /home (never on the Windows volume), read-only file.
TRUST_FILE = Path(os.environ.get('CACHY_INVENTORY_TRUST', Path.home() / 'cachyos-replica' / 'trust' / 'inventory.json'))
UNTRUSTED_FS = {'fuseblk', 'ntfs', 'ntfs3', 'vfat', 'exfat', 'msdos', 'fuse'}


class StorageError(RuntimeError): pass


class IntegrityError(RuntimeError): pass


def _fs_type(path: Path) -> str:
    AUDIT.allowed_files.add('/proc/mounts')
    best, typ = '', '?'
    for line in _read_bytes(Path('/proc/mounts')).decode().splitlines():
        f = line.split()
        mnt = f[1].replace('\\040', ' ')
        if (str(path) == mnt or str(path).startswith(mnt.rstrip('/') + '/')) and len(mnt) > len(best): best, typ = mnt, f[2]
    return typ


def _trust_path(trust: Path) -> Path:
    trust = Path(trust).resolve()
    if SHARED == trust or SHARED in trust.parents or _fs_type(trust) in UNTRUSTED_FS:
        raise IntegrityError(f'trust record {trust} must be on the Linux filesystem, not on a shared/Windows volume')
    return trust


def read_trust(trust: Path = None) -> dict:
    t = _trust_path(trust or TRUST_FILE)
    AUDIT.allowed_files.add(str(t))
    try: return json.loads(_read_bytes(t))
    except FileNotFoundError: return {}


def write_trust(index: Path, sha: str, size: int, extra: dict, trust: Path = None):
    """Atomically replace the record for `index` in the read-only trust file."""
    t = _trust_path(trust or TRUST_FILE)
    rec = read_trust(t)
    rec[str(Path(index).resolve())] = {'sha256': sha, 'bytes': size, **extra}
    t.parent.mkdir(parents=True, exist_ok=True)
    tmp = t.with_name(t.name + f'.tmp{os.getpid()}')
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, 'w') as f: json.dump(rec, f, indent=1, sort_keys=True); f.flush(); os.fsync(f.fileno())
    os.chmod(tmp, 0o444)
    os.replace(tmp, t)


def forget_trust(index: Path, trust: Path = None):
    t = _trust_path(trust or TRUST_FILE); rec = read_trust(t)
    if rec.pop(str(Path(index).resolve()), None) is None: return
    tmp = t.with_name(t.name + f'.tmp{os.getpid()}')
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, 'w') as f: json.dump(rec, f, indent=1, sort_keys=True); f.flush(); os.fsync(f.fileno())
    os.chmod(tmp, 0o444); os.replace(tmp, t)


def read_verified(index: Path, trust: Path = None) -> bytes:
    """Read the index once into memory and check it against its trust record (no check/use race)."""
    index = Path(index).resolve()
    rec = read_trust(trust).get(str(index))
    if rec is None: raise IntegrityError(f'no trust record for {index}; rebuild the inventory')
    data = _read_bytes(index)
    if len(data) != rec['bytes'] or hashlib.sha256(data).hexdigest() != rec['sha256']:
        raise IntegrityError(f'{index} does not match its trust record; refusing to use it (rebuild with --full)')
    return data


def require_storage(target: Path):
    """Large artifacts go to /mnt/shared/AI/vm (uncompressed NTFS). Never fall back to the Linux disk."""
    target = Path(target).resolve()
    if SHARED in target.parents:
        AUDIT.allowed_files.add('/proc/mounts')
        mounts = {l.split()[1]: l.split()[2] for l in _read_bytes(Path('/proc/mounts')).decode().splitlines()}
        if str(SHARED) not in mounts: raise StorageError(f'{SHARED} is not mounted; refusing to fall back to the Linux disk')
        probe = target.parent
        while not probe.exists(): probe = probe.parent
        try:
            attr = int.from_bytes(os.getxattr(probe, 'system.ntfs_attrib_be'), 'big')
            if attr & 0x800: raise StorageError(f'{probe} is NTFS-compressed (attribute {attr:#x}); new files there can corrupt')
        except OSError: pass                                                      # not ntfs-3g: no attribute
    return target

# Repositories whose packages may enter an image (decision 3: no foreign/AUR; third-party repos also excluded).
OFFICIAL_REPOS = frozenset({'core', 'extra', 'multilib', 'cachyos', 'cachyos-core-znver4', 'cachyos-extra-znver4',
                            'cachyos-znver4', 'cachyos-v3', 'cachyos-core-v3', 'cachyos-extra-v3', 'cachyos-v4',
                            'cachyos-core-v4', 'cachyos-extra-v4'})

# Privacy policy for paths. Applies regardless of ownership or discovery suggestions.
NEVER_PREFIXES = ('home/', 'root/', 'srv/', 'mnt/', 'media/', 'run/', 'tmp/', 'proc/', 'sys/', 'dev/', 'boot/',
                  'var/lib/', 'var/log/', 'var/cache/', 'var/spool/', 'var/tmp/', 'var/mail/', 'var/db/',
                  'etc/ssh/', 'etc/NetworkManager/', 'etc/wireguard/', 'etc/ufw/', 'etc/greetd/', 'etc/sudoers',
                  'etc/pacman.d/gnupg/', 'etc/pacman.d/mirrorlist', 'etc/cron', 'etc/systemd/', 'etc/polkit-1/rules.d/',
                  'usr/lib/modules/', 'usr/lib/firmware/')
NEVER_NAMES = re.compile(r'(^|/)(shadow|gshadow|passwd|group|subuid|subgid|machine-id|hostname|hosts|fstab|crypttab|'
                         r'resolv\.conf|adjtime|localtime|ssh_host_[^/]*|.*\.(key|pem|p12|pfx))-?$')

_DEP_RE = re.compile(r'^([^<>=]+)(?:(<=|>=|=|<|>)(.+))?$')


# ---------------------------------------------------------------- version comparison (alpm_pkg_vercmp)

def _rpmvercmp(a: str, b: str) -> int:
    if a == b: return 0
    i = j = 0
    while i < len(a) and j < len(b):
        pi, pj = i, j
        while i < len(a) and not a[i].isalnum(): i += 1
        while j < len(b) and not b[j].isalnum(): j += 1
        if i >= len(a) or j >= len(b): break
        if (i - pi) != (j - pj): return -1 if (i - pi) < (j - pj) else 1     # separator lengths differ
        si, sj = i, j
        if a[i].isdigit():
            while i < len(a) and a[i].isdigit(): i += 1
            while j < len(b) and b[j].isdigit(): j += 1
            isnum = True
        else:
            while i < len(a) and a[i].isalpha(): i += 1
            while j < len(b) and b[j].isalpha(): j += 1
            isnum = False
        sa, sb = a[si:i], b[sj:j]
        if not sb:                      # segment types differ
            return 1 if isnum else -1
        if isnum:
            sa, sb = sa.lstrip('0'), sb.lstrip('0')
            if len(sa) != len(sb): return 1 if len(sa) > len(sb) else -1
        if sa != sb: return 1 if sa > sb else -1
    # one or both exhausted (alpm: compare trailing separators/alpha)
    ra, rb = a[i:], b[j:]
    if not ra and not rb: return 0
    if (not ra and not rb[:1].isalpha()) or ra[:1].isalpha(): return -1
    return 1


def _split_evr(v: str):
    epoch, rest = ('0', v)
    if ':' in v:
        e, rest = v.split(':', 1)
        epoch = e if e.isdigit() else '0'
    ver, rel = (rest.rsplit('-', 1) + [None])[:2] if '-' in rest else (rest, None)
    return epoch, ver, rel


def vercmp(a: str, b: str) -> int:
    """Same ordering as pacman's vercmp(8)."""
    if a == b: return 0
    ea, va, ra = _split_evr(a); eb, vb, rb = _split_evr(b)
    r = _rpmvercmp(ea, eb) or _rpmvercmp(va, vb)
    if r == 0 and ra is not None and rb is not None: r = _rpmvercmp(ra, rb)
    return r


def parse_dep(dep: str):
    """'glibc>=2.38' -> ('glibc', '>=', '2.38'); 'sh' -> ('sh', None, None). Optdepend descriptions are stripped."""
    dep = dep.split(': ', 1)[0].strip()
    m = _DEP_RE.match(dep)
    if not m: raise ValueError(f'bad dependency {dep!r}')
    return m.group(1), m.group(2), m.group(3)


def version_satisfies(have: str, op: str | None, want: str | None) -> bool:
    if op is None: return True
    c = vercmp(have, want)
    return {'=': c == 0, '>=': c >= 0, '<=': c <= 0, '>': c > 0, '<': c < 0}[op]


# ---------------------------------------------------------------- read audit: every file read goes through here

class ReadAudit:
    def __init__(self):
        self.allowed_roots: list[str] = []
        self.allowed_files: set[str] = set()
        self.log: list[str] = []
        self.violations: list[str] = []

    def allow_root(self, p): self.allowed_roots.append(str(Path(p)).rstrip('/') + '/')

    def check(self, p: str):
        p = str(p)
        self.log.append(p)
        if p in self.allowed_files or any(p.startswith(r) for r in self.allowed_roots): return
        self.violations.append(p)
        raise PermissionError(f'inventory read outside policy: {p}')


AUDIT = ReadAudit()


def _read_bytes(p: Path) -> bytes:
    AUDIT.check(str(p))
    with open(p, 'rb') as f: return f.read()


def _listdir(p: Path):
    AUDIT.check(str(p) + '/')
    return sorted(os.listdir(p))


# ---------------------------------------------------------------- parsing

def parse_sections(text: str) -> dict[str, list[str]]:
    out, key = {}, None
    for line in text.splitlines():
        if len(line) > 2 and line[0] == '%' and line[-1] == '%':
            key = line[1:-1]; out.setdefault(key, [])
        elif line and key: out[key].append(line)
        elif not line: key = None
    return out


_MTREE_ESC = re.compile(rb'\\([0-7]{3})')


def parse_mtree(raw: bytes) -> dict[str, dict]:
    """Returns {abs_path: {type, mode, size, sha256, link}} for entries with a path (not .PKGINFO etc.)."""
    data = gzip.decompress(raw) if raw[:2] == b'\x1f\x8b' else raw
    defaults: dict[str, str] = {}
    out = {}
    for line in data.split(b'\n'):
        if not line or line.startswith(b'#'): continue
        parts = line.split(b' ')
        if parts[0] == b'/set':
            for kv in parts[1:]:
                k, _, v = kv.partition(b'='); defaults[k.decode()] = v.decode()
            continue
        if parts[0] == b'/unset':
            for k in parts[1:]: defaults.pop(k.decode(), None)
            continue
        name = _MTREE_ESC.sub(lambda m: bytes([int(m.group(1), 8)]), parts[0]).decode('utf-8', 'surrogateescape')
        if not name.startswith('./'): continue
        rel = name[2:]
        if rel.startswith('.') and '/' not in rel: continue          # .PKGINFO, .BUILDINFO, .MTREE, .INSTALL
        a = dict(defaults)
        for kv in parts[1:]:
            k, _, v = kv.partition(b'=')
            a[k.decode()] = _MTREE_ESC.sub(lambda m: bytes([int(m.group(1), 8)]), v).decode('utf-8', 'surrogateescape')
        out['/' + rel] = {'type': a.get('type', 'file'), 'mode': int(a.get('mode', '644'), 8),
                          'size': int(a['size']) if 'size' in a else None, 'sha256': a.get('sha256digest'),
                          'link': a.get('link')}
    return out


@dataclass
class Package:
    name: str
    version: str
    dirname: str
    base: str = ''
    arch: str = ''
    size: int = 0
    reason: int = 0                  # 0 explicit, 1 dependency
    validation: list = field(default_factory=list)
    packager_repo_hint: str = ''
    depends: list = field(default_factory=list)
    optdepends: list = field(default_factory=list)   # [(dep, description)]
    provides: list = field(default_factory=list)
    conflicts: list = field(default_factory=list)
    replaces: list = field(default_factory=list)
    backup: dict = field(default_factory=dict)       # abs path -> md5
    has_install: bool = False
    repos: list = field(default_factory=list)        # sync repos carrying this name and version
    fp: str = ''

    def meta(self):
        return {k: getattr(self, k) for k in ('base', 'arch', 'size', 'reason', 'validation', 'depends', 'optdepends',
                                              'provides', 'conflicts', 'replaces', 'backup', 'has_install', 'repos')}


def _fingerprint(d: Path) -> str:
    h = hashlib.sha256()
    for n in ('desc', 'files', 'mtree', 'install'):
        try:
            st = os.stat(d / n); h.update(f'{n}:{st.st_size}:{st.st_mtime_ns};'.encode())
        except FileNotFoundError: h.update(f'{n}:-;'.encode())
    return h.hexdigest()[:32]


def read_package(d: Path, with_mtree=True):
    desc = parse_sections(_read_bytes(d / 'desc').decode('utf-8', 'surrogateescape'))
    files = parse_sections(_read_bytes(d / 'files').decode('utf-8', 'surrogateescape'))
    one = lambda k, dflt='': (desc.get(k) or [dflt])[0]
    p = Package(name=one('NAME'), version=one('VERSION'), dirname=d.name, base=one('BASE'), arch=one('ARCH'),
                size=int(one('SIZE', '0')), reason=int(one('REASON', '0')), validation=desc.get('VALIDATION', []),
                depends=desc.get('DEPENDS', []), provides=desc.get('PROVIDES', []),
                conflicts=desc.get('CONFLICTS', []), replaces=desc.get('REPLACES', []),
                has_install=(d / 'install').exists(), fp=_fingerprint(d))
    if not p.name or not p.version: raise ValueError(f'{d}: desc without NAME/VERSION')
    for od in desc.get('OPTDEPENDS', []):
        dep, _, why = od.partition(': '); p.optdepends.append((dep.strip(), why.strip()))
    for b in files.get('BACKUP', []):
        path, _, md5 = b.rpartition('\t'); p.backup['/' + path] = md5
    entries = []
    for f in files.get('FILES', []):
        entries.append('/' + f.rstrip('/') if f.endswith('/') else '/' + f)
    isdir = {('/' + f.rstrip('/')) for f in files.get('FILES', []) if f.endswith('/')}
    mt = parse_mtree(_read_bytes(d / 'mtree')) if with_mtree and (d / 'mtree').exists() else {}
    rows = []
    for path in entries:
        m = mt.get(path)
        if path in isdir: kind = 'd'
        elif m and m['type'] == 'link': kind = 'l'
        else: kind = 'f'
        rows.append((path, kind, m['mode'] if m else None, m['size'] if m else None,
                     bytes.fromhex(m['sha256']) if m and m['sha256'] else None, m['link'] if m else None))
    return p, rows


def _sync_fingerprint(sync_dir: Path) -> str:
    h = hashlib.sha256()
    if sync_dir.is_dir():
        for n in _listdir(sync_dir):
            if n.endswith('.db'):
                st = os.stat(sync_dir / n); h.update(f'{n}:{st.st_size}:{st.st_mtime_ns};'.encode())
    return h.hexdigest()[:32]


def read_sync_repos(sync_dir: Path) -> dict[str, set]:
    """{(name, version) -> {repo,...}} from sync/*.db (tar, gzip or zstd)."""
    out: dict[tuple, set] = {}
    if not sync_dir.is_dir(): return out
    for n in _listdir(sync_dir):
        if not n.endswith('.db'): continue
        raw = _read_bytes(sync_dir / n)
        try:
            if raw[:4] == b'\x28\xb5\x2f\xfd':
                from compression import zstd
                raw = zstd.decompress(raw)
            tf = tarfile.open(fileobj=io.BytesIO(raw), mode='r:*')
        except Exception as e:
            raise ValueError(f'sync db {n}: {e}')
        repo = n[:-3]
        for m in tf:
            if not m.isfile() or not m.name.endswith('/desc'): continue
            d = parse_sections(tf.extractfile(m).read().decode('utf-8', 'surrogateescape'))
            out.setdefault((d['NAME'][0], d['VERSION'][0]), set()).add(repo)
            out.setdefault((d['NAME'][0], None), set()).add(repo)
    return out


# ---------------------------------------------------------------- index (sqlite)

DDL = """
CREATE TABLE info(key TEXT PRIMARY KEY, value TEXT);
CREATE TABLE packages(name TEXT PRIMARY KEY, version TEXT, dirname TEXT, fp TEXT, meta TEXT);
CREATE TABLE files(path TEXT, pkg TEXT, kind TEXT, mode INT, size INT, sha256 BLOB, link TEXT, base TEXT);
"""
IDX = """
CREATE INDEX files_path ON files(path);
CREATE INDEX files_pkg ON files(pkg);
CREATE INDEX files_base ON files(base);
"""


def build(db_root=DEFAULT_DB_ROOT, out=DEFAULT_OUT, previous: Path | None = None, with_mtree=True, log=print, trust=None):
    """Build the index in tmpfs staging, then publish atomically to `out` (on /mnt/shared by policy).
    With `previous`: unchanged (fingerprint) packages are kept by patching a copy of it; if neither the local nor the
    sync db changed, nothing is written."""
    db_root, out = Path(db_root), Path(out)
    AUDIT.allow_root(db_root)
    t0 = time.perf_counter()
    local = db_root / 'local'
    names = [n for n in _listdir(local) if n != 'ALPM_DB_VERSION']
    names_set = set(names)
    out = require_storage(out)
    sync_fp = _sync_fingerprint(db_root / 'sync')
    prev, pinfo = {}, {}
    prev_bytes = None
    AUDIT.allow_root(out.parent)
    if previous: AUDIT.allow_root(Path(previous).resolve().parent)
    if previous and Path(previous).exists():
        try:
            prev_bytes = read_verified(previous, trust)
        except IntegrityError as e:
            log(f'inventory: previous index not trusted ({e}); doing a full build'); previous = None
    if previous and prev_bytes is not None:
        try:
            pconn = sqlite3.connect(':memory:'); pconn.deserialize(prev_bytes)
            pinfo = dict(pconn.execute('SELECT key, value FROM info'))
            if pinfo.get('schema') == str(SCHEMA_VERSION) and pinfo.get('mtree') == str(int(with_mtree)):
                prev = {r[0]: (r[1], r[2]) for r in pconn.execute('SELECT dirname, fp, name FROM packages')}
            pconn.close()
        except sqlite3.DatabaseError:
            prev = {}
    fps = {dn: _fingerprint(local / dn) for dn in names}
    changed = [dn for dn in names if dn not in prev or prev[dn][0] != fps[dn]]
    removed = [dn for dn in prev if dn not in names_set]
    if prev and not changed and not removed and pinfo.get('sync_fp') == sync_fp:
        dt = time.perf_counter() - t0
        log(f'inventory: {len(names)} packages unchanged ({dt:.2f} s); {out} kept')
        return {'packages': len(names), 'parsed': 0, 'reused': len(names), 'seconds': dt, 'bytes': out.stat().st_size,
                'written': False}
    sync = read_sync_repos(db_root / 'sync')
    STAGING.mkdir(mode=0o700, exist_ok=True)
    tmp = STAGING / f'{out.name}.{os.getpid()}'
    tmp.unlink(missing_ok=True)
    if prev:                                    # patch a copy of the (verified) previous index
        tmp.write_bytes(prev_bytes)
        conn = sqlite3.connect(tmp)
        conn.executescript('PRAGMA journal_mode=OFF; PRAGMA synchronous=OFF;')
        for dn in removed + [d for d in changed if d in prev]:
            name = prev[dn][1]
            conn.execute('DELETE FROM files WHERE pkg=?', (name,)); conn.execute('DELETE FROM packages WHERE name=?', (name,))
        for name, version, meta in conn.execute('SELECT name, version, meta FROM packages').fetchall():
            m = json.loads(meta); r = sorted(sync.get((name, version), ()))
            if m.get('repos') != r:
                m['repos'] = r; conn.execute('UPDATE packages SET meta=? WHERE name=?', (json.dumps(m), name))
    else:
        conn = sqlite3.connect(tmp)
        conn.executescript('PRAGMA journal_mode=OFF; PRAGMA synchronous=OFF;' + DDL + IDX)
    parsed = 0
    for dn in changed:
        p, rows = read_package(local / dn, with_mtree)
        p.repos = sorted(sync.get((p.name, p.version), ()))
        conn.execute('INSERT INTO packages VALUES (?,?,?,?,?)', (p.name, p.version, p.dirname, p.fp, json.dumps(p.meta())))
        conn.executemany('INSERT INTO files VALUES (?,?,?,?,?,?,?,?)',
                         [(r[0], p.name, *r[1:], r[0].rsplit('/', 1)[-1]) for r in rows])
        parsed += 1
    reused = len(names) - parsed
    conn.executemany('INSERT OR REPLACE INTO info VALUES (?,?)', [('schema', str(SCHEMA_VERSION)), ('builder', BUILDER),
                     ('db_root', str(db_root)), ('built', time.strftime('%Y-%m-%dT%H:%M:%S%z')),
                     ('mtree', str(int(with_mtree))), ('sync_fp', sync_fp)])
    conn.commit(); conn.close()
    staged = tmp.read_bytes(); sha = hashlib.sha256(staged).hexdigest()     # hashed in tmpfs, before NTFS
    out.parent.mkdir(parents=True, exist_ok=True)
    part = out.with_name(out.name + '.part')
    with open(part, 'wb') as f: f.write(staged); f.flush(); os.fsync(f.fileno())
    tmp.unlink(); del staged
    os.replace(part, out)
    write_trust(out, sha, out.stat().st_size, {'builder': BUILDER, 'built': time.strftime('%Y-%m-%dT%H:%M:%S%z'),
                                              'packages': len(names)}, trust)
    dt = time.perf_counter() - t0
    log(f'inventory: {len(names)} packages ({parsed} parsed, {reused} reused, {len(removed)} removed) in {dt:.2f} s -> {out} '
        f'({out.stat().st_size / 2**20:.1f} MiB)')
    return {'packages': len(names), 'parsed': parsed, 'reused': reused, 'removed': len(removed), 'seconds': dt,
            'bytes': out.stat().st_size, 'written': True}


# ---------------------------------------------------------------- queries

@dataclass
class Resolution:
    packages: list
    why: dict                       # pkg -> (parent or 'root'/'optional', dependency string)
    unresolved: list                # dependency strings with no satisfying installed package
    ambiguous: dict                 # dependency -> [candidates]; chosen first
    ineligible: dict                # pkg -> reason (excluded from the result, with its subtree)


class Inventory:
    def __init__(self, conn: sqlite3.Connection):
        self.conn = conn
        self.pkgs: dict[str, dict] = {}
        for name, version, dirname, fp, meta in conn.execute('SELECT * FROM packages'):
            m = json.loads(meta); m.update(name=name, version=version, dirname=dirname, fp=fp)
            self.pkgs[name] = m
        self.providers: dict[str, list] = {}       # virtual name -> [(pkg, provided version or None)]
        for n, m in self.pkgs.items():
            self.providers.setdefault(n, []).append((n, m['version']))
            for pv in m['provides']:
                pn, op, ver = parse_dep(pv)
                self.providers.setdefault(pn, []).append((n, ver if op == '=' else None))

    @classmethod
    def load(cls, path=DEFAULT_OUT, trust=None):
        """Load an index only after its sha256 matches the trust record on btrfs."""
        AUDIT.allow_root(Path(path).resolve().parent)
        data = read_verified(path, trust)
        conn = sqlite3.connect(':memory:'); conn.deserialize(data)
        return cls(conn)

    # ownership ---------------------------------------------------------
    def owners(self, path: str, include_dirs=False) -> list[str]:
        q = 'SELECT pkg FROM files WHERE path=?' + ('' if include_dirs else " AND kind!='d'")
        return sorted({r[0] for r in self.conn.execute(q, (path.rstrip('/') or '/',))})

    def file(self, path: str):
        return self.conn.execute('SELECT path, pkg, kind, mode, size, sha256, link FROM files WHERE path=? AND kind!=\'d\'',
                                 (path,)).fetchall()

    def files_of(self, pkg: str, kinds='fl'):
        return [r for r in self.conn.execute('SELECT path, kind, mode, size, sha256, link FROM files WHERE pkg=? ORDER BY path',
                                             (pkg,)) if r[1] in kinds]

    def which(self, basename: str) -> list[tuple]:
        return self.conn.execute("SELECT path, pkg FROM files WHERE base=? AND kind!='d' ORDER BY path", (basename,)).fetchall()

    def ambiguous_ownership(self) -> list[tuple]:
        return self.conn.execute("SELECT path, group_concat(pkg) FROM files WHERE kind!='d' GROUP BY path "
                                 "HAVING count(*) > 1 ORDER BY path").fetchall()

    # symlinks (index data only; the host filesystem is not consulted) ----
    def _links(self):
        if not hasattr(self, '_linkmap'):
            self._linkmap = {p: t for p, t in self.conn.execute("SELECT path, link FROM files WHERE kind='l' AND link IS NOT NULL")}
        return self._linkmap

    def resolve_path(self, path: str, max_hops=40) -> str | None:
        """Resolve symlinks in `path` component by component using the index (like realpath, offline).
        Returns None for loops or malformed input."""
        if not path.startswith('/') or '\0' in path: return None
        links = self._links(); parts = [c for c in path.split('/') if c]; out = []; hops = 0
        while parts:
            c = parts.pop(0)
            if c == '.': continue
            if c == '..':
                if out: out.pop()
                continue
            cur = '/' + '/'.join(out + [c])
            t = links.get(cur)
            if t is None: out.append(c); continue
            hops += 1
            if hops > max_hops: return None
            if t.startswith('/'): out = []
            parts = [x for x in t.split('/') if x] + parts
        return '/' + '/'.join(out)

    def symlinks_to(self, target: str) -> list[tuple]:
        """Index symlinks whose fully resolved target is `target`: [(link path, owner)]."""
        if not hasattr(self, '_rev'):
            rev = {}
            for link, pkg in self.conn.execute("SELECT path, pkg FROM files WHERE kind='l'"):
                r = self.resolve_path(link)
                if r: rev.setdefault(r, []).append((link, pkg))
            self._rev = rev
        return sorted(self._rev.get(target, []))

    def candidates(self, kind: str, name: str) -> list[str]:
        """Package files that would satisfy a missing `kind` named `name` (offline `pkgfile`)."""
        q = lambda sql, *a: [r[0] for r in self.conn.execute(sql, a)]
        if kind == 'commands':
            return q("SELECT path FROM files WHERE kind!='d' AND path IN (?, ?)", '/usr/bin/' + name, '/usr/sbin/' + name)
        if kind == 'headers':
            base = name.rsplit('/', 1)[-1]
            exact = q("SELECT path FROM files WHERE kind!='d' AND path=?", '/usr/include/' + name)
            if exact: return exact                        # the compiler's default search path wins
            return [p for p in q("SELECT path FROM files WHERE base=? AND kind!='d'", base)
                    if (p.startswith('/usr/include/') or '/include/' in p) and p.endswith('/' + name)]
        if kind == 'libraries':
            return q("SELECT path FROM files WHERE kind!='d' AND path IN (?, ?)", f'/usr/lib/lib{name}.so', f'/usr/lib/lib{name}.a')
        if kind == 'sonames':
            return q("SELECT path FROM files WHERE kind!='d' AND path=?", '/usr/lib/' + name)
        if kind == 'python_modules':
            return q("SELECT path FROM files WHERE kind!='d' AND (path GLOB ? OR path GLOB ? OR path GLOB ? OR path GLOB ?)",
                     f'/usr/lib/python3.[0-9]*/site-packages/{name}/__init__.py', f'/usr/lib/python3.[0-9]*/site-packages/{name}.py',
                     f'/usr/lib/python3.[0-9]*/site-packages/{name}.cpython-*.so', f'/usr/lib/python3.[0-9]*/lib-dynload/{name}.cpython-*.so')
        if kind == 'node_modules':
            d = name if name.startswith('/usr/lib/node_modules/') else '/usr/lib/node_modules/' + name
            return q("SELECT path FROM files WHERE kind!='d' AND path=?", d.rstrip('/') + '/package.json')
        if kind == 'pkgconfig':
            return q("SELECT path FROM files WHERE kind!='d' AND path IN (?, ?)", f'/usr/lib/pkgconfig/{name}.pc', f'/usr/share/pkgconfig/{name}.pc')
        raise ValueError(f'unknown kind {kind}')

    # eligibility (separate from ownership) ------------------------------
    def package_eligibility(self, name: str) -> tuple[bool, str]:
        m = self.pkgs.get(name)
        if m is None: return False, 'not installed'
        if not m['repos']: return False, 'foreign (not in any sync repository)'
        if not set(m['repos']) & OFFICIAL_REPOS: return False, f'third-party repository ({",".join(m["repos"])})'
        if 'pgp' not in m['validation']: return False, f'not signature-validated at install ({",".join(m["validation"]) or "none"})'
        return True, 'official, signed'

    @staticmethod
    def path_eligibility(path: str, mode: int | None = None) -> tuple[bool, str]:
        rel = path.lstrip('/')
        if not path.startswith('/') or '\0' in path or any(c in ('..', '.', '') for c in rel.split('/')):
            return False, 'malformed path'
        for p in NEVER_PREFIXES:
            if rel == p.rstrip('/') or rel.startswith(p): return False, f'privacy policy: {p}'
        if NEVER_NAMES.search(rel): return False, 'privacy policy: identity/secret file'
        if mode is not None and not (mode & 0o004) and not stat.S_ISDIR(mode): return False, 'not world-readable (needs root)'
        return True, 'ok'

    # dependency resolution ---------------------------------------------
    def satisfiers(self, dep: str) -> list[str]:
        name, op, want = parse_dep(dep)
        out = []
        for pkg, provided in self.providers.get(name, []):
            if op is None: out.append(pkg)
            elif pkg == name and version_satisfies(self.pkgs[pkg]['version'], op, want): out.append(pkg)
            elif pkg != name and provided is not None and version_satisfies(provided, op, want): out.append(pkg)
        return sorted(set(out), key=lambda p: (p != name, p))

    def closure(self, roots, optional=(), respect_eligibility=True, prefer=()) -> Resolution:
        """Full dependency closure. `optional` names optdepends to follow (only when the parent is selected).
        Provider choice: exact name, else a provider already selected, else one named in `prefer`. Otherwise the
        dependency is NOT resolved automatically: it is reported in `ambiguous` and `unresolved`."""
        seen: list[str] = []; sel = set(); why = {}; unresolved = []; ambiguous = {}; inel = {}
        opt = set(optional); pref = set(prefer)
        from collections import deque
        todo = deque((r, 'root') for r in roots)
        deferred = []
        while todo or deferred:
            if not todo:                       # ambiguous deps: satisfied only if another edge selected a candidate
                for dep, parent, cands in deferred:
                    if not any(c in sel for c in cands):
                        ambiguous[dep] = cands
                        unresolved.append(f'{dep} (needed by {parent}; ambiguous: {", ".join(cands)})')
                deferred = []; break
            dep, parent = todo.popleft()
            cands = self.satisfiers(dep)
            if not cands: unresolved.append(f'{dep} (needed by {parent})'); continue
            pick = next((c for c in cands if c in sel), None)
            if pick is None:
                if len(cands) == 1 or parse_dep(dep)[0] in cands: pick = cands[0]
                else:
                    pick = next((c for c in cands if c in pref), None)
                    if pick is None:
                        deferred.append((dep, parent, cands)); continue
            if pick in sel or pick in inel: continue
            if respect_eligibility:
                ok, reason = self.package_eligibility(pick)
                if not ok: inel[pick] = reason; continue
            sel.add(pick); seen.append(pick); why[pick] = (parent, dep)
            m = self.pkgs[pick]
            todo += [(d, pick) for d in m['depends']]
            todo += [(d, f'{pick} (optional)') for d, _ in m['optdepends'] if parse_dep(d)[0] in opt]
        return Resolution(sorted(seen), why, unresolved, ambiguous, inel)

    def installed_size(self, names) -> int:
        return sum(self.pkgs[n]['size'] for n in names)

    # discovery suggestions: never override policy -----------------------
    def accept_suggestions(self, paths=(), names=(), selected=()) -> dict:
        """Map guest-reported paths / package names to packages. Unknown paths are discarded; paths or packages
        that fail eligibility are refused with the reason. The guest can never widen what policy allows.
        A path with several owners is never resolved by picking one: it is accepted only if exactly one of its
        owners is already chosen (`selected`, or by unambiguous evidence in this call); otherwise it is refused."""
        acc, refused, unknown, amb, resolved = set(), {}, [], {}, {}
        pending = []
        for p in paths:
            if not isinstance(p, str) or not p.startswith('/') or '\0' in p or '/../' in p + '/':
                unknown.append(p); continue
            rows = self.file(p)
            if not rows: unknown.append(p); continue
            ok, why = self.path_eligibility(p, rows[0][3])
            if not ok: refused[p] = why; continue
            owners = sorted({r[1] for r in rows})
            if len(owners) > 1: pending.append((p, owners)); continue
            ok, why = self.package_eligibility(owners[0])
            if ok: acc.add(owners[0])
            else: refused[p] = f'{owners[0]}: {why}'
        for n in names:
            if not isinstance(n, str) or n not in self.pkgs: unknown.append(n); continue
            ok, why = self.package_eligibility(n)
            if ok: acc.add(n)
            else: refused[n] = why
        known = acc | set(selected)
        for p, owners in pending:
            amb[p] = owners
            hits = [o for o in owners if o in known and self.package_eligibility(o)[0]]
            if len(hits) == 1: acc.add(hits[0]); resolved[p] = hits[0]
            else: refused[p] = f'ambiguous ownership ({", ".join(owners)}); not chosen automatically'
        return {'accepted': sorted(acc), 'refused': refused, 'unknown': unknown, 'ambiguous': amb, 'resolved': resolved}

    # mtree verification -------------------------------------------------
    def verify(self, pkg: str, root='/') -> dict:
        """Hash every regular file of `pkg` under `root` and compare with mtree. Reads only paths the index lists for
        `pkg`, and only if they pass the path privacy policy (others are reported as skipped, never read)."""
        ok, bad, missing, skipped, nohash = [], [], [], [], []
        rootp = Path(root)
        for path, kind, mode, size, sha, link in self.files_of(pkg):
            e, why = self.path_eligibility(path, mode)
            if not e: skipped.append((path, why)); continue
            real = rootp / path.lstrip('/')
            AUDIT.allowed_files.add(str(real))
            try:
                st = os.lstat(real)
            except FileNotFoundError: missing.append(path); continue
            except PermissionError: skipped.append((path, 'permission denied')); continue
            if kind == 'l':
                (ok if stat.S_ISLNK(st.st_mode) and os.readlink(real) == link else bad).append(path); continue
            if not stat.S_ISREG(st.st_mode): bad.append(path); continue
            if sha is None: nohash.append(path); continue
            try: data = _read_bytes(real)
            except PermissionError: skipped.append((path, 'permission denied')); continue
            (ok if hashlib.sha256(data).digest() == sha and (size is None or len(data) == size) else bad).append(path)
        return {'ok': len(ok), 'mismatch': bad, 'missing': missing, 'skipped': skipped, 'no_hash': nohash}


# ---------------------------------------------------------------- diff

def diff(old: Inventory, new: Inventory, layers: dict | None = None) -> dict:
    a, b = old.pkgs, new.pkgs
    added = sorted(set(b) - set(a)); removed = sorted(set(a) - set(b))
    changed = sorted(n for n in set(a) & set(b) if a[n]['version'] != b[n]['version'] or a[n]['fp'] != b[n]['fp'])
    upgraded = {n: (a[n]['version'], b[n]['version']) for n in changed}
    stale = {}
    if layers:
        hit = set(changed) | set(removed)
        for layer, members in layers.items():
            s = sorted(hit & set(members))
            if s: stale[layer] = s
    return {'added': added, 'removed': removed, 'upgraded': upgraded, 'stale_layers': stale}


# ---------------------------------------------------------------- CLI

def main(argv=None):
    ap = argparse.ArgumentParser(prog='inventory.py', description=__doc__.split('\n')[0])
    ap.add_argument('--index', default=str(DEFAULT_OUT))
    sub = ap.add_subparsers(dest='cmd', required=True)
    b = sub.add_parser('build'); b.add_argument('--db-root', default=str(DEFAULT_DB_ROOT)); b.add_argument('--full', action='store_true')
    o = sub.add_parser('owner'); o.add_argument('paths', nargs='+')
    c = sub.add_parser('closure'); c.add_argument('roots', nargs='+'); c.add_argument('--optional', default='')
    c.add_argument('--json', action='store_true')
    w = sub.add_parser('which'); w.add_argument('name')
    v = sub.add_parser('verify'); v.add_argument('pkgs', nargs='+')
    d = sub.add_parser('diff'); d.add_argument('old'); d.add_argument('new'); d.add_argument('--layers')
    sub.add_parser('stats')
    a = ap.parse_args(argv)
    idx = Path(a.index)
    if a.cmd == 'build':
        build(a.db_root, idx, previous=None if a.full else idx); return 0
    inv = Inventory.load(idx)
    if a.cmd == 'owner':
        rc = 0
        for p in a.paths:
            o = inv.owners(p)
            if o: print(f'{p} is owned by ' + ', '.join(f'{x} {inv.pkgs[x]["version"]}' for x in o))
            else: print(f'error: No package owns {p}'); rc = 1
        return rc
    if a.cmd == 'closure':
        r = inv.closure(a.roots, [x for x in a.optional.split(',') if x])
        if a.json: print(json.dumps(r.__dict__, indent=1)); return 0
        for n in r.packages: print(n, inv.pkgs[n]['version'], 'via', r.why[n][0], f'({r.why[n][1]})')
        print(f'# {len(r.packages)} packages, {inv.installed_size(r.packages) / 2**30:.2f} GiB; unresolved {r.unresolved}; '
              f'ambiguous {r.ambiguous}; ineligible {r.ineligible}', file=sys.stderr)
        return 0
    if a.cmd == 'which':
        for path, pkg in inv.which(a.name): print(path, pkg)
        return 0
    if a.cmd == 'verify':
        AUDIT.allow_root('/usr/lib/python3')  # nothing else
        for p in a.pkgs:
            r = inv.verify(p)
            print(p, f"ok={r['ok']} mismatch={len(r['mismatch'])} missing={len(r['missing'])} skipped={len(r['skipped'])} no_hash={len(r['no_hash'])}")
            for x in r['mismatch'][:20]: print('  MISMATCH', x)
        return 0
    if a.cmd == 'diff':
        lay = json.loads(Path(a.layers).read_text()) if a.layers else None
        print(json.dumps(diff(Inventory.load(a.old), Inventory.load(a.new), lay), indent=1)); return 0
    if a.cmd == 'stats':
        n_files = inv.conn.execute("SELECT count(*) FROM files WHERE kind!='d'").fetchone()[0]
        el = [n for n in inv.pkgs if inv.package_eligibility(n)[0]]
        print(json.dumps({'packages': len(inv.pkgs), 'eligible': len(el), 'owned_files': n_files,
                          'scriptlets': sum(m['has_install'] for m in inv.pkgs.values()),
                          'ambiguous_paths': len(inv.ambiguous_ownership())}, indent=1))
        return 0


if __name__ == '__main__':
    sys.exit(main())
