"""M6.2 benchmark: tracing overhead, coverage, false positives/misses, selected packages, size reduction, repeatability
across fresh VMs, held-out workloads, missing-dependency detection and the overflow self-test.

Usage (AC power; local only): nice -n 10 python3 -I -B m6/bench_m62.py m6/runs/m6.2-bench-X
VMs (all fresh, offline, 2 CPU / 2 GiB, frozen cachy 1.0, base-20261216-node):
  A1  each main workload: 1 warm-up plain run, then 3 x (plain, trace) alternating -> overhead + discovery #1
  A2  each main workload traced once -> discovery #2 (fresh VM)
  A3  each main workload traced once -> discovery #3 (fresh VM)
  H   held-out pairs (fixture-build -> fixture, pydyn-a -> pydyn-b), missing-dependency workload, overflow self-test
Safety: stops if not on AC, MemAvailable < 1.5 GiB or commit headroom < 2 GiB (checked before every guest run).
"""
import importlib.util, json, statistics, sys, time
from pathlib import Path
HERE = Path(__file__).resolve().parent
s = importlib.util.spec_from_file_location('discover', HERE / 'discover.py'); D = importlib.util.module_from_spec(s)
sys.modules['discover'] = D; s.loader.exec_module(D)
I = D.I

MAIN = ['fixture', 'zlib', 'pydyn-a', 'pyc', 'node']
HELD = [('fixture-build', 'fixture-ext'), ('pydyn-a', 'pydyn-b')]
out = Path([a for a in sys.argv[1:] if not a.startswith('--')][0]); out.mkdir(parents=True, exist_ok=True)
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

inv = I.Inventory.load()
superset = D.superset_packages()
ANALYZE = '--analyze' in sys.argv
run_id = time.strftime('%Y%m%d-%H%M%S')
names = sorted(set(MAIN) | {x for p in HELD for x in p} | {'missing'})
expect = {w: json.loads((HERE / 'workloads' / w / 'workload.json').read_text()) for w in names}
if not ANALYZE:
    home = I.require_storage(D.DISCOVERY_HOME / f'bench-{run_id}')
    stage = home / 'stage'; stage.mkdir(parents=True)
    tk = D.make_toolkit(stage)
    projects = {w: D.stage_workload(w, stage) for w in names}
res = {'run': run_id, 'superset_packages': len(superset), 'vms': {}, 'runs': {}, 'guard': []}

def vm(tag, works):
    guard()
    sess = D.Session(f'b{run_id[-6:]}-{tag}'.lower(), home / 'sessions', [tk] + [projects[w] for w in works])
    res['vms'][tag] = {'boot_s': round(sess.boot_s, 2)}
    log(f'VM {tag}: boot {sess.boot_s:.1f} s, workloads {works}')
    return sess

def go(sess, w, mode, tag):
    res['guard'].append(guard())
    r = D.guest_run(sess, w, mode, tag, out / 'evidence' / sess.name)
    t = r.get('trace')
    rec = {'mode': mode, 'elapsed_ms': r['meta']['elapsed_ms'], 'exit': r['meta']['workload_exit'], 'outputs': {k: v['sha256'] for k, v in r['outputs'].items()}, 'outputs_claim_ok': all(v['claimed_match'] for v in r['outputs'].values()),
           'golden': D.check_golden(expect[w], r['outputs'], out / 'evidence' / sess.name, tag),
           'missing': r['missing'], 'mem_peak': r['meta']['mem_peak']}
    if mode != 'plain':
        rec.update(valid=bool(t and t['valid']), trace_error=r.get('trace_error'),
                   traced_ms=t['elapsed_ms'] if t else None, events=t['events'] if t else None,
                   paths=len(t['paths']) if t else None, reason=t['reason'] if t else None)
        rec['report'] = D.resolve(inv, t, r['missing'], superset)
    res['runs'].setdefault(w, []).append(dict(rec, vm=sess.name, tag=tag))
    log(f'  {w:14s} {mode:17s} exit={rec["exit"]} {rec["elapsed_ms"]} ms' +
        (f' traced={rec.get("traced_ms")} ms events={rec.get("events")} paths={rec.get("paths")} valid={rec.get("valid")}' if mode != 'plain' else ''))
    return rec

if ANALYZE:
    res = json.loads((out / 'raw.json').read_text())
try:
    if ANALYZE: raise StopIteration
    s1 = vm('A1', MAIN)
    try:
        for w in MAIN:
            go(s1, w, 'plain', f'{w}-warm')
            for k in range(3):
                go(s1, w, 'plain', f'{w}-p{k}'); go(s1, w, 'trace', f'{w}-t{k}')
    finally: s1.close()
    for tag in ('A2', 'A3'):
        sx = vm(tag, MAIN)
        try:
            for w in MAIN: go(sx, w, 'trace', f'{w}-{tag}')
        finally: sx.close()
    sh = vm('H', ['fixture-build', 'fixture-ext', 'pydyn-b', 'missing', 'fixture'])
    try:
        go(sh, 'fixture-build', 'trace', 'fb'); go(sh, 'fixture-ext', 'trace', 'fx'); go(sh, 'pydyn-b', 'trace', 'pb')
        go(sh, 'missing', 'trace', 'miss'); go(sh, 'fixture', 'overflow-selftest', 'ovf')
    finally: sh.close()
except StopIteration:
    pass
finally:
    if not ANALYZE: (out / 'raw.json').write_text(json.dumps(res, indent=1, default=list))

