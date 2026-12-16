"""M2.1 VM test suite. Expectations live here; publication decisions live in m2lib.decide().
Usage: python3 -I -B -u m2.py OUTDIR   (OUTDIR must not exist; it gets checkpoints/, logs/, results.json)"""
import gzip, hashlib, json, os, sys, tempfile
from pathlib import Path
import importlib.util
here = Path(__file__).resolve().parent
_s = importlib.util.spec_from_file_location('m2lib', here / 'm2lib.py'); L = importlib.util.module_from_spec(_s); _s.loader.exec_module(L)

def snapshot(store):
    if not store.exists(): return {'latest': None, 'files': {}}
    files = {}
    for p in sorted(store.rglob('*')):
        if p.is_file() and not p.is_symlink(): files[str(p.relative_to(store))] = hashlib.sha256(p.read_bytes()).hexdigest()
    lt = L.resolve_latest(store)
    return {'latest': lt.name if lt else None, 'files': files}

def ckpts(snap): return sorted({k.split('/')[0] for k in snap['files'] if k[:4].isdigit()})

def main():
    if len(sys.argv) != 2: sys.exit(__doc__)
    out = Path(sys.argv[1]).resolve(); out.mkdir(parents=True)
    store, logs = out / 'checkpoints', out / 'logs'; logs.mkdir()
    if os.geteuid() == 0: sys.exit('Run as a normal user.')
    os.nice(10)
    token = (here / 'project' / 'secrets.env').read_text().strip().split('=', 1)[1].encode()
    rows, all_ok = [], True
    with tempfile.TemporaryDirectory(prefix='cachy-m21-', dir='/tmp') as d:
        d = Path(d)
        canary = d / 'host-canary'; canary.write_text('outside the guest')
        base, nfiles = L.build_base(d)
        print(f'Base image: {nfiles} system files, {len(base):,} bytes gzip; excluded token in image:',
              'FOUND' if token in gzip.decompress(base) else 'absent', flush=True)
        all_ok &= token not in gzip.decompress(base)
        leak_layer = L.layer(d, {'/work/leak/token.txt': token + b'\n'}, 'leak')

        def case(label, mode, expect, restore='latest', layers=(), timeout=L.TIMEOUT, kill_on=None):
            nonlocal all_ok
            before = snapshot(store)
            rf = None
            if restore == 'latest': rf = L.resolve_latest(store)
            elif restore: rf = store / restore
            r = L.run_and_maybe_publish(d, base, store, mode, rf, layers, str(canary), [token], timeout, kill_on)
            after = snapshot(store)
            new = sorted(set(ckpts(after)) - set(ckpts(before)))
            old_intact = all(after['files'].get(k) == v for k, v in before['files'].items())
            if expect == 'publish':
                ok = not r['refused'] and len(new) == 1 and r['checkpoint'] == new[0] and after['latest'] == new[0] and old_intact
            else:
                ok = bool(r['refused']) and before == after
            all_ok &= ok
            (logs / f'{label}-console.log').write_text(r['console'])
            (logs / f'{label}-export.bin').write_bytes(r['export'])
            row = dict(test=label, mode=mode, expected=expect, observed='published ' + r['checkpoint'] if r['checkpoint'] else 'refused',
                       refused_because=r['refused'], restored_from=r['restored_from'], latest_before=before['latest'],
                       latest_after=after['latest'], older_checkpoints_intact=old_intact, qemu_rc=r['rc'], killed=r['killed'],
                       timeout=r['timeout'], export_bytes=len(r['export']), export_overflow=r['export_overflow'],
                       elapsed_s=round(r['elapsed'], 2), verdict='PASS' if ok else 'FAIL',
                       console_log=f'logs/{label}-console.log')
            rows.append(row)
            print(f"{row['verdict']}  {label:<26} expect={expect:<7} observed={row['observed']:<14} LATEST {before['latest']}->{after['latest']}"
                  f"  rc={r['rc']} {r['elapsed']:.2f}s" + (f"\n      refused: {'; '.join(r['refused'])}" if r['refused'] else ''), flush=True)

        # baseline six (M2), re-run under the new policy
        case('A-fresh', 'fresh', 'publish', restore=None)
        case('B-restore-clean', 'restore', 'publish')
        case('C-killed-mid-export', 'interrupt', 'refuse', kill_on='EXPORT_PAUSED')
        case('D-restore-after-crash', 'restore', 'publish')
        case('E-hostile-names-sizes', 'hostile', 'refuse')
        case('F-restore-oldest', 'restore', 'publish', restore='0001')
        # M2.1 regressions: complete, valid-looking export, but the run must still not publish
        case('G-valid-then-exit3', 'valid_fail', 'refuse')
        case('H-valid-then-killed', 'valid_kill', 'refuse', kill_on='EXPORT_PAUSED')
        case('I-valid-no-marker', 'no_marker', 'refuse')
        case('J-canary-in-content', 'leak', 'refuse', layers=[leak_layer])
        case('K-data-after-END', 'trailing', 'refuse')
        case('L-invalid-encoding', 'badenc', 'refuse')
        case('M-overflow-1MiB', 'overflow', 'refuse')
        case('N-hang-timeout', 'hang', 'refuse', timeout=10)
        # a valid clean run must still publish exactly once
        case('O-clean-after-negatives', 'restore', 'publish')

    snap = snapshot(store)
    audit = {}
    for c in ckpts(snap):
        try: L.validate_checkpoint(store / c); audit[c] = 'ok'
        except L.CheckpointError as e: audit[c] = f'BAD: {e}'; all_ok = False
    leftovers = [p.name for p in store.iterdir() if p.name.startswith('.')]
    all_ok &= not leftovers
    print('Checkpoint audit:', audit, '| LATEST ->', snap['latest'], '| staging leftovers:', leftovers or 'none')
    (out / 'results.json').write_text(json.dumps({'rows': rows, 'audit': audit, 'latest': snap['latest'], 'pass': all_ok}, indent=1))
    print('M2.1 VM SUITE:', 'PASS' if all_ok else 'FAIL')
    sys.exit(0 if all_ok else 1)

if __name__ == '__main__':
    main()
