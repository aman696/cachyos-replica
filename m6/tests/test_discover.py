"""Host-only tests for m6/discover.py: strict parsing of untrusted guest exports and resolution policy. CI-safe."""
import importlib.util, json, os, shutil, sys, tempfile
from pathlib import Path
here = Path(__file__).resolve().parent.parent
tmp = Path(tempfile.mkdtemp(prefix='m6-disc-', dir=os.environ.get('TMPDIR', '/tmp')))
os.environ['XDG_RUNTIME_DIR'] = str(tmp / 'run'); (tmp / 'run').mkdir()
os.environ['CACHY_INVENTORY_TRUST'] = str(tmp / 'trust' / 'inventory.json')
sys.path.insert(0, str(Path(__file__).resolve().parent))
from fakedb import FakeDB
for mod in ('inventory', 'discover'):
    s = importlib.util.spec_from_file_location(mod, here / f'{mod}.py'); m = importlib.util.module_from_spec(s); sys.modules[mod] = m; s.loader.exec_module(m)
I, D = sys.modules['inventory'], sys.modules['discover']
ok_all = True
def check(name, cond, detail=''):
    global ok_all
    ok_all &= bool(cond); print(('PASS ' if cond else 'FAIL ') + name + (f'  [{detail}]' if detail and not cond else ''))
def raises(fn, *a):
    try: fn(*a); return False
    except D.TraceError: return True

# --------------------------------------------------------------- synthetic system
f = FakeDB(tmp / 'root', tmp / 'pacman')
f.pkg('glibc', '2.42-1', ['usr/lib/libc.so.6', 'usr/include/stdio.h', 'etc/passwd'])
f.pkg('bash', '5.3-1', ['usr/bin/bash', 'usr/bin/sh'], depends=['glibc'], links={'usr/bin/sh': 'bash'})
f.pkg('gcc', '15-1', ['usr/bin/gcc', 'usr/bin/cc'], depends=['glibc', 'binutils'], links={'usr/bin/cc': 'gcc'})
f.pkg('binutils', '2.47-1', ['usr/bin/ld'], depends=['glibc', 'zlib'])
f.pkg('zlib', '1.3-1', ['usr/lib/libz.so.1.3', 'usr/lib/libz.so.1', 'usr/include/zlib.h'], depends=['glibc'], links={'usr/lib/libz.so.1': 'libz.so.1.3'})
f.pkg('python', '3.14-1', ['usr/bin/python3', 'usr/lib/python3.14/json/__init__.py'], depends=['glibc'])
f.pkg('jq', '1.7-1', ['usr/bin/jq'], depends=['glibc'])
f.pkg('libyaml', '0.2-1', ['usr/include/yaml.h', 'usr/lib/libyaml-0.so.2'], depends=['glibc'])
f.pkg('python-attrs', '25-1', ['usr/lib/python3.14/site-packages/attrs/__init__.py'], depends=['python'])
f.pkg('semver', '7-1', ['usr/lib/node_modules/semver/package.json'], depends=['glibc'])
f.pkg('hdr-a', '1-1', ['usr/include/dup.h'], depends=['glibc'])
f.pkg('hdr-b', '1-1', ['usr/include/sub/dup.h', 'usr/lib/libdup.so'], depends=['glibc'])
f.pkg('dup-a', '1-1', ['usr/share/common/file'], depends=['glibc'])
f.pkg('dup-b', '1-1', ['usr/share/common/file'], depends=['glibc'], write=False)
f.pkg('alias-pkg', '1-1', ['usr/bin/python'], depends=['python'], links={'usr/bin/python': 'python3'})
f.pkg('codium-bin', '1-1', ['usr/bin/codium'], depends=['glibc'], validation='none')
f.pkg('openssh', '10-1', ['etc/ssh/ssh_config', 'usr/bin/ssh'], depends=['glibc'])
names = ['glibc', 'bash', 'gcc', 'binutils', 'zlib', 'python', 'jq', 'libyaml', 'python-attrs', 'semver', 'hdr-a', 'hdr-b',
         'dup-a', 'dup-b', 'alias-pkg', 'openssh']
