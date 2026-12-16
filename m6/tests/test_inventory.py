"""Host-only unit tests for m6/inventory.py on a synthetic pacman database (no real db, no root, CI-safe)."""
import gzip, hashlib, importlib.util, io, json, os, shutil, sys, tarfile, tempfile, time
from pathlib import Path

here = Path(__file__).resolve().parent.parent
tmp = Path(tempfile.mkdtemp(prefix='m6-unit-', dir=os.environ.get('TMPDIR', '/tmp')))
os.environ['XDG_RUNTIME_DIR'] = str(tmp / 'run'); (tmp / 'run').mkdir()
os.environ['CACHY_INVENTORY_TRUST'] = str(tmp / 'trust' / 'inventory.json')
opens = []
sys.addaudithook(lambda ev, a: opens.append(str(a[0])) if ev in ('open', 'os.listdir', 'os.scandir') and a and isinstance(a[0], (str, bytes, os.PathLike)) else None)
spec = importlib.util.spec_from_file_location('inventory', here / 'inventory.py')
I = importlib.util.module_from_spec(spec); sys.modules['inventory'] = I; spec.loader.exec_module(I)

ok_all = True
def check(name, cond, detail=''):
    global ok_all
    ok_all &= bool(cond); print(('PASS ' if cond else 'FAIL ') + name + (f'  [{detail}]' if detail and not cond else ''))

# ------------------------------------------------------------------ synthetic system
ROOT = tmp / 'sysroot'          # pretend filesystem root
DB = tmp / 'pacman'             # pretend /var/lib/pacman

def pkg(name, version, files=(), depends=(), provides=(), optdepends=(), backup=(), validation='pgp', install=False,
        links=None, modes=None, write=True, desc_extra=''):
    d = DB / 'local' / f'{name}-{version}'; d.mkdir(parents=True, exist_ok=True)
    sec = lambda k, v: f'%{k}%\n' + ''.join(x + '\n' for x in v) + '\n' if v else ''
    (d / 'desc').write_text(sec('NAME', [name]) + sec('VERSION', [version]) + sec('SIZE', ['1000']) +
                            sec('VALIDATION', [validation]) + sec('DEPENDS', depends) + sec('PROVIDES', provides) +
                            sec('OPTDEPENDS', optdepends) + desc_extra)
    dirs = sorted({'/'.join(f.split('/')[:i]) + '/' for f in files for i in range(1, f.count('/') + 1)})
    (d / 'files').write_text(sec('FILES', dirs + list(files)) + sec('BACKUP', [f'{b}\tdeadbeef' for b in backup]))
    lines = ['#mtree', '/set type=file uid=0 gid=0 mode=644', './.PKGINFO size=1 sha256digest=00']
    for dd in dirs: lines.append(f'./{dd.rstrip("/")} type=dir mode=755')
    for f in files:
        mode = (modes or {}).get(f, 0o644)
        if links and f in links:
            lines.append(f'./{f} type=link link={links[f]}')
            if write: (ROOT / f).parent.mkdir(parents=True, exist_ok=True); os.symlink(links[f], ROOT / f)
            continue
        data = f'{name}:{f}\n'.encode()
        esc = f.replace(' ', '\\040')
        lines.append(f'./{esc} mode={mode:o} size={len(data)} sha256digest={hashlib.sha256(data).hexdigest()}')
        if write: (ROOT / f).parent.mkdir(parents=True, exist_ok=True); (ROOT / f).write_bytes(data)
    (d / 'mtree').write_bytes(gzip.compress(('\n'.join(lines) + '\n').encode()))
    if install: (d / 'install').write_text('post_install() { :; }\n')
    return d

