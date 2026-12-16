"""M4.3 live: host Strata (MCP off, verified fail-closed) behind the relay.
 1. engine gate before the first request and on every guard tick (abort = stop engine, exit 3)
 2. live Pi session across three fresh VMs (codeword only in VM 1), each candidate rebuilt by a verifier VM before publish
 3. benchmarks at 15K / 64K / 119K prompt tokens, >= 256 generated tokens per trial, native vs relay, interleaved by size
Rules kept: AC only, launcher at nice 10 with its own guards, extra guards here, one engine, stop only our engine.
Usage: python3 -I -B -u m4live43.py OUTDIR [N_PER_SIZE]
       python3 -I -B -u m4live43.py --abort-selftest OUTDIR   (no engine: gate must abort before any request)"""
import importlib.util, json, os, re, secrets, signal, statistics, subprocess as sp, sys, tempfile, threading, time, urllib.request
from pathlib import Path
here = Path(__file__).resolve().parent
top = here.parent
def _load(name, path):
    s = importlib.util.spec_from_file_location(name, path); m = importlib.util.module_from_spec(s); s.loader.exec_module(m); return m
M4 = _load('m4', here / 'm4.py'); L = M4.L; R = M4.R
LV = _load('m4live', here / 'm4live.py')
B = _load('bench_client', here / 'bench_client.py')
GATE = _load('engine_gate', here / 'engine_gate.py')
QWEN = Path('/mnt/shared/AI/qwen4')
SIZES = (15000, 64000, 119000)
MIN_GEN = 256
WORDS = 'amber basalt cobalt dune ember fjord garnet harbor indigo juniper kestrel lagoon meadow nectar orchid quartz raven saffron tundra willow'.split()

def gate_or_abort(launcher_pid, stop_engine, out, phase):
    ok, d = GATE.verify(launcher_pid)
    with open(out / 'gate-log.jsonl', 'a') as f: f.write(json.dumps(dict(phase=phase, t=round(time.time()), ok=ok, **d)) + '\n')
    if not ok:
        print(f'ENGINE GATE FAILED ({phase}): ' + '; '.join(d['problems']), flush=True)
        stop_engine('engine gate failed')
        raise SystemExit(3)
    return d

class GatedGuard(LV.Guard):
    """resource floors (as before) + engine gate every tick; also tags samples with the current phase"""
    def __init__(self, on_trip, launcher_pid):
        super().__init__(on_trip); self.launcher_pid, self.phase, self.gate_ok_ticks = launcher_pid, 'start', 0
    def run(self):
        while not self.stop_flag:
            m = LV.meminfo(); vf, gt = LV.gpu()
            s = dict(t=round(time.time()), phase=self.phase, avail_gib=round(m['MemAvailable'], 2), commit_gib=round(m['CommitLimit'] - m['Committed_AS'], 2),
                     swap_gib=round(m['SwapFree'], 2), vram_free_mib=vf, gpu_c=gt, ac=LV.on_ac())
            self.samples.append(s)
            why = [k for k, floor in (('avail_gib', 1.5), ('commit_gib', 2), ('swap_gib', 2), ('vram_free_mib', 300)) if s[k] < floor]
            if not s['ac']: why.append('on battery')
            if gt >= 92: why.append('GPU >= 92 C')
            if self.phase not in ('start', 'stopping'):
                ok, d = GATE.verify(self.launcher_pid)
                if ok: self.gate_ok_ticks += 1
                else: why.append('engine gate: ' + '; '.join(d['problems']))
            if why and not self.trip: self.trip = why; self.on_trip(why)
            time.sleep(5)

def initramfs(d, script, extra):
    import shutil
    root = d / ('ir-' + script.stem)
    if (d / (root.name + '.cpio.gz')).exists(): return (d / (root.name + '.cpio.gz')).read_bytes()
    for x in ('dev', 'proc', 'work'): (root / x).mkdir(parents=True, exist_ok=True)
    sp.run(['gcc', '-O2', '-static', '-s', '-o', str(root / 'init'), str(top / 'm3' / 'init.c')], check=True, env=M4.env)
    shutil.copyfile(f'/usr/lib/modules/{os.uname().release}/kernel/fs/overlayfs/overlay.ko.zst', root / 'overlay.ko.zst')
    shutil.copyfile(script, root / 'work' / 'test.sh')
    for x in extra: shutil.copyfile(here / x, root / 'work' / x)
    b = L.cpio_gz(root); (d / (root.name + '.cpio.gz')).write_bytes(b); return b

