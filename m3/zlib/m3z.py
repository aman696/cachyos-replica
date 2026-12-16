"""M3.2: upstream zlib 1.4 built and tested entirely inside fresh offline guests.
Usage: python3 -I -B -u m3z.py BASE_DIR OUTDIR"""
import hashlib, importlib.util, json, os, re, shutil, subprocess as sp, sys, tempfile, time
from pathlib import Path
here = Path(__file__).resolve().parent
top = here.parent.parent
def _load(name, path):
    s = importlib.util.spec_from_file_location(name, path); m = importlib.util.module_from_spec(s); s.loader.exec_module(m); return m
M3 = _load('m3', here.parent / 'm3.py')          # sets the 3-file export contract on m2lib
L = M3.L
MEM = os.environ.get('M3_MEM', '768M')
SRC = Path('/mnt/shared/AI/vm/cachy-m3/sources/zlib-1.4/zlib-1.4.tar.gz')
ALLOWED = r'test/[A-Za-z0-9_.\-]+\.c$'            # approved changes may only touch upstream test programs
env = {'PATH': '/usr/bin', 'HOME': '/nonexistent', 'LC_ALL': 'C', 'LANG': 'C'}
KEYS = ('zlib', 'src', 'patched', 'tests', 'change_line', 'liba', 'libso', 'example', 'minigzip', 'runs')

def fields(b):
    m = re.fullmatch(r'zlib=(1\.4) src=([0-9a-f]{64}) patched=([01]) tests=(static\+shared) change_line=(yes|no) liba=([0-9a-f]{64}) '
                     r'libso=([0-9a-f]{64}) example=([0-9a-f]{64}) minigzip=([0-9a-f]{64}) runs=(\d+)\n', b.decode('ascii', 'replace'))
    return dict(zip(KEYS, m.groups())) if m else None

