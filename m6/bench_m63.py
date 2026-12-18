"""M6.3 benchmark: reconstruction and validation of every workload, compared with the full 141-package discovery image.

Usage (AC power; local only): nice -n 10 python3 -I -B m6/bench_m63.py m6/runs/m6.3-bench-X [--analyze]
Phases (every VM fresh, offline, 2 CPU / 2 GiB, frozen cachy 1.0):
  1  converge(): discovery (traced, discovery image) -> plan -> build -> validate (no tracer) -> diagnose, <= 3 rounds
  2  reference: each target run untraced on the full discovery image (outputs, time, memory)
  3  boots: cold (image evicted from the page cache) and warm start of every validated image and of the full image
Safety: stops if not on AC, MemAvailable < 1.5 GiB or commit headroom < 2 GiB (checked before every VM).
"""
import importlib.util, json, statistics, sys, time
from pathlib import Path
HERE = Path(__file__).resolve().parent
s = importlib.util.spec_from_file_location('reconstruct', HERE / 'reconstruct.py'); R = importlib.util.module_from_spec(s)
sys.modules['reconstruct'] = R; s.loader.exec_module(R)
D, I = R.D, R.I

CHAINS = [  # (target, initial discovery workload or None = same)
    ('fixture', None), ('zlib', None), ('pydyn-a', None), ('pyc', None), ('node', None),
    ('fixture-ext', 'fixture-build'), ('pydyn-b', 'pydyn-a'), ('dlopen-b', 'dlopen-a'), ('silent-b', 'silent-a'),
    ('needs-tools', None), ('symlink', None), ('ambiguous', None), ('ambiguous-pinned', None), ('virtual-dep', None), ('prohibited', None),
]
FULL = D.DISCOVERY_BASE
FULL_IMG = Path('/mnt/shared/AI/vm/cachy-m3') / FULL / 'base.img'
args = [a for a in sys.argv[1:] if not a.startswith('--')]
ANALYZE = '--analyze' in sys.argv
out = Path(args[0]); out.mkdir(parents=True, exist_ok=True)
log_f = open(out / 'bench.log', 'a')
def log(*a):
    msg = ' '.join(str(x) for x in a); print(msg, flush=True); log_f.write(msg + '\n'); log_f.flush()

def guard():
    m = {l.split(':')[0]: int(l.split()[1]) for l in open('/proc/meminfo')}
    avail, head = m['MemAvailable'] / 2**20, (m['CommitLimit'] - m['Committed_AS']) / 2**20
    ac = all(Path(p).read_text().strip() == '1' for p in map(str, Path('/sys/class/power_supply').glob('A*/online')))
    if not ac or avail < 1.5 or head < 2.0:
        log(f'GUARD STOP: ac={ac} MemAvailable={avail:.2f} GiB commit headroom={head:.2f} GiB'); raise SystemExit(3)
    return round(avail, 2), round(head, 2)

if ANALYZE:
    res = json.loads((out / 'raw.json').read_text())
else:
    inv = I.Inventory.load()
    run_id = time.strftime('%Y%m%d-%H%M%S')
    ctx = R.Context(inv, run_id, out / 'evidence', log)
    res = {'run': run_id, 'chains': {}, 'reference': {}, 'boots': {}, 'guard': [], 'store_before': R.store_usage()}
    def save(): (out / 'raw.json').write_text(json.dumps(res, indent=1, default=list))
    try:
        log(f'== phase 1: reconstruction ({len(CHAINS)} chains)')
        for target, initial in CHAINS:
            res['guard'].append(guard())
            log(f'- {target}' + (f' (discovery on {initial})' if initial else ''))
            t0 = time.perf_counter()
            r = R.converge(ctx, target, initial)
            r['total_s'] = round(time.perf_counter() - t0, 2)
            r.pop('manifest', None)
            res['chains'][target] = r; save()
        log('== phase 2: full discovery image reference')
        for target, _ in CHAINS:
            res['guard'].append(guard())
            tag = f'ref-{target}'; ev = out / 'evidence' / tag
            r = R.run_in_vm(ctx.vm_name('r'), ctx.home / 'sessions', [ctx.vtk, ctx.project(target)], target, 'plain', tag, ev, FULL)
            res['reference'][target] = {'exit': r['meta']['workload_exit'], 'golden': D.check_golden(R.spec_of(target), r['outputs'], ev, tag),
                                        'outputs': {k: v['sha256'] for k, v in r['outputs'].items()}, 'run_ms': r['meta']['elapsed_ms'],
                                        'guest_mem_peak': r['meta']['mem_peak'], 'guest_used': r['meta']['guest_used'],
                                        'host_mem_peak': r['host_mem_peak'], 'boot_s': r['boot_s']}
            log(f'  {target}: exit={r["meta"]["workload_exit"]} golden={res["reference"][target]["golden"]["files"]}')
            save()
        log('== phase 3: cold and warm boots')
        images = sorted({c['image'] for c in res['chains'].values() if c['result'] == 'pass'})
        for img in images + [FULL]:
            env = None if img == FULL else R.image_env()
            path = FULL_IMG if img == FULL else R.STORE / img / 'base.img'
            res['boots'][img] = {}
            for kind in ('cold', 'warm'):
                res['guard'].append(guard())
                sess = D.Session(ctx.vm_name('b'), ctx.home / 'sessions', [ctx.vtk], base=img, env=env,
                                 before_start=(lambda p=path: R.drop_cache(p)) if kind == 'cold' else None)
                try:
                    r = sess.exec('true', timeout=60)
                    res['boots'][img][kind] = {'boot_s': round(sess.boot_s, 2), 'verify_s': sess.verify_s, 'host_mem_peak': sess.host_mem_peak(),
                                               'exec_ok': r.returncode == 0}
                finally: sess.close()
            log(f'  {img}: cold {res["boots"][img]["cold"]["boot_s"]} s (verify {res["boots"][img]["cold"]["verify_s"]}), '
                f'warm {res["boots"][img]["warm"]["boot_s"]} s (verify {res["boots"][img]["warm"]["verify_s"]})')
            save()
    finally:
        res['store_after'] = R.store_usage(); save()