def vmargs(sock, with_pi):
    a = ['-drive', f'file={M4.BASE},if=virtio,format=raw,readonly=on']
    if with_pi: a += ['-drive', f'file={M4.PI},if=virtio,format=raw,readonly=on']
    return a + ['-device', 'virtio-serial-pci', '-chardev', f'socket,id=relay,path={sock}', '-device', 'virtserialport,chardev=relay,name=relay0']

def med(xs):
    xs = [x for x in xs if x is not None]; return round(statistics.median(xs), 2) if xs else None

def abort_selftest(out):
    """The gate on a launcher that is not a verified engine must abort before any request reaches a backend."""
    mock = R.Mock(); msrv = R.serve_mock(mock)
    fake = sp.Popen(['sleep', '60'], start_new_session=True)
    stopped = []
    def stop_engine(why=None): stopped.append(why); fake.kill(); fake.wait()
    code = None
    try:
        gate_or_abort(fake.pid, stop_engine, out, 'selftest')
        B.one(f'http://127.0.0.1:{msrv.server_address[1]}/v1', 'short', 'should-never-run')   # must not be reached
    except SystemExit as e: code = e.code
    finally:
        if fake.poll() is None: fake.kill(); fake.wait()
        msrv.shutdown()
    ok = code == 3 and stopped == ['engine gate failed'] and len(mock.requests) == 0
    print(f"{'PASS' if ok else 'FAIL'}  gate aborted with exit {code}, stop called {stopped}, requests reaching a backend: {len(mock.requests)}")
    return ok