def sync_db(repo, names, compress='gz'):
    (DB / 'sync').mkdir(parents=True, exist_ok=True)
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode='w') as tf:
        for n, v in names:
            data = f'%NAME%\n{n}\n\n%VERSION%\n{v}\n\n'.encode()
            ti = tarfile.TarInfo(f'{n}-{v}/desc'); ti.size = len(data); tf.addfile(ti, io.BytesIO(data))
    raw = buf.getvalue()
    if compress == 'gz': raw = gzip.compress(raw)
    else:
        from compression import zstd; raw = zstd.compress(raw)
    (DB / 'sync' / f'{repo}.db').write_bytes(raw)

pkg('glibc', '2.42-1', ['usr/lib/libc.so.6', 'usr/include/stdio.h'], provides=['libc.so=6-64'])
pkg('bash', '5.3.20-3', ['usr/bin/bash', 'usr/bin/sh', 'etc/bash.bashrc'], depends=['glibc>=2.40', 'readline'],
    provides=['sh'], backup=['etc/bash.bashrc'], links={'usr/bin/sh': 'bash'})
pkg('dash', '0.5.12-1', ['usr/bin/dash'], depends=['glibc'], provides=['sh'])
pkg('readline', '8.3-1', ['usr/lib/libreadline.so.8'], depends=['glibc', 'ncurses'])
pkg('ncurses', '6.5-3', ['usr/lib/libncursesw.so.6'], depends=['glibc'])
pkg('gcc', '15.2.1-1', ['usr/bin/gcc', 'usr/bin/cc'], depends=['glibc>=2.42', 'binutils>=2.40', 'libmpc'],
    optdepends=['lib32-gcc-libs: for 32-bit'], install=True)
pkg('binutils', '2.47-4', ['usr/bin/ld', 'usr/bin/as'], depends=['glibc', 'zlib-provider'])
pkg('libmpc', '1.3.1-2', ['usr/lib/libmpc.so.3'], depends=['glibc'])
pkg('zlib', '1:1.3.1-2', ['usr/lib/libz.so.1', 'usr/include/zlib.h'], depends=['glibc'], provides=['zlib-provider=1.3'])
pkg('zlib-ng-compat', '2.3.3-1', ['usr/lib/libz-ng.so'], depends=['glibc'], provides=['zlib-provider=2.3'])
pkg('make', '4.4.1-2', ['usr/bin/make'], depends=['glibc', 'guile>=3'], optdepends=['gdb: debugging'])
pkg('guile', '3.0.10-1', ['usr/lib/libguile.so'], depends=['glibc'])
pkg('oldlib', '1.0-1', ['usr/lib/libold.so'], depends=['glibc<2.0'])          # unsatisfiable versioned dep
pkg('gdb', '16.1-1', ['usr/bin/gdb'], depends=['glibc'])
pkg('aurtool', '0.1-1', ['usr/bin/aurtool'], depends=['glibc'], validation='none')
pkg('chatgpt-bin', '1.0-1', ['usr/bin/chatgpt'], depends=['glibc'])
pkg('openssh', '10.0-1', ['usr/bin/ssh', 'etc/ssh/sshd_config', 'var/lib/sshd/x'], depends=['glibc'])
pkg('sudo', '1.9-1', ['usr/bin/sudo', 'etc/sudoers'], depends=['glibc'], modes={'usr/bin/sudo': 0o4111})
pkg('spaced', '1-1', ['usr/share/doc/a b.txt'], depends=['glibc'])
pkg('dup-a', '1-1', ['usr/share/common/file'], depends=['glibc'])
pkg('dup-b', '1-1', ['usr/share/common/file'], depends=['glibc'], write=False)
official = [(n, v) for n, v in [('glibc', '2.42-1'), ('bash', '5.3.20-3'), ('dash', '0.5.12-1'), ('readline', '8.3-1'),
            ('ncurses', '6.5-3'), ('gcc', '15.2.1-1'), ('binutils', '2.47-4'), ('libmpc', '1.3.1-2'), ('zlib', '1:1.3.1-2'),
            ('zlib-ng-compat', '2.3.3-1'), ('make', '4.4.1-2'), ('guile', '3.0.10-1'), ('oldlib', '1.0-1'), ('gdb', '16.1-1'),
            ('openssh', '10.0-1'), ('sudo', '1.9-1'), ('spaced', '1-1'), ('dup-a', '1-1'), ('dup-b', '1-1')]]