# ------------------------------------------------------------------ analysis
med = lambda xs: statistics.median(xs) if xs else None
summary = {'workloads': {}, 'heldout': {}, 'missing': None, 'overflow': None}
for w in MAIN:
    rs = res['runs'][w]
    plain = [r['elapsed_ms'] for r in rs if r['mode'] == 'plain' and not r['tag'].endswith('warm')]
    tr = [r for r in rs if r['mode'] == 'trace']
    a1 = [r for r in tr if r['vm'].endswith('a1')]
    traced = [r['traced_ms'] for r in a1]; wall = [r['elapsed_ms'] for r in a1]
    disc = [a1[0]] + [r for r in tr if not r['vm'].endswith('a1')]       # first traced run of each fresh VM
    reps = [r['report'] for r in disc]
    directs = [frozenset(x['summary']['direct_packages']) for x in reps]
    images = [frozenset(x['packages']) for x in reps]
    pathsets = [r['paths'] for r in disc]
    sc = D.score(reps[0], expect[w])
    union_direct = frozenset().union(*directs)
    summary['workloads'][w] = {
        'plain_ms': med(plain), 'traced_ms': med(traced), 'traced_wall_ms': med(wall),
        # workload tracing overhead (workload runtime under the tracer) and complete wall-clock overhead (adds tracer
        # start-up, the final queue drain and writing the trace), both against the median plain run
        'overhead_workload': round(med(traced) / med(plain) - 1, 3) if plain and traced else None,
        'overhead_workload_ms': round(med(traced) - med(plain)) if plain and traced else None,
        'overhead_wall': round(med(wall) / med(plain) - 1, 3) if plain and wall else None,
        'overhead_wall_ms': round(med(wall) - med(plain)) if plain and wall else None,
        'events': a1[0]['events'], 'paths': a1[0]['paths'], 'valid_all': all(r['valid'] for r in tr), 'exit_all_zero': all(r['exit'] == 0 for r in rs),
        'direct': len(directs[0]), 'image': len(images[0]), 'superset': len(superset),
        'size_reduction': reps[0]['summary']['size_reduction'],
        'image_mib': round(reps[0]['summary']['image_installed_bytes'] / 2**20, 1),
        'superset_mib': round(reps[0]['summary']['superset_installed_bytes'] / 2**20, 1),
        'coverage': sc['coverage'], 'missed': sc['missed'], 'false_positives': sc['false_positives'],
        'repeat_direct_identical': len(set(directs)) == 1, 'repeat_image_identical': len(set(images)) == 1,
        'repeat_direct_jaccard_min': round(min(len(d) / len(union_direct) for d in directs), 3) if union_direct else None,
        'repeat_path_counts': pathsets, 'repeat_outputs_identical': len({json.dumps(r['outputs'], sort_keys=True) for r in disc}) == 1 and all(r['outputs'] for r in disc),
        'outputs_per_run': len(disc[0]['outputs']), 'golden_all_runs': all(r['golden']['ok'] for r in rs),
        'guest_hash_claims_ok': all(r['outputs_claim_ok'] for r in rs), 'guest_mem_peak_mib': round(max(r['mem_peak'] for r in rs) / 2**20, 1),
        'direct_diff': sorted(union_direct - frozenset.intersection(*directs)),
        'refused': reps[0]['refused'], 'unknown_count': reps[0].get('unknown_count'), 'aliases': sorted(reps[0]['aliases']),
        'excluded_volatile': reps[0]['excluded_volatile'],
    }
def first(w, vmtag=None):
    return next(r for r in res['runs'][w] if r['mode'] == 'trace' and (vmtag is None or r['vm'].endswith(vmtag)))
for init, held in HELD:
    ri = first(init, 'h' if init == 'fixture-build' else 'a1')['report']; rh = first(held, 'h')['report']
    miss = sorted(set(rh['packages']) - set(ri['packages']))
    summary['heldout'][f'{init}->{held}'] = {'initial_image': len(ri['packages']), 'heldout_image': len(rh['packages']),
        'missed_by_initial': miss, 'missed_direct': sorted(set(rh['summary']['direct_packages']) - set(ri['packages'])),
        'heldout_score': D.score(rh, expect[held])}
mr = first('missing', 'h')['report']
summary['missing'] = {'score': D.score(mr, expect['missing']), 'entries': {k: v['result'] for k, v in mr['missing'].items()}}
ov = next(r for r in res['runs']['fixture'] if r['mode'] == 'overflow-selftest')
summary['overflow'] = {'valid': ov['valid'], 'reason': ov['reason'], 'trace_error': ov['trace_error'],
                       'selected_packages': len(ov['report']['packages'])}
summary['vms'] = res['vms']; summary['guard_min'] = [min(g[0] for g in res['guard']), min(g[1] for g in res['guard'])]
(out / 'summary.json').write_text(json.dumps(summary, indent=1, default=list))
for w, v in summary['workloads'].items():
    log(f'{w:8s} plain {v["plain_ms"]} ms traced {v["traced_ms"]} ms workload +{v["overhead_workload_ms"]} ms ({v["overhead_workload"]:+.1%}); wall +{v["overhead_wall_ms"]} ms ({v["overhead_wall"]:+.1%}) '
        f'direct {v["direct"]} image {v["image"]}/{v["superset"]} (-{v["size_reduction"]:.1%}) cov {v["coverage"]} FP {v["false_positives"]} '
        f'missed {v["missed"]} repeat direct={v["repeat_direct_identical"]} image={v["repeat_image_identical"]} outputs={v["repeat_outputs_identical"]} ({v["outputs_per_run"]} files) golden={v["golden_all_runs"]}')
log('heldout', json.dumps(summary['heldout']))
log('missing', json.dumps(summary['missing']))
log('overflow', json.dumps(summary['overflow']))