def main():
    base_dir, out = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve()
    out.mkdir(parents=True); logs = out / 'logs'; logs.mkdir(); store = out / 'checkpoints'
    os.nice(10)
    trust = json.loads((top / 'trust' / 'base-images.json').read_text())
    img = base_dir / 'base.img'; before = M3.sha256_file(img)
    if before != trust[base_dir.name]['sha256']: sys.exit('base image does not match trusted record')
    srcsha = json.loads((top / 'trust' / 'sources.json').read_text())['zlib-1.4.tar.gz']['sha256']
    if M3.sha256_file(SRC) != srcsha: sys.exit('zlib tarball does not match trusted published sha256')
    print(f'Base image matches trusted record; zlib-1.4.tar.gz matches published sha256 {srcsha[:16]}…', flush=True)
    approved = (here / 'change.patch').read_bytes()
    rows, ok_all, verifier_log = [], True, []
    with tempfile.TemporaryDirectory(prefix='cachy-m3z-', dir='/tmp') as d:
        d = Path(d)
        root = d / 'initramfs'
        for x in ('dev', 'proc', 'work/src'): (root / x).mkdir(parents=True, exist_ok=True)
        sp.run(['gcc', '-O2', '-static', '-s', '-o', str(root / 'init'), str(here.parent / 'init.c')], check=True, env=env)
        shutil.copyfile(f'/usr/lib/modules/{os.uname().release}/kernel/fs/overlayfs/overlay.ko.zst', root / 'overlay.ko.zst')
        shutil.copyfile(here / 'guest-zlib.sh', root / 'work' / 'test.sh')
        shutil.copyfile(SRC, root / 'work' / 'src' / SRC.name)
        base = L.cpio_gz(root)
        drive = ['-drive', f'file={img},if=virtio,format=raw,readonly=on']
        vmkw = dict(extra_qemu=drive, mem=MEM, append=f'm3.srcsha={srcsha}')

        def policy(files):
            """Production rule before publish: review change, check claims, then an independent fresh VM must reproduce them."""
            patch = files.get('change.patch', b'')
            why = M3.review_patch(patch, ALLOWED)
            f = fields(files.get('summary.txt', b''))
            if f is None: return why + ['summary.txt malformed']
            if f['src'] != srcsha: why.append('source hash differs from trusted record')
            if (f['patched'] == '1') != bool(patch): why.append('patched flag does not match change.patch')
            if patch and patch != approved: why.append('change is not the approved change')
            if f['change_line'] != ('yes' if patch else 'no'): why.append('approved-change test output missing or unexpected')
            if why: return why
            v = L.vm(d, base, 'verify', [L.layer(d, {f'/work/state/{n}': b for n, b in files.items()}, 'v')],
                     '/nonexistent-host-canary', 600, None, **vmkw)
            vf, verrs = L.parse_export(v['export'], v['session'])
            vwhy = L.decide(v, vf, verrs, [])
            verifier_log.append(dict(session=v['session'], elapsed=round(v['elapsed'], 1), refused=vwhy))
            if vwhy: return ['verifier VM failed: ' + '; '.join(vwhy)]
            g = fields(vf['summary.txt'])
            for k in KEYS[:-1]:
                if g is None or g[k] != f[k]: why.append(f'verifier disagrees on {k}')
            return why

        def case(label, mode, restore, layers=(), expect='publish', reason=None):
            nonlocal ok_all
            rf = store / restore if restore else None
            r = L.run_and_maybe_publish(d, base, store, mode, rf, layers, '/nonexistent-host-canary', [], 600, None,
                                        extra_policy=policy, **vmkw)
            con = r['console'].replace('\r', '')
            (logs / f'{label}-console.log').write_text(con)
            f = fields((store / r['checkpoint'] / 'summary.txt').read_bytes()) if r['checkpoint'] else None
            if expect == 'publish': ok = r['checkpoint'] is not None
            else: ok = r['checkpoint'] is None and (reason is None or any(reason in x for x in r['refused']))
            ok_all &= ok
            tm = re.search(r'^TIMING configure\+make ([\d.]+) s, make test ([\d.]+) s$', con, re.M)
            gr = re.search(r'^GROWTH overlay_upper_bytes=(\d+)', con, re.M)
            row = dict(test=label, mode=mode, restored_from=restore, checkpoint=r['checkpoint'], refused=r['refused'], summary=f,
                       ready_s=r['marks'].get('GUEST_READY'), total_s=round(r['elapsed'], 1), build_s=float(tm.group(1)) if tm else None,
                       test_s=float(tm.group(2)) if tm else None, overlay_growth_mib=round(int(gr.group(1)) / 2**20, 1) if gr else None,
                       qemu_peak_rss_mib=round(r['qemu_peak_rss_kib'] / 1024), verdict='PASS' if ok else 'FAIL')
            rows.append(row)
            print(f"{row['verdict']}  {label:<26} -> {r['checkpoint'] or 'refused'}  ready {row['ready_s']} s, build {row['build_s']} s, "
                  f"tests {row['test_s']} s, total {row['total_s']} s, overlay +{row['overlay_growth_mib']} MiB, QEMU peak {row['qemu_peak_rss_mib']} MiB", flush=True)
            if r['refused']: print('      refused:', '; '.join(r['refused']))
            for l in con.splitlines():
                if re.match(r'(TEST |CHANGE|CARRIED|GUEST ERROR|INIT FAIL)', l): print('     ', l.strip())
            return f

        a = case('A-upstream-build-1', 'build', None)
        b = case('B-upstream-build-2', 'build', None)
        case('C-approved-change', 'change', '0002', [L.layer(d, {'/work/proposal/change.patch': approved}, 'p')])
        dd = case('D-change-in-fresh-vm', 'build', '0003')
        e = case('E-rollback-to-upstream', 'build', '0002')
        case('F-unapproved-change', 'change', '0002', [L.layer(d, {'/work/proposal/change.patch': (here / 'bad-change.patch').read_bytes()}, 'b')],
             expect='refuse', reason='path not allowed: zconf.h')

    def same(x, y, keys=('liba', 'libso', 'example', 'minigzip')): return bool(x and y) and all(x[k] == y[k] for k in keys)
    checks = {'reproducible: A and B identical (libz.a, libz.so, example, minigzip)': same(a, b),
              'approved change: D carries it (change_line=yes), library unchanged vs A': bool(dd) and dd['change_line'] == 'yes' and same(a, dd, ('liba', 'libso', 'minigzip')) and dd['example'] != a['example'],
              'rollback: E identical to A, change gone': same(a, e) and e['change_line'] == 'no',
              'base image unchanged': M3.sha256_file(img) == before}
    for k, v in checks.items(): print(('PASS  ' if v else 'FAIL  ') + k)
    ok_all &= all(checks.values())
    if a: print('hashes: libz.a', a['liba'][:16], '| libz.so', a['libso'][:16], '| example', a['example'][:16], '-> with change', dd['example'][:16] if dd else None)
    (out / 'results.json').write_text(json.dumps(dict(rows=rows, checks=checks, verifier_runs=verifier_log, pass_=ok_all), indent=1))
    print('M3.2 SUITE:', 'PASS' if ok_all else 'FAIL')
    sys.exit(0 if ok_all else 1)

if __name__ == '__main__':
    main()