def main():
    if sys.argv[1] == '--abort-selftest':
        out = Path(sys.argv[2]).resolve(); out.mkdir(parents=True)
        sys.exit(0 if abort_selftest(out) else 1)
    out = Path(sys.argv[1]).resolve(); out.mkdir(parents=True); logs = out / 'logs'; logs.mkdir()
    nper = int(sys.argv[2]) if len(sys.argv) > 2 else 3
    if not LV.on_ac(): sys.exit('Not on AC power: not starting (rule).')
    if LV.models_loaded() or sp.run(['pgrep', '-f', 'strata'], capture_output=True).stdout: sys.exit('An engine is already running; not starting.')
    trust = json.loads((top / 'trust' / 'base-images.json').read_text())
    for img, key in ((M4.BASE, 'base-20261216-node'), (M4.PI, 'pi-0.73.1')):
        if M4.sha256_file(img) != trust[key]['sha256']: sys.exit(f'{img} does not match trusted record')
    m = LV.meminfo(); vf, _ = LV.gpu()
    print(f'Before: AC on, MemAvailable {m["MemAvailable"]:.1f} GiB, VRAM free {vf:.0f} MiB', flush=True)
    t0 = time.monotonic()
    llog = open(logs / 'launcher.log', 'wb')
    eng = sp.Popen(['bash', 'run-qwen4.sh', '--ctx', '131072'], cwd=QWEN, stdout=llog, stderr=sp.STDOUT, start_new_session=True)
    stopped = threading.Event()
    def stop_engine(why=None):
        if stopped.is_set(): return
        stopped.set()
        if why: print('STOPPING ENGINE:', why, flush=True)
        sp.run(['bash', 'run-qwen4.sh', '--stop'], cwd=QWEN, capture_output=True, timeout=120)
        try: eng.wait(90)
        except sp.TimeoutExpired:
            os.killpg(eng.pid, signal.SIGTERM)
            try: eng.wait(30)
            except sp.TimeoutExpired: os.killpg(eng.pid, signal.SIGKILL); eng.wait()
    guard = GatedGuard(stop_engine, eng.pid); guard.start()
    res = dict(gate=None, pi=[], bench={}, verifier=[])
    ok_all = True
    def alive():
        if stopped.is_set(): raise SystemExit(f'engine stopped: {guard.trip}')
    try:
        while not LV.models_loaded():
            if eng.poll() is not None or stopped.is_set(): raise SystemExit('engine exited before ready')
            if time.monotonic() - t0 > 600: raise SystemExit('engine not ready in 600 s')
            time.sleep(2)
        res['load_s'] = round(time.monotonic() - t0, 1)
        res['gate'] = gate_or_abort(eng.pid, stop_engine, out, 'before first request')
        guard.phase = 'pi'
        print(f"Engine ready in {res['load_s']} s. Gate passed: 1 server, --offline, no MCP args/env/processes, listening only on {res['gate']['listening']}", flush=True)
        with tempfile.TemporaryDirectory(prefix='cachy-m4live43-', dir='/tmp') as d:
            d = Path(d)
            # ---- live Pi session across three fresh VMs
            code = secrets.choice(WORDS) + secrets.choice(WORDS)
            check = M4.make_publish_check(d, res['verifier'], codeword=code)
            store = out / 'checkpoints'; pibase = initramfs(d, here / 'guest-m4.sh', ['relay_guest.py'])
            for i, (key, restore) in enumerate((('live1', None), ('live2', '0001'), ('live3', '0002')), 1):
                alive()
                if restore and not (store / restore).exists():
                    res['pi'].append(dict(vm=i, prompt=key, checkpoint=None, refused=[f'restore point {restore} missing'])); ok_all = False
                    print(f'FAIL  VM {i} {key}: restore point {restore} missing'); continue
                sock = d / f'relay-pi{i}.sock'; rlog = []; rl = R.HostRelay(sock, 8095, rlog); rl.start()
                try:
                    r = L.run_and_maybe_publish(d, pibase, store, 'm4', store / restore if restore else None, [], '/x', [], 900, None, extra_policy=check,
                                                extra_qemu=vmargs(sock, True), mem=M4.MEM, append=f'm4.prompt={key}' + (f' m4.code={code}' if key == 'live1' else ''))
                finally: rl.close(); rl.join(3)
                con = r['console'].replace('\r', ''); (logs / f'pi-vm{i}-console.log').write_text(con)
                (out / f'relay-log-pi-vm{i}.json').write_text(json.dumps(rlog, indent=1))
                tm = re.search(r'^TIMING pi ([\d.]+) s$', con, re.M)
                row = dict(vm=i, prompt=key, restored_from=restore, checkpoint=r['checkpoint'], refused=r['refused'], pi_s=float(tm.group(1)) if tm else None,
                           relay_requests=len(rlog), relay_denied=sum(1 for x in rlog if x.get('status') == 403),
                           denied_reasons=sorted({x['denied'] for x in rlog if x.get('status') == 403}), dropped=sorted({f for x in rlog for f in x.get('dropped', [])}),
                           outcome=(re.search(r'^OUTCOME (.*)$', con, re.M) or [None, None])[1])
                res['pi'].append(row); ok_all &= r['checkpoint'] is not None and row['relay_denied'] == 3 and not row['dropped']
                print(f"{'PASS' if r['checkpoint'] else 'FAIL'}  VM {i} {key}: {'published ' + r['checkpoint'] if r['checkpoint'] else 'refused: ' + '; '.join(r['refused'])}; "
                      f"{row['outcome']}; Pi {row['pi_s']} s; relay {len(rlog)} requests, {row['relay_denied']} denied (the 3 probes)", flush=True)
                for l in con.splitlines():
                    if re.match(r'(PI> |RESUME|GUEST ERROR)', l) and l.strip() != 'PI>': print('     ', l[:170])
            if (store / '0003').exists():
                (out / 'transcript-0003.md').write_text(M4.transcript((store / '0003' / 'session.jsonl').read_bytes()))
                e = [M4.session_entries((store / c / 'session.jsonl').read_bytes()) for c in ('0001', '0002', '0003')]
                res['session_chain'] = dict(entries=[len(x) for x in e], prefix_kept=e[1][:len(e[0])] == e[0] and e[2][:len(e[1])] == e[1])
                res['codeword_only_in_vm1'] = code
                ok_all &= res['session_chain']['prefix_kept']
                print(f"Session chain 0001→0002→0003: entries {res['session_chain']['entries']}, each extends the last: {res['session_chain']['prefix_kept']}; "
                      f"verifier VMs: {[v['summary'].rsplit('output=', 1)[-1] for v in res['verifier']]}", flush=True)
            # ---- calibration: characters per token
            alive(); guard.phase = 'calibrate'
            cal = B.trial('http://127.0.0.1:8095/v1', 40000, f'cal-{time.time()}', max_tokens=1)
            cpt = 40000 / cal['prompt_tokens']; res['chars_per_token'] = round(cpt, 3)
            print(f'Calibration: {cal["prompt_tokens"]} tokens for 40000 chars -> {cpt:.3f} chars/token', flush=True)
            benchbase = initramfs(d, here / 'guest-bench.sh', ['relay_guest.py', 'bench_client.py'])
            for size in SIZES:
                chars = int((size - 90) * cpt)
                for cond in ('native', 'relay'):
                    alive(); guard.phase = f'{cond}-{size}'
                    rows = []
                    if cond == 'native':
                        seed = int(time.time() * 1000)
                        for i in ['warmup'] + list(range(nper)):
                            alive(); r = B.trial('http://127.0.0.1:8095/v1', chars, f'native-{size}-{i}-{seed}'); r.update(label='native', run=i); rows.append(r)
                    else:
                        sock = d / f'relay-b{size}.sock'; rlog = []; rl = R.HostRelay(sock, 8095, rlog); rl.start()
                        try:
                            v = L.vm(d, benchbase, 'bench', [], '/x', 3600, None, extra_qemu=vmargs(sock, False), mem='1024M', append=f'm4.chars={chars},{nper}')
                        finally: rl.close(); rl.join(3)
                        con = v['console'].replace('\r', ''); (logs / f'bench-{size}-console.log').write_text(con)
                        rows = [json.loads(l[6:]) for l in con.splitlines() if l.startswith('BENCH ')]
                        if len(rows) != nper + 1: rows.append({'error': f'guest produced {len(rows)} results', 'run': 'missing'})
                    res['bench'][f'{cond}-{size}'] = rows
                    for r in rows:
                        print(f"  {cond:<6} {size:>6} {str(r.get('run')):<6} prompt {r.get('prompt_tokens')} tok, gen {r.get('completion_tokens')}, "
                              f"TTFT {r.get('ttft_s')} s, prefill {r.get('prefill_tok_s')} tok/s, decode {r.get('decode_tok_s')} tok/s {r.get('error') or ''}", flush=True)
    finally:
        guard.phase = 'stopping'; stop_engine()
        guard.stop_flag = True; guard.join(15); llog.close()
    left = sp.run(['pgrep', '-af', 'strata'], capture_output=True, text=True).stdout.strip()
    print('Engine stopped; strata processes left:', left or 'none')
    ok_all &= not left and guard.trip is None
    table = {}
    for size in SIZES:
        for cond in ('native', 'relay'):
            rows = [r for r in res['bench'].get(f'{cond}-{size}', []) if r.get('run') != 'warmup']
            good = [r for r in rows if not r.get('error') and (r.get('completion_tokens') or 0) >= MIN_GEN]
            ph = [s for s in guard.samples if s['phase'] == f'{cond}-{size}']
            table[f'{cond}-{size}'] = dict(n_valid=len(good), n=len(rows), prompt_tokens=med([r['prompt_tokens'] for r in good]),
                                           gen_tokens_min=min((r['completion_tokens'] for r in good), default=None),
                                           ttft_s=med([r['ttft_s'] for r in good]), prefill_tok_s=med([r['prefill_tok_s'] for r in good]),
                                           decode_tok_s=med([r['decode_tok_s'] for r in good]),
                                           min_avail_gib=min((s['avail_gib'] for s in ph), default=None), min_vram_free_mib=min((s['vram_free_mib'] for s in ph), default=None))
            ok_all &= len(good) == nper
    print(f'\nMedians ({nper} measured trials per cell after 1 warm-up; trials need >= {MIN_GEN} generated tokens):')
    for size in SIZES:
        for cond in ('native', 'relay'):
            t = table[f'{cond}-{size}']
            print(f"  {size:>6} {cond:<6}: prompt {t['prompt_tokens']} tok, TTFT {t['ttft_s']} s, prefill {t['prefill_tok_s']} tok/s, decode {t['decode_tok_s']} tok/s, "
                  f"min gen {t['gen_tokens_min']}, valid {t['n_valid']}/{t['n']}, low RAM {t['min_avail_gib']} GiB, low VRAM {t['min_vram_free_mib']} MiB")
    print(f"Guards: tripped={guard.trip}; engine gate passed on {guard.gate_ok_ticks} guard ticks; GPU max {max((s['gpu_c'] for s in guard.samples), default=None)} C")
    (out / 'results.json').write_text(json.dumps(dict(res=res, table=table, guard_samples=guard.samples, guard_trip=guard.trip, pass_=ok_all), indent=1))
    print('M4.3 LIVE:', 'PASS' if ok_all else 'FAIL'); sys.exit(0 if ok_all else 1)

if __name__ == '__main__':
    main()