sync_db('core', official[:8], 'gz')
sync_db('extra', official[8:], 'zst')
sync_db('openai-chatgpt', [('chatgpt-bin', '1.0-1')], 'gz')
(DB / 'local' / 'ALPM_DB_VERSION').write_text('9\n')

# ------------------------------------------------------------------ vercmp (expected values from pacman's vercmp)
cases = [('1.0', '1.0', 0), ('1.0', '1.0a', 1), ('1.0a', '1.0', -1), ('1.0', '1.0.1', -1), ('1.0-1', '1.0-2', -1),
         ('1:1.0', '2.0', 1), ('1.0alpha', '1.0', -1), ('1.0', '1.0.a', -1), ('1.0..1', '1.0.1', 1), ('1.0', '1.0-1', 0),
         ('2.3.3-2', '2.3.3-2.1', -1), ('1.0rc1', '1.0', -1), ('1.001', '1.1', 0), ('r123.abc', 'r124.abc', -1),
         ('0:1.0', '1.0', 0), ('1.0.', '1.0', 1)]
bad = [(a, b, w, I.vercmp(a, b)) for a, b, w in cases if I.vercmp(a, b) != w]
check(f'vercmp agrees with pacman on {len(cases)} cases', not bad, bad)
check('parse_dep: versioned, virtual, optdepend description', I.parse_dep('glibc>=2.40') == ('glibc', '>=', '2.40')
      and I.parse_dep('sh') == ('sh', None, None) and I.parse_dep('gdb: debugging') == ('gdb', None, None))

# ------------------------------------------------------------------ build + audit
out = tmp / 'index' / 'inventory.sqlite'
n_open = len(opens)
st = I.build(DB, out, log=lambda *_: None)
check('build parses all 21 packages', st['packages'] == 21 and st['parsed'] == 21, st)
bad_reads = [p for p in opens[n_open:] if not (p.startswith(str(DB)) or p.startswith(str(tmp / 'run')) or
             p.startswith(str(tmp / 'index')) or p.startswith(str(tmp / 'trust')) or p == '/proc/mounts' or p.startswith(sys.prefix) or p.startswith(sys.base_prefix))]
check('read audit: build opened nothing outside the pacman db, staging and index', not bad_reads, bad_reads[:5])
check('read audit: nothing under sysroot was read during build', not any(p.startswith(str(ROOT)) for p in opens[n_open:]))
inv = I.Inventory.load(out)

# ------------------------------------------------------------------ ownership
check('owner of a regular file', inv.owners('/usr/bin/gcc') == ['gcc'])
check('owner of a symlink', inv.owners('/usr/bin/sh') == ['bash'] and inv.file('/usr/bin/sh')[0][2] == 'l')
check('directories are shared, not owned', inv.owners('/usr/bin') == [] and len(inv.owners('/usr/bin', include_dirs=True)) > 5)
check('unowned path', inv.owners('/usr/bin/nonexistent') == [])
check('mtree escapes decoded (space in name)', inv.owners('/usr/share/doc/a b.txt') == ['spaced'])
check('ambiguous ownership detected', inv.ambiguous_ownership() == [('/usr/share/common/file', 'dup-a,dup-b')]
      or [(p, ','.join(sorted(o.split(',')))) for p, o in inv.ambiguous_ownership()] == [('/usr/share/common/file', 'dup-a,dup-b')])
check('basename index: header and command', [p for p, _ in inv.which('zlib.h')] == ['/usr/include/zlib.h']
      and inv.which('make') == [('/usr/bin/make', 'make')])
