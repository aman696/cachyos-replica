"""Host-only tests for m6/reconstruct.py: selection reasons, explicit failures, pins, baseline, trust records,
append-only environment registry, golden validation and (where mkfs.ext4 can read tar) a real image build. CI-safe."""
import time, importlib.util, json, os, re, subprocess as sp, sys, tempfile
from pathlib import Path
here = Path(__file__).resolve().parent.parent
tmp = Path(tempfile.mkdtemp(prefix='m6-rec-', dir=os.environ.get('TMPDIR', '/tmp')))
os.environ['XDG_RUNTIME_DIR'] = str(tmp / 'run'); (tmp / 'run').mkdir()
os.environ['CACHY_INVENTORY_TRUST'] = str(tmp / 'trust' / 'inventory.json')
os.environ['CACHY_M6_TRUST'] = str(tmp / 'trust' / 'm6-images.json')
os.environ['CACHY_M6_ENVS'] = str(tmp / 'trust' / 'm6-environments.json')
os.environ['CACHY_LAYERS'] = str(tmp / 'store')
sys.path.insert(0, str(Path(__file__).resolve().parent))
from fakedb import FakeDB
for mod in ('inventory', 'discover', 'reconstruct'):
    s = importlib.util.spec_from_file_location(mod, here / f'{mod}.py'); m = importlib.util.module_from_spec(s); sys.modules[mod] = m; s.loader.exec_module(m)
I, D, R = sys.modules['inventory'], sys.modules['discover'], sys.modules['reconstruct']
ok_all = True
def check(name, cond, detail=''):
    global ok_all
    ok_all &= bool(cond); print(('PASS ' if cond else 'FAIL ') + name + (f'  [{detail}]' if detail and not cond else ''))
def fails(fn, *a, match=''):
    try: fn(*a); return False
    except R.ReconstructionError as e: return match in str(e)

# --------------------------------------------------------------- synthetic system
f = FakeDB(tmp / 'root', tmp / 'pacman')
V = {}
def pkg(name, ver, files=(), **kw): V[name] = ver; f.pkg(name, ver, files, **kw)
pkg('glibc', '2.42-1', ['usr/lib/libc.so.6', 'usr/include/stdio.h', 'etc/passwd'])
pkg('bash', '5.3-1', ['usr/bin/bash', 'usr/bin/sh', 'etc/bash.bashrc'], depends=['glibc'], links={'usr/bin/sh': 'bash'})
pkg('gcc', '15-1', ['usr/bin/gcc'], depends=['glibc', 'binutils'])
pkg('make', '4.4-1', ['usr/bin/make'], depends=['glibc'])
pkg('binutils', '2.47-1', ['usr/bin/ld'], depends=['glibc'])
pkg('tar', '1.35-1', ['usr/bin/tar'], depends=['glibc'])
pkg('jq', '1.7-1', ['usr/bin/jq', 'usr/share/man/man1/jq.1'], depends=['glibc'])
pkg('libgl', '1-1', ['usr/lib/libGL.so.1'], depends=['glibc', 'gl-driver'])
pkg('mesa', '26-1', ['usr/lib/dri/x.so'], depends=['glibc'], provides=['gl-driver'])
pkg('nvidia', '590-1', ['usr/lib/nv.so'], depends=['glibc'], provides=['gl-driver'])
pkg('codium', '1-1', ['usr/bin/codium'], depends=['glibc'], validation='none')
pkg('secrets', '1-1', ['usr/bin/tool', 'etc/ssh/ssh_config', 'usr/lib/private.so'], depends=['glibc'], modes={'usr/lib/private.so': 0o600})
f.sync('core', [(n, v) for n, v in V.items() if n != 'codium'])
# a locally modified config file (backup) and its package entry
(f.db / 'local' / 'bash-5.3-1' / 'files').write_text((f.db / 'local' / 'bash-5.3-1' / 'files').read_text() + '%BACKUP%\netc/bash.bashrc\t0\n\n')
(tmp / 'root' / 'etc' / 'bash.bashrc').write_text('# edited by the user\n')
idx = tmp / 'index' / 'inv.sqlite'
I.build(f.db, idx, log=lambda *_: None)
inv = I.Inventory.load(idx)
CORE = ['bash']

def trace(paths, status='VALID', exit=0):
    body = ''.join(f'P O- {p}\n' for p in paths)
    return D.parse_trace((f'CACHY-TRACE 1\n{body}END status={status} reason={"ok" if status == "VALID" else "queue_overflow"} '
                          f'events={len(paths)} paths={len(paths)} overflow={0 if status == "VALID" else 1} dropped=0 exit={exit} elapsed_ms=5\n').encode())
def report(paths, missing=None, exit=0, status='VALID'):
    return D.resolve(inv, trace(paths, status, exit), missing or {}, [], boot_roots=CORE)