vers = {'glibc': '2.42-1', 'bash': '5.3-1', 'gcc': '15-1', 'binutils': '2.47-1', 'zlib': '1.3-1', 'python': '3.14-1', 'jq': '1.7-1',
        'libyaml': '0.2-1', 'python-attrs': '25-1', 'semver': '7-1', 'hdr-a': '1-1', 'hdr-b': '1-1', 'dup-a': '1-1', 'dup-b': '1-1',
        'alias-pkg': '1-1', 'openssh': '10-1'}
f.sync('core', [(n, vers[n]) for n in names])
idx = tmp / 'index' / 'inv.sqlite'
I.build(f.db, idx, log=lambda *_: None)
inv = I.Inventory.load(idx)

def trace(paths, status='VALID', reason='ok', overflow=0, dropped=0, exit=0, header='CACHY-TRACE 1', npaths=None):
    body = ''.join(f'P {fl} {p}\n' for p, fl in paths)
    n = len(paths) if npaths is None else npaths
    return (f'{header}\n{body}END status={status} reason={reason} events={n * 2} paths={n} overflow={overflow} '
            f'dropped={dropped} exit={exit} elapsed_ms=12\n').encode()

good = [('/usr/bin/gcc', 'OX'), ('/usr/lib/libc.so.6', 'O-'), ('/usr/include/stdio.h', 'O-'), ('/usr/lib/libz.so.1.3', 'O-'),
        ('/usr/bin/python3', 'OX'), ('/etc/passwd', 'O-'), ('/workspace/proj/main.c', 'O-'), ('/tmp/x.h', 'O-'),
        ('/usr/share/common/file', 'O-'), ('/usr/lib/not-owned.so', 'O-'), ('/usr/bin/codium', 'OX'), ('/etc/ssh/ssh_config', 'O-')]

# --------------------------------------------------------------- parse_trace (untrusted)
t = D.parse_trace(trace(good))
check('valid trace parsed', t['valid'] and len(t['paths']) == len(good) and t['paths']['/usr/bin/gcc'] == 'OX')
o = D.parse_trace(trace(good, status='INVALID', reason='queue_overflow', overflow=3))
check('overflow trace parsed as INVALID', not o['valid'] and o['reason'] == 'queue_overflow')
check('VALID claim with overflow rejected', raises(D.parse_trace, trace(good, overflow=1)))
check('VALID claim with dropped paths rejected', raises(D.parse_trace, trace(good, dropped=2)))
check('missing header rejected', raises(D.parse_trace, trace(good, header='TRACE 2')))
check('path count mismatch rejected', raises(D.parse_trace, trace(good, npaths=3)))
check('missing END rejected', raises(D.parse_trace, b'CACHY-TRACE 1\nP O- /usr/bin/gcc\n'))
check('relative path rejected', raises(D.parse_trace, trace([('usr/bin/gcc', 'O-')])))
check('.. component rejected', raises(D.parse_trace, trace([('/usr/../etc/shadow', 'O-')])))
check('control character rejected', raises(D.parse_trace, trace([('/usr/bin/a\x1bb', 'O-')])))
check('bad flags rejected', raises(D.parse_trace, trace([('/usr/bin/gcc', 'RW')])))
check('duplicate path rejected', raises(D.parse_trace, trace([('/usr/bin/gcc', 'O-'), ('/usr/bin/gcc', 'OX')])))
check('oversized trace rejected', raises(D.parse_trace, b'CACHY-TRACE 1\n' + b'x' * (D.MAX_TRACE + 1)))
check('non-UTF-8 rejected', raises(D.parse_trace, b'CACHY-TRACE 1\nP O- /usr/\xff\n'))

# --------------------------------------------------------------- parse_missing / parse_meta (untrusted)
good_m = {'commands': ['jq', 'codium', 'nosuch', 'pkg-config'], 'headers': ['yaml.h', 'dup.h'], 'libraries': ['dup'],
          'sonames': ['libyaml-0.so.2'], 'python_modules': ['attrs'], 'node_modules': ['semver'], 'pkgconfig': []}
m = D.parse_missing(json.dumps(good_m).encode())
check('missing.json parsed', m['commands'] == sorted(good_m['commands']))
for label, bad in [('unknown key', {'evil': []}), ('not a list', {'commands': 'jq'}), ('shell metachar', {'commands': ['jq;rm -rf /']}),
                   ('path in command', {'commands': ['../../bin/sh']}), ('too many', {'commands': [f'c{i}' for i in range(201)]}),
                   ('traversal header', {'headers': ['../etc/shadow']}), ('non-string', {'headers': [3]}),
                   ('absolute node path outside node_modules', {'node_modules': ['/etc/shadow']}), ('node traversal', {'node_modules': ['/usr/lib/node_modules/../../etc']})]:
    check(f'missing.json refused: {label}', raises(D.parse_missing, json.dumps(bad).encode()))