check('scriptlet flag', inv.pkgs['gcc']['has_install'] and not inv.pkgs['make']['has_install'])
check('backup files recorded', '/etc/bash.bashrc' in inv.pkgs['bash']['backup'])
check('repos from gzip and zstd sync dbs', inv.pkgs['glibc']['repos'] == ['core'] and inv.pkgs['zlib']['repos'] == ['extra'])

# ------------------------------------------------------------------ eligibility (separate from ownership)
check('official signed package eligible', inv.package_eligibility('gcc')[0])
check('foreign package ineligible', not inv.package_eligibility('aurtool')[0] and 'foreign' in inv.package_eligibility('aurtool')[1])
check('third-party repo ineligible', not inv.package_eligibility('chatgpt-bin')[0] and 'third-party' in inv.package_eligibility('chatgpt-bin')[1])
for path, mode, want in [('/etc/ssh/sshd_config', 0o644, False), ('/etc/sudoers', 0o440, False), ('/var/lib/sshd/x', 0o644, False),
                         ('/home/user/.bashrc', 0o644, False), ('/etc/shadow', 0o600, False), ('/usr/bin/sudo', 0o4111, False),
                         ('/usr/lib/x.key', 0o644, False), ('/usr/../etc/shadow', 0o644, False), ('usr/bin/gcc', 0o755, False), ('/usr/bin/gcc', 0o755, True), ('/etc/bash.bashrc', 0o644, True)]:
    check(f'path eligibility {path} -> {want}', I.Inventory.path_eligibility(path, mode)[0] == want, I.Inventory.path_eligibility(path, mode))

# ------------------------------------------------------------------ graph: versions, providers, optional, ambiguity
r = inv.closure(['gcc'])
check('closure of gcc: ambiguous virtual provider NOT chosen automatically', r.packages == sorted(['gcc', 'glibc', 'binutils', 'libmpc'])
      and r.ambiguous.get('zlib-provider') == ['zlib', 'zlib-ng-compat'] and any('zlib-provider' in u for u in r.unresolved), (r.packages, r.unresolved))
r = inv.closure(['gcc'], prefer=['zlib'])
check('ambiguous provider resolved only by explicit preference', 'zlib' in r.packages and 'zlib-ng-compat' not in r.packages and not r.unresolved, r.packages)
check('versioned provide satisfies versioned dep', inv.satisfiers('zlib-provider>=2') == ['zlib-ng-compat'])
check('unversioned provide does not satisfy versioned dep', inv.satisfiers('sh>=1') == [])
check('virtual name with two providers is ambiguous', inv.satisfiers('sh') == ['bash', 'dash'] and inv.closure(['sh']).ambiguous == {'sh': ['bash', 'dash']})
r = inv.closure(['sh', 'bash'])
check('ambiguous dependency satisfied when another edge selects a provider', 'bash' in r.packages and 'dash' not in r.packages and not r.ambiguous, r.__dict__)
check('exact name preferred over providers', inv.satisfiers('zlib') == ['zlib'])
check('epoch handled in versioned dep', inv.satisfiers('zlib>=1:1.0') == ['zlib'] and inv.satisfiers('zlib>=2:0') == [])
check('already-selected provider reused', inv.closure(['zlib-ng-compat', 'binutils']).packages.count('zlib') == 0)
r = inv.closure(['make'])
check('optional deps not followed by default', 'gdb' not in r.packages)
check('optional dep followed when requested', 'gdb' in inv.closure(['make'], optional=['gdb']).packages)
check('unsatisfiable versioned dep reported', any('glibc<2.0' in u for u in inv.closure(['oldlib']).unresolved))
check('ineligible package excluded from closure', inv.closure(['aurtool']).ineligible.get('aurtool', '').startswith('foreign'))

# ------------------------------------------------------------------ discovery suggestions cannot override policy
s = inv.accept_suggestions(paths=['/usr/bin/gcc', '/etc/ssh/sshd_config', '/usr/bin/aurtool', '/usr/bin/chatgpt',
                                  '/home/user/.ssh/id_ed25519', '/etc/../etc/shadow', 'relative', '/usr/share/common/file'],
                           names=['make', 'aurtool', 'no-such-pkg'])
