"""Host-only test of the guest-side recognisers (m6/trace/recognize.py) on sample error output."""
import json, os, subprocess, sys, tempfile
from pathlib import Path
here = Path(__file__).resolve().parent.parent
tmp = Path(tempfile.mkdtemp(prefix='m6-rec-', dir=os.environ.get('TMPDIR', '/tmp')))
err = tmp / 'err.log'; out = tmp / 'out.log'; cmds = tmp / 'cmds.log'
err.write_text("""bash: line 1: jq: command not found
/bin/sh: line 3: cmake: command not found
make: ninja: No such file or directory
/usr/bin/env: 'node18': No such file or directory
y.c:1:10: fatal error: yaml.h: No such file or directory
x.c:2:10: fatal error: openssl/ssl.h: No such file or directory
/usr/bin/ld: cannot find -lpng: No such file or directory
./app: error while loading shared libraries: libfoo.so.3: cannot open shared object file: No such file or directory
OSError: libyaml-0.so.2: cannot open shared object file: No such file or directory
ModuleNotFoundError: No module named 'attrs.converters'
Error: Cannot find module 'semver'
Error: Cannot find module './local-thing'
Error: Cannot find module '/usr/lib/node_modules/npm'
Package libpng was not found in the pkg-config search path.
bash: line 9: $(rm -rf /): command not found
fatal error: ../../etc/shadow.h: No such file or directory
""")
out.write_text('')
cmds.write_text('pkg-config\nbad name with spaces\n../evil\n')
r = subprocess.run([sys.executable, '-I', '-B', str(here / 'trace' / 'recognize.py'), str(err), str(out), str(cmds)], capture_output=True, text=True)
got = json.loads(r.stdout)
want = {'commands': ['cmake', 'jq', 'ninja', 'node18', 'pkg-config'], 'headers': ['openssl/ssl.h', 'yaml.h'], 'libraries': ['png'],
        'sonames': ['libfoo.so.3', 'libyaml-0.so.2'], 'python_modules': ['attrs'],
        'node_modules': ['/usr/lib/node_modules/npm', 'semver'], 'pkgconfig': ['libpng']}
ok = True
for k, v in want.items():
    g = got.get(k)
    print(('PASS ' if g == v else 'FAIL ') + f'recognise {k}: {g}' + ('' if g == v else f' (want {v})')); ok &= g == v
bad = [n for vs in got.values() for n in vs if ' ' in n or '$' in n or '..' in n or n.startswith('.')]
print(('PASS ' if not bad else 'FAIL ') + 'no unsafe names (spaces, $(), .., relative modules) leave the guest' + (f' {bad}' if bad else '')); ok &= not bad
print('M6 RECOGNIZE UNIT:', 'PASS' if ok else 'FAIL'); sys.exit(0 if ok else 1)
