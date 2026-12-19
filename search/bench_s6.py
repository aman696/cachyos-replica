"""S6: compare scout profiles on fixed journalism/privacy questions.

  python3 -I -B search/bench_s6.py OUTDIR [--limit N] [--profiles plain,short] [--net tor]

For each question and profile it runs `cachy-research run` (one throwaway scout VM per run) and records, from the gated
results: verified notes, distinct sites, onion vs web notes, quotes the scout rejected as not verbatim, notes refused by
the gate, Qwen calls/tokens, wall time. Qwen must be running. Resumable: finished runs are skipped.
"""
import json, signal, statistics, subprocess as sp, sys, time
from pathlib import Path

HERE = Path(__file__).resolve().parent
args = [a for a in sys.argv[1:] if not a.startswith('--')]
opt = {a.split('=')[0]: (a.split('=', 1)[1] if '=' in a else True) for a in sys.argv[1:] if a.startswith('--')}
out = Path(args[0]); out.mkdir(parents=True, exist_ok=True)
qs = json.loads((HERE / 'eval' / 'questions.json').read_text())[:int(opt.get('--limit', 20))]
profiles = str(opt.get('--profiles', 'plain,short')).split(',')
net = str(opt.get('--net', 'tor'))
driver = str(opt.get('--driver', 'script'))
tag = time.strftime('%m%d%H%M')
results = json.loads((out / 'results.json').read_text()) if (out / 'results.json').exists() else {}
for i, q in enumerate(qs, 1):
    for prof in profiles:
        key = f'q{i:02d}-{prof}' + ('' if driver == 'script' else f'-{driver}')
        if key in results: continue
        name = f's6{tag[-4:]}-{i:02d}{prof[0]}{driver[0]}'
        t0 = time.monotonic()
        child = sp.Popen([sys.executable, '-I', '-B', str(HERE / 'research.py'), 'run', name, q, '--net', net, '--profile', prof, '--driver', driver],
                         stdout=sp.PIPE, stderr=sp.PIPE, text=True)
        def _fwd(signum, frame, child=child):        # pass a stop on to the running research.py so it removes its VM
            child.send_signal(signal.SIGTERM); child.wait(); sys.exit(130)
        for sg in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT): signal.signal(sg, _fwd)
        so, se = child.communicate()          # not `out`: that names the results folder
        r = sp.CompletedProcess(child.args, child.returncode, so, se)
        gate_f = Path('/mnt/shared/AI/vm/cachy-research-jobs') / name / 'gate.json'
        g = json.loads(gate_f.read_text()) if gate_f.exists() else {}
        run = g.get('run', {})
        results[key] = dict(question=q, profile=prof, job=name, rc=r.returncode, wall_s=round(time.monotonic() - t0, 1),
                            notes=g.get('notes', 0), sites=len(g.get('sites', {})), kinds=g.get('kinds', {}),
                            rejected_quotes=run.get('rejected_quotes'), gate_refused=g.get('refused_notes'), status=run.get('status'),
                            model_calls=run.get('model_calls'), tokens=run.get('tokens'), pages=run.get('pages'),
                            engine_errors=run.get('engine_errors'), error=(r.stderr or '')[-400:] if r.returncode else None)
        (out / 'results.json').write_text(json.dumps(results, indent=1))
        x = results[key]; print(f'{key}: rc={x["rc"]} notes={x["notes"]} sites={x["sites"]} kinds={x["kinds"]} {x["wall_s"]} s', flush=True)
summary = {}
for prof in profiles:
    rows = [v for k, v in results.items() if v['profile'] == prof and k.endswith(prof if driver == 'script' else f'{prof}-{driver}')]
    if not rows: continue
    ok = [v for v in rows if v['rc'] == 0]
    summary[prof] = dict(runs=len(rows), completed=len(ok),
                         notes_mean=round(statistics.mean(v['notes'] for v in ok), 2) if ok else 0,
                         sites_mean=round(statistics.mean(v['sites'] for v in ok), 2) if ok else 0,
                         onion_notes=sum(v['kinds'].get('onion', 0) for v in ok),
                         with_any_note=sum(1 for v in ok if v['notes'] > 0),
                         rejected_quotes=sum(v['rejected_quotes'] or 0 for v in ok),
                         gate_refused=sum(v['gate_refused'] or 0 for v in ok),
                         wall_s_median=statistics.median(v['wall_s'] for v in ok) if ok else None)
(out / 'summary.json').write_text(json.dumps(summary, indent=1))
print(json.dumps(summary, indent=1))
