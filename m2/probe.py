"""Boot one VM with probe-guest.sh. Exit 0 only if the guest's required checks all passed."""
import importlib.util, os, sys, tempfile
from pathlib import Path
here = Path(__file__).resolve().parent
_s = importlib.util.spec_from_file_location('m2lib', here / 'm2lib.py'); L = importlib.util.module_from_spec(_s); _s.loader.exec_module(L)
os.nice(10)
with tempfile.TemporaryDirectory(prefix='cachy-probe-', dir='/tmp') as d:
    d = Path(d)
    base, n = L.build_base(d, guest_script=here / 'probe-guest.sh', extra='mount mknod ls grep tr'.split())
    r = L.vm(d, base, 'probe', [], str(d / 'host-canary'), timeout=30)
print(r['console'])
ok = r['rc'] == 0 and not r['killed'] and not r['timeout'] and 'VM_TEST_PASS' in r['console'] and 'REPLICA_OK' in r['console'] \
     and 'REQUIRED CHECK FAILED' not in r['console']
print(f"QEMU rc={r['rc']} killed={r['killed']} timeout={r['timeout']} elapsed={r['elapsed']:.2f}s  PROBE: {'PASS' if ok else 'FAIL'}")
sys.exit(0 if ok else 1)