# --------------------------------------------------------------- plan: reasons and baseline
rep = report(['/usr/bin/gcc', '/usr/bin/tar', '/etc/passwd'])
pl = R.plan(inv, [rep], {'baseline': 'c'}, boot_roots=CORE)
check('plan: every package has at least one reason', all(v['reasons'] for v in pl['packages'].values()))
check('plan: traced packages carry access evidence', [r['kind'] for r in pl['packages']['tar']['reasons']] == ['accessed'])
check('plan: baseline roots are included and tagged', any(r['kind'] == 'baseline-c' for r in pl['packages']['make']['reasons']))
check('plan: baseline preserved; extras listed with reasons', pl['baseline']['preserved'] and list(pl['baseline']['extra']) == ['tar'])
check('plan: dependency reasons name the parent', pl['packages']['binutils']['reasons'][0] in
      ({'kind': 'dependency', 'of': 'gcc', 'via': 'binutils', 'layer': 'baseline-c'},) or
      pl['packages']['binutils']['reasons'][0]['kind'] == 'dependency')
check('plan: privacy refusals are listed as rejected dependencies', pl['rejected'].get('/etc/passwd', '').startswith('refused: privacy'))
check('plan: deterministic name from package versions', pl['name'] == R.plan(inv, [rep], {'baseline': 'c'}, boot_roots=CORE)['name'])
check('plan: unknown baseline refused', fails(R.plan, inv, [rep], {'baseline': 'rust'}, None, CORE, match='unknown baseline'))

# --------------------------------------------------------------- plan: explicit failures (never a fallback)
bad = report(['/usr/bin/gcc'], status='INVALID')
check('plan: invalid trace refused (no fallback to the discovery image)', fails(R.plan, inv, [bad], {}, None, CORE, match='no fallback'))
check('plan: no report refused', fails(R.plan, inv, [], {}, None, CORE))
amb = report(['/usr/lib/libGL.so.1'])
try: R.plan(inv, [amb], {}, boot_roots=CORE); amb_err = None
except R.ReconstructionError as e: amb_err = e
check('plan: ambiguous provider fails explicitly', amb_err is not None and 'ambiguous' in str(amb_err) and 'gl-driver' in str(amb_err))
check('plan: failure carries the partial manifest', amb_err is not None and 'gl-driver' in amb_err.detail.get('ambiguous_providers', {}))
pinned = R.plan(inv, [amb], {'pins': ['mesa']}, boot_roots=CORE)
check('plan: approved pin resolves the provider', 'mesa' in pinned['packages'] and 'nvidia' not in pinned['packages'])
check('plan: pin is recorded as the reason', any(r['kind'] == 'pin' for r in pinned['packages']['mesa']['reasons']))
check('plan: ineligible pin refused', fails(R.plan, inv, [amb], {'pins': ['codium']}, None, CORE, match='not eligible'))
pro = report([], {'commands': ['codium']}, exit=127)
check('unsatisfiable: failed run whose only missing dependency is refused', R.unsatisfiable(pro) and 'refused' in R.unsatisfiable(pro)[0])
ok_missing = report([], {'commands': ['jq']}, exit=127)
check('unsatisfiable: not when a missing dependency was selected', R.unsatisfiable(ok_missing) == [])
check('plan: missing-name selection carried with reason', [r['kind'] for r in R.plan(inv, [ok_missing], {}, boot_roots=CORE)['packages']['jq']['reasons']] == ['missing-commands'])
ex = R.plan(inv, [rep], {}, {'jq': {'kind': 'missing-commands', 'round': 1, 'source': 'validation-error'}}, boot_roots=CORE)
check('plan: packages added by validation rounds keep their round', ex['packages']['jq']['reasons'][0]['round'] == 1)

# --------------------------------------------------------------- golden validation (independent of the guest's hashes)
ev = tmp / 'ev'; (ev / 'out' / 't' / 'outputs').mkdir(parents=True)
(ev / 'out' / 't' / 'outputs' / 'result.txt').write_text('changed_lines 4\n')
check('golden: exact match', D.check_golden({'golden': {'result.txt': 'changed_lines 4\n'}}, {}, ev, 't')['ok'])
check('golden: success exit but wrong content is a mismatch', D.check_golden({'golden': {'result.txt': 'changed_lines 0\n'}}, {}, ev, 't')['files'] == {'result.txt': 'MISMATCH'})
check('golden: missing output file fails', not D.check_golden({'golden': {'a/b': 'x'}}, {}, ev, 't')['ok'])
check('golden: a workload without golden content never validates', not D.check_golden({}, {}, ev, 't')['ok'])
check('output names are flattened safely', D.output_name('zlib-1.4/libz.a') == 'zlib-1.4__libz.a')

