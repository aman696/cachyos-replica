import importlib.util, os, sys, tempfile
from pathlib import Path
here = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location('m2', here / 'm2.py'); m2 = importlib.util.module_from_spec(spec); spec.loader.exec_module(m2)
os.nice(10)
with tempfile.TemporaryDirectory(prefix='cachy-probe-', dir='/tmp') as d:
    d = Path(d); root = d / 'base'
    m2.replica.build(root, extra='mount mkdir mknod sleep ls grep tr'.split())
    (root / 'test.sh').write_bytes((here / 'probe-guest.sh').read_bytes())
    m2.replica.run(['gcc', '-O1', '-s', '-o', str(root / 'init'), str(here / 'init.c')])
    (root / 'sys').mkdir(exist_ok=True)
    base = m2.cpio_gz(root)
    r = m2.vm(d, base, 'fresh', None, d / 'host-canary')
    print(r['out']); print('QEMU rc', r['rc'], 'elapsed', round(r['elapsed'], 2), 's')