check('suggestion: owned eligible path accepted', 'gcc' in s['accepted'] and 'make' in s['accepted'])
check('suggestion: privacy path refused even though owned', 'privacy' in s['refused'].get('/etc/ssh/sshd_config', ''))
check('suggestion: foreign/third-party refused', '/usr/bin/aurtool' in s['refused'] and '/usr/bin/chatgpt' in s['refused'] and 'aurtool' in s['refused'])
check('suggestion: unknown, relative and traversal paths discarded', {'/home/user/.ssh/id_ed25519', '/etc/../etc/shadow', 'relative', 'no-such-pkg'} <= set(s['unknown']))
check('suggestion: ambiguous ownership reported and refused (no first-pick)', s['ambiguous'].get('/usr/share/common/file') == ['dup-a', 'dup-b']
      and 'ambiguous ownership' in s['refused'].get('/usr/share/common/file', ''), s['refused'])
check('suggestion: nothing refused/unknown/ambiguous was accepted', set(s['accepted']) == {'gcc', 'make'}, s['accepted'])
s2 = inv.accept_suggestions(paths=['/usr/share/common/file'], selected=['dup-b'])
check('suggestion: ambiguous ownership resolved by other evidence', s2['accepted'] == ['dup-b'] and s2['resolved'] == {'/usr/share/common/file': 'dup-b'}, s2)
s3 = inv.accept_suggestions(paths=['/usr/share/common/file'], selected=['dup-a', 'dup-b'])
check('suggestion: two owners both selected -> still refused', s3['accepted'] == [] and '/usr/share/common/file' in s3['refused'], s3)

# ------------------------------------------------------------------ integrity record on the Linux filesystem
tf = Path(os.environ['CACHY_INVENTORY_TRUST'])
rec = json.loads(tf.read_text()).get(str(out.resolve()), {})
check('trust record written for the index (sha256, size), file read-only', len(rec.get('sha256', '')) == 64 and rec['bytes'] == out.stat().st_size
      and (tf.stat().st_mode & 0o222) == 0, rec)