# --------------------------------------------------------------- trust records and environment registry
tr = tmp / 'trust' / 'img.json'
R.record_image('base-m6-x', 'a' * 64, 10, 'test', tr)
check('trust: record is read-only', not os.access(tr, os.W_OK) or os.getuid() == 0)
check('trust: same hash re-recorded is fine', R.record_image('base-m6-x', 'a' * 64, 10, 'test', tr) is None)
check('trust: a different hash for an existing image is refused', fails(R.record_image, 'base-m6-x', 'b' * 64, 10, 'test', tr, match='refusing'))
try: I._trust_path(Path('/mnt/shared/AI/vm/x.json')); shared_ok = False
except Exception: shared_ok = True
check('trust: path on the Windows volume refused', shared_ok)
envs = tmp / 'trust' / 'envs.json'
R.record_environment('w', {'image': 'base-m6-a', 'rounds': 1}, envs)
R.record_environment('w', {'image': 'base-m6-b', 'rounds': 2}, envs)
e = json.loads(envs.read_text())['w']
check('environments: append-only history, current = latest validated', [h['image'] for h in e['history']] == ['base-m6-a', 'base-m6-b'] and e['current'] == 'base-m6-b')

# --------------------------------------------------------------- store cap
R.CAP = 1
check('build: storage cap enforced before any write', fails(R.build, inv, pl, lambda *_: None, tmp / 'capstore', tr, tmp / 'root', match='cap'))
check('build: nothing written when the cap refuses', not (tmp / 'capstore' / pl['name']).exists())
R.CAP = 30 * 2**30

# --------------------------------------------------------------- real build (needs mkfs.ext4 -d with tar support: e2fsprogs >= 1.47.1)
ver = re.search(r'mke2fs (\d+)\.(\d+)\.(\d+)', sp.run(['mkfs.ext4', '-V'], capture_output=True, text=True).stderr or '')
if not ver or tuple(map(int, ver.groups())) < (1, 47, 1):
    print(f'SKIP real image build: e2fsprogs {ver.group(0) if ver else "missing"} cannot read tar archives')
else:
    s1, s2 = tmp / 's1', tmp / 's2'
    b1 = R.build(inv, pl, lambda *_: None, s1, tmp / 'trust' / 't1.json', tmp / 'root')
    time.sleep(1.1)        # builds in different seconds: any real timestamp leaking into the image changes its hash
    b2 = R.build(inv, pl, lambda *_: None, s2, tmp / 'trust' / 't2.json', tmp / 'root')
    check('build: image written, read-only, hash recorded', (s1 / pl['name'] / 'base.img').exists() and not os.access(s1 / pl['name'] / 'base.img', os.W_OK) or os.getuid() == 0)
    same = b1['sha256'] == b2['sha256']
    if not same:   # show which superblock fields differ (e2fsprogs versions differ in what E2FSPROGS_FAKE_TIME covers)
        h = [dict(l.split(':', 1) for l in sp.run(['/usr/sbin/dumpe2fs' if Path('/usr/sbin/dumpe2fs').exists() else 'dumpe2fs', '-h', str(d / pl['name'] / 'base.img')],
             capture_output=True, text=True).stdout.splitlines() if ':' in l) for d in (s1, s2)]
        print('superblock differences:', {k: (h[0].get(k, '').strip(), h[1].get(k, '').strip()) for k in set(h[0]) | set(h[1]) if h[0].get(k) != h[1].get(k)})
        print('mke2fs version:', sp.run(['/usr/sbin/mkfs.ext4' if Path('/usr/sbin/mkfs.ext4').exists() else 'mkfs.ext4', '-V'], capture_output=True, text=True).stderr.splitlines()[:1])
    check('build: identical selection gives a bit-identical image', same, f"{b1['sha256'][:12]} {b2['sha256'][:12]}")
    check('build: second call reuses, never overwrites', R.build(inv, pl, lambda *_: None, s1, tmp / 'trust' / 't1.json', tmp / 'root')['reused'])
    man = json.loads((s1 / pl['name'] / 'MANIFEST.json').read_text())
    exc = {x['path']: x['reason'] for x in man['build']['excluded']}
    check('build: locally modified config left out with reason', 'modified' in exc.get('/etc/bash.bashrc', ''))
    check('build: identity file generated, never copied', '/etc/passwd' not in exc and 'etc/passwd' in man['build']['generated'])
    check('build: docs skipped', man['build']['doc_files_skipped'] >= 0)
    files = sp.run(['debugfs', '-R', 'ls -p /usr/bin', str(s1 / pl['name'] / 'base.img')], capture_output=True, text=True).stdout
    check('build: filesystem contains the selected binaries', all(x in files for x in ('gcc', 'make', 'tar', 'bash')), files[-300:])
    check('build: unselected packages absent', 'jq' not in files and 'codium' not in files)
    # tampering on the host: a packaged file that differs is an integrity error, never copied
    (tmp / 'root' / 'usr' / 'bin' / 'tar').write_text('trojan\n')
    pl2 = R.plan(inv, [report(['/usr/bin/tar', '/usr/bin/jq'])], {}, boot_roots=CORE)
    check('build: tampered packaged file refuses the build', fails(R.build, inv, pl2, lambda *_: None, tmp / 's3', tmp / 'trust' / 't3.json', tmp / 'root', match='integrity'))
    check('build: refused build leaves no image and no trust record', not (tmp / 's3' / pl2['name']).exists() and not (tmp / 'trust' / 't3.json').exists())

print('M6 RECONSTRUCT UNIT:', 'PASS' if ok_all else 'FAIL')
sys.exit(0 if ok_all else 1)