# ------------------------------------------------------------------ analysis
full_disk = FULL_IMG.stat().st_blocks * 512
full_pkgs = len(D.superset_packages())
inv = I.Inventory.load()
full_inst = inv.installed_size([p for p in D.superset_packages() if p in inv.pkgs])
mib = lambda b: round(b / 2**20, 1) if b else None
rows = {}
for target, initial in CHAINS:
    c = res['chains'][target]; ref = res['reference'].get(target, {}); spec = R.spec_of(target)
    last = c['rounds'][-1] if c['rounds'] else None
    disc = c['discoveries'][0]
    row = {
        'initial': initial or target, 'result': c['result'], 'expected': spec.get('expect_m63'),
        'as_expected': c['result'] == spec.get('expect_m63') and (spec.get('expect_reason', '') in (c.get('reason') or '')),
        'reason': c.get('reason'), 'rounds': len(c['rounds']), 'first_attempt': bool(c['rounds'] and c['rounds'][0]['ok']),
        'rediscoveries': len(c['discoveries']) - 1, 'discovery_s': c.get('discovery_s'), 'reconstruction_s': c.get('reconstruction_s'),
        'total_s': c.get('total_s'),
    }
    if last:
        img = last['image']; b = res['boots'].get(img, {})
        row.update(
            image=img, packages=last['packages'], package_reduction=round(1 - last['packages'] / full_pkgs, 3),
            image_disk_mib=mib(last['build']['disk_bytes']), full_disk_mib=mib(full_disk),
            disk_reduction=round(1 - last['build']['disk_bytes'] / full_disk, 3),
            installed_mib=mib(last['installed_bytes']), build_s=[r['build']['build_s'] for r in c['rounds']],
            cold_boot_s=b.get('cold', {}).get('boot_s'), warm_boot_s=b.get('warm', {}).get('boot_s'),
            cold_verify_s=b.get('cold', {}).get('verify_s'), warm_verify_s=b.get('warm', {}).get('verify_s'),
            guest_mem_peak_mib=mib(last['guest_mem_peak']), host_mem_peak_mib=mib(last['host_mem_peak']),
            ref_guest_mem_peak_mib=mib(ref.get('guest_mem_peak')), ref_host_mem_peak_mib=mib(ref.get('host_mem_peak')),
            run_ms=last['run_ms'], ref_run_ms=ref.get('run_ms'),
            golden=last['golden']['files'], ref_golden=ref.get('golden', {}).get('files'),
            outputs_validated_vs_full=({k: v['sha256'] for k, v in last['outputs'].items()} == ref.get('outputs')) if last['ok'] else None,
            outputs_traced_vs_validated=(({k: v['sha256'] for k, v in disc['outputs'].items()} == {k: v['sha256'] for k, v in last['outputs'].items()})
                                         if last['ok'] and not initial else None),
            baseline=last['baseline'],
            round_detail=[{'image': r['image'], 'packages': r['packages'], 'ok': r['ok'], 'exit': r['exit'], 'golden': r['golden']['files'],
                           'diagnosis': r.get('diagnosis')} for r in c['rounds']],
        )
    rows[target] = row
passing = [r for r in rows.values() if r['expected'] == 'pass']
summary = {
    'rows': rows,
    'expected_pass': len(passing), 'eventual_success': sum(r['result'] == 'pass' for r in passing),
    'first_attempt_success': sum(r['first_attempt'] for r in passing),
    'expected_fail': sum(r['expected'] == 'fail' for r in rows.values()),
    'failed_explicitly_as_expected': sum(r['as_expected'] for r in rows.values() if r['expected'] == 'fail'),
    'all_as_expected': all(r['as_expected'] for r in rows.values()),
    'full_image': {'packages': full_pkgs, 'disk_mib': mib(full_disk), 'installed_mib': mib(full_inst), 'boots': res['boots'].get(FULL)},
    'store_gib': [round(res['store_before'] / 2**30, 2), round(res.get('store_after', 0) / 2**30, 2)],
    'guard_min': [min(g[0] for g in res['guard']), min(g[1] for g in res['guard'])] if res['guard'] else None,
}
(out / 'summary.json').write_text(json.dumps(summary, indent=1, default=list))
log('== summary')
for t, r in rows.items():
    log(f'{t:16s} {r["result"]:4s} (expect {r["expected"]}) rounds={r["rounds"]} first={r["first_attempt"]} '
        + (f'pkgs={r["packages"]} disk={r["image_disk_mib"]} MiB (-{r["disk_reduction"]:.0%}) boot cold/warm={r["cold_boot_s"]}/{r["warm_boot_s"]} s '
           f'mem guest={r["guest_mem_peak_mib"]} host={r["host_mem_peak_mib"]} MiB golden={r["golden"]} ' if r.get('image') else '')
        + (f'reason={r["reason"]}' if r['result'] != 'pass' else ''))
log(f'eventual {summary["eventual_success"]}/{summary["expected_pass"]}, first attempt {summary["first_attempt_success"]}/{summary["expected_pass"]}, '
    f'explicit failures {summary["failed_explicitly_as_expected"]}/{summary["expected_fail"]}, all as expected: {summary["all_as_expected"]}')
log(f'full image: {summary["full_image"]}; store GiB before/after {summary["store_gib"]}')