bad_idx = tmp / 'index' / 'tampered.sqlite'; shutil.copyfile(out, bad_idx)
try: I.Inventory.load(bad_idx); check('index without a trust record refused', False)
except I.IntegrityError: check('index without a trust record refused', True)
I.build(DB, bad_idx, log=lambda *_: None)
raw = bytearray(bad_idx.read_bytes()); raw[len(raw) // 2] ^= 0xFF; bad_idx.write_bytes(bytes(raw))
try: I.Inventory.load(bad_idx); check('tampered index refused', False)
except I.IntegrityError: check('tampered index refused', True)
st_t = I.build(DB, bad_idx, previous=bad_idx, log=lambda *_: None)
check('tampered previous index is not patched: full rebuild instead', st_t['parsed'] == st_t['packages'], st_t)
check('rebuilt index loads again', I.Inventory.load(bad_idx).owners('/usr/bin/gcc') == ['gcc'])
for where in ('/mnt/shared/AI/vm/trust.json', '/mnt/shared/x/../AI/t.json'):
    try: I.read_trust(Path(where)); check(f'trust record on the shared volume refused ({where})', False)
    except I.IntegrityError: check(f'trust record on the shared volume refused ({where})', True)

# ------------------------------------------------------------------ mtree verification
v = inv.verify('bash', root=ROOT)
check('verify: intact package', v['ok'] == 3 and not v['mismatch'] and not v['missing'], v)
(ROOT / 'usr/bin/gcc').write_bytes(b'tampered\n'); os.remove(ROOT / 'usr/bin/cc')
v = inv.verify('gcc', root=ROOT)
check('verify: tampered file and missing file detected', v['mismatch'] == ['/usr/bin/gcc'] and v['missing'] == ['/usr/bin/cc'], v)
os.remove(ROOT / 'usr/bin/sh'); os.symlink('dash', ROOT / 'usr/bin/sh')
check('verify: wrong symlink target detected', inv.verify('bash', root=ROOT)['mismatch'] == ['/usr/bin/sh'])
n_v = len(opens)
v = inv.verify('openssh', root=ROOT)
vr = opens[n_v:]
check('verify: privacy-policy files are skipped, never read', len(v['skipped']) == 2 and v['ok'] == 1
      and not any(p.endswith(('sshd_config', 'var/lib/sshd/x')) for p in vr), (v, vr))
check('verify: reads only files the index lists for the package', vr == [str(ROOT / 'usr/bin/ssh')], vr)

# ------------------------------------------------------------------ incremental update and diff
out2 = tmp / 'index' / 'inventory2.sqlite'
I.build(DB, out2, log=lambda *_: None)
time.sleep(0.01)
shutil.rmtree(DB / 'local' / 'make-4.4.1-2')
pkg('make', '4.4.1-3', ['usr/bin/make'], depends=['glibc', 'guile>=3'], write=False)
pkg('cmake', '4.1-1', ['usr/bin/cmake'], depends=['glibc'], write=False)
shutil.rmtree(DB / 'local' / 'oldlib-1.0-1')
st2 = I.build(DB, out2, previous=out2, log=lambda *_: None)
check('incremental: only changed packages re-parsed', st2['parsed'] == 2 and st2['reused'] == 19, st2)
out3 = tmp / 'index' / 'inventory3.sqlite'
I.build(DB, out3, log=lambda *_: None)
dump = lambda p: (sorted(I.sqlite3.connect(p).execute('SELECT * FROM packages').fetchall()),
                  sorted(I.sqlite3.connect(p).execute('SELECT * FROM files').fetchall(), key=repr))
check('incremental result identical to a full rebuild', dump(out2) == dump(out3))
m0 = out2.stat().st_mtime_ns
st4 = I.build(DB, out2, previous=out2, log=lambda *_: None)
check('incremental: nothing changed -> nothing parsed or written', st4['parsed'] == 0 and not st4['written'] and out2.stat().st_mtime_ns == m0, st4)
sync_db('extra', [x for x in official[8:] if x[0] != 'gdb'], 'zst')      # gdb disappears from its repo
st5 = I.build(DB, out2, previous=out2, log=lambda *_: None)
check('incremental: sync db change re-evaluates repos without re-parsing', st5['parsed'] == 0 and st5['written']
      and not I.Inventory.load(out2).package_eligibility('gdb')[0], st5)
sync_db('extra', official[8:], 'zst'); I.build(DB, out2, previous=out2, log=lambda *_: None)
d = I.diff(inv, I.Inventory.load(out2), layers={'core': ['glibc', 'bash'], 'c': ['gcc', 'make', 'guile'], 'misc': ['oldlib']})
check('diff: added, removed, upgraded', d['added'] == ['cmake'] and d['removed'] == ['oldlib'] and d['upgraded'] == {'make': ('4.4.1-2', '4.4.1-3')}, d)
check('diff: only affected layers are stale', d['stale_layers'] == {'c': ['make'], 'misc': ['oldlib']}, d['stale_layers'])

# ------------------------------------------------------------------ storage policy
try:
    I.require_storage(Path('/mnt/shared/AI/vm/cachy-index/x.sqlite')); shared_ok = True
except I.StorageError as e: shared_ok = 'not mounted' in str(e)
check('storage: /mnt/shared target either valid or refused as unmounted (never redirected)', shared_ok)
check('CLI owner works', I.main(['--index', str(out), 'owner', '/usr/bin/gcc']) == 0 and I.main(['--index', str(out), 'owner', '/nope']) == 1)

shutil.rmtree(tmp, ignore_errors=True)
print('M6 INVENTORY UNIT:', 'PASS' if ok_all else 'FAIL')
sys.exit(0 if ok_all else 1)