check('missing.json refused: not JSON', raises(D.parse_missing, b'{nope'))
meta = {'mode': 'trace', 'tracer_rc': 0, 'workload_exit': 0, 'elapsed_ms': 5, 'mem_peak': 1, 'guest_used': 1, 'outputs': {'tally': 'a' * 64}}
check('meta.json parsed', D.parse_meta(json.dumps(meta).encode())['outputs'] == {'tally': 'a' * 64})
check('meta.json refused: extra field', raises(D.parse_meta, json.dumps(dict(meta, x=1)).encode()))
check('meta.json refused: bad hash', raises(D.parse_meta, json.dumps(dict(meta, outputs={'t': 'zz'})).encode()))
check('meta.json refused: bad mode', raises(D.parse_meta, json.dumps(dict(meta, mode='root')).encode()))

# --------------------------------------------------------------- resolve: policy is preserved
superset = names
rep = D.resolve(inv, t, m, superset, boot_roots=['bash'])
pk, sm = rep['packages'], rep['summary']
check('invalid trace selects nothing', D.resolve(inv, o, m, superset, boot_roots=['bash'])['packages'] == {})
check('workspace and /tmp paths excluded, never resolved', rep['excluded_volatile'] == 2)
check('accessed packages selected', {'gcc', 'glibc', 'zlib', 'python'} <= set(sm['direct_packages']), sm['direct_packages'])
check('resolved symlink target -> owner (libz.so.1.3 -> zlib)', 'zlib' in sm['direct_packages'])
check('privacy path refused (/etc/passwd, /etc/ssh)', '/etc/passwd' in rep['refused'] and '/etc/ssh/ssh_config' in rep['refused'] and 'openssh' not in pk)
check('foreign package refused from trace', '/usr/bin/codium' in rep['refused'] and 'codium-bin' not in pk)
check('unowned path discarded as unknown', '/usr/lib/not-owned.so' in rep['unknown'])
check('ambiguous file ownership refused, neither owner selected', 'ambiguous ownership' in rep['refused'].get('/usr/share/common/file', '')
      and 'dup-a' not in pk and 'dup-b' not in pk)
check('symlink alias in another package reported, not selected', 'alias-pkg' in rep['aliases'] and 'alias-pkg' not in pk, rep['aliases'])
check('missing command -> owning package selected', rep['missing']['commands:jq']['result'] == 'selected jq' and 'jq' in pk)
check('missing header/soname/python/node -> selected', all(rep['missing'][k]['result'].startswith('selected') for k in
      ('headers:yaml.h', 'sonames:libyaml-0.so.2', 'python_modules:attrs', 'node_modules:semver')))
check('missing command from foreign package refused', rep['missing']['commands:codium']['result'].startswith('refused'))
check('missing name with no provider -> unknown', rep['missing']['commands:nosuch']['result'].startswith('unknown'))
check('missing header with exact /usr/include match is not ambiguous', rep['missing']['headers:dup.h']['owners'] == ['hdr-a'])
check('every selected package has a reason', all(v['reasons'] for v in pk.values()), [k for k, v in pk.items() if not v['reasons']])
check('closure-only package explained as dependency', any(r['kind'] == 'dependency' for r in pk['binutils']['reasons'])
      or any(r['kind'] == 'accessed' for r in pk['binutils']['reasons']))
check('missing selections flag a rerun', sm['needs_rerun'] and 'jq' in sm['missing_selected'])
check('size reduction computed against the superset', 0 < sm['size_reduction'] < 1, sm['size_reduction'])
sc = D.score(rep, {'must': ['gcc', 'glibc', 'perl'], 'must_not': ['openssh', 'zlib']})
check('score: coverage, misses and false positives', sc['coverage'] == 0.667 and sc['missed'] == ['perl'] and sc['false_positives'] == ['zlib'], sc)
shutil.rmtree(tmp, ignore_errors=True)
print('M6 DISCOVER UNIT:', 'PASS' if ok_all else 'FAIL'); sys.exit(0 if ok_all else 1)
