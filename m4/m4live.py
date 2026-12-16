"""M4.2: live Qwen (host Strata, MCP off) via the restricted relay vs native. Follows the standing rules:
AC power only, engine at nice 10 via the existing launcher (its own guards), extra guard sampling here, one engine,
engine stopped at the end (only the process group this script started).
Usage: python3 -I -B -u m4live.py OUTDIR [N_SHORT N_LONG]"""
import importlib.util, json, os, re, shutil, signal, statistics, subprocess as sp, sys, tempfile, threading, time, urllib.request
from pathlib import Path
here = Path(__file__).resolve().parent
top = here.parent
def _load(name, path):
    s = importlib.util.spec_from_file_location(name, path); m = importlib.util.module_from_spec(s); s.loader.exec_module(m); return m
M4 = _load('m4', here / 'm4.py'); L = M4.L; R = M4.R
B = _load('bench_client', here / 'bench_client.py')
QWEN = Path('/mnt/shared/AI/qwen4')
env = {'PATH': '/usr/bin', 'HOME': '/nonexistent', 'LC_ALL': 'C', 'LANG': 'C'}

def meminfo():
    d = {}
    for l in open('/proc/meminfo'):
        k, v = l.split(':'); d[k] = int(v.split()[0]) / 2**20
    return d

def gpu():
    o = sp.run(['nvidia-smi', '--query-gpu=memory.free,temperature.gpu', '--format=csv,noheader,nounits'], capture_output=True, text=True, timeout=10).stdout
    f, t = o.strip().split(','); return float(f), float(t)

def on_ac(): return any(p.read_text().strip() == '1' for p in Path('/sys/class/power_supply').glob('*/online'))

class Guard(threading.Thread):
    """Samples every 5 s; trips on the user's floors. Tripping stops the engine at once."""
    def __init__(self, on_trip):
        super().__init__(daemon=True); self.on_trip, self.stop_flag, self.samples, self.trip = on_trip, False, [], None
    def run(self):
        while not self.stop_flag:
            m = meminfo(); vf, gt = gpu()
            s = dict(t=round(time.time()), avail_gib=round(m['MemAvailable'], 2), commit_gib=round(m['CommitLimit'] - m['Committed_AS'], 2),
                     swap_gib=round(m['SwapFree'], 2), vram_free_mib=vf, gpu_c=gt, ac=on_ac())
            self.samples.append(s)
            why = [k for k, floor in (('avail_gib', 1.5), ('commit_gib', 2), ('swap_gib', 2), ('vram_free_mib', 300)) if s[k] < floor]
            if not s['ac']: why.append('on battery')
            if gt >= 92: why.append('GPU >= 92 C')
            if why and not self.trip: self.trip = why; self.on_trip(why)
            time.sleep(5)

def models_loaded():
    try:
        with urllib.request.urlopen('http://127.0.0.1:8095/v1/models', timeout=3) as r: return b'"loaded"' in r.read()
    except Exception: return False

def med(xs): xs = [x for x in xs if x is not None]; return round(statistics.median(xs), 2) if xs else None

def main():
    out = Path(sys.argv[1]).resolve(); out.mkdir(parents=True); logs = out / 'logs'; logs.mkdir()
    ns, nl = (int(sys.argv[2]), int(sys.argv[3])) if len(sys.argv) > 3 else (5, 5)
    if not on_ac(): sys.exit('Not on AC power: heavy tests wait for AC (rule). Not starting.')
    if models_loaded() or sp.run(['pgrep', '-f', 'strata'], capture_output=True).stdout: sys.exit('An engine is already running; one engine at a time. Not starting.')
    m = meminfo(); vf, _ = gpu()
    print(f'Before: AC on, MemAvailable {m["MemAvailable"]:.1f} GiB, VRAM free {vf:.0f} MiB', flush=True)
    trust = json.loads((top / 'trust' / 'base-images.json').read_text())
    for img, key in ((M4.BASE, 'base-20261216-node'), (M4.PI, 'pi-0.73.1')):
        if M4.sha256_file(img) != trust[key]['sha256']: sys.exit(f'{img} does not match trusted record')
    t_start = time.monotonic()
    launcher_log = open(logs / 'launcher.log', 'wb')
    eng = sp.Popen(['bash', 'run-qwen4.sh', '--ctx', '131072'], cwd=QWEN, stdout=launcher_log, stderr=sp.STDOUT, start_new_session=True)
    stopped = threading.Event()
    def stop_engine(why=None):
        if stopped.is_set(): return
        stopped.set()
        if why: print('GUARD TRIP:', why, '-> stopping engine', flush=True)
        sp.run(['bash', 'run-qwen4.sh', '--stop'], cwd=QWEN, capture_output=True, timeout=120)
        try: eng.wait(90)
        except sp.TimeoutExpired:
            os.killpg(eng.pid, signal.SIGTERM)
            try: eng.wait(30)
            except sp.TimeoutExpired: os.killpg(eng.pid, signal.SIGKILL); eng.wait()
    guard = Guard(stop_engine); guard.start()
    result = {'native': [], 'relay': [], 'pi_live': None, 'mcp_check': None}
    ok_all = True
    try:
        while not models_loaded():
            if eng.poll() is not None or stopped.is_set(): raise SystemExit('engine exited before it was ready (see logs/launcher.log)')
            if time.monotonic() - t_start > 600: raise SystemExit('engine not ready in 600 s')
            time.sleep(2)
        load_s = round(time.monotonic() - t_start, 1)
        # the launcher starts the server in its own session, so walk the process tree from our launcher pid
        def descendants(root):
            kids = {}
            for st in Path('/proc').glob('[0-9]*/stat'):
                try: f = st.read_text().rsplit(')', 1)[1].split(); kids.setdefault(int(f[1]), []).append(int(st.parent.name))
                except (OSError, IndexError, ValueError): pass
            out, todo = [], [root]
            while todo:
                x = todo.pop(); out.append(x); todo += kids.get(x, [])
            return out
        engine_args = []
        for pid in descendants(eng.pid):
            try: a = Path(f'/proc/{pid}/cmdline').read_bytes().replace(b'\0', b' ').decode('utf-8', 'replace').strip()
            except OSError: continue
            if 'server.py' in a and '--engine strata' in a: engine_args.append(f'{pid} {a}')
        mcp_off = bool(engine_args) and all('--mcp-config' not in l for l in engine_args) and any('--offline' in l for l in engine_args)
        result['mcp_check'] = dict(mcp_config_absent=all('--mcp-config' not in l for l in engine_args), offline_flag=any('--offline' in l for l in engine_args),
                                   engine_cmd=[re.sub(r'\s+', ' ', l)[:400] for l in engine_args])
        print(f'Engine ready in {load_s} s; host MCP off (--offline, no --mcp-config): {mcp_off}', flush=True)
        ok_all &= mcp_off
        # native
        seed = int(time.time() * 1000)
        for kind, i in [('short', 'warmup')] + [('short', i) for i in range(ns)] + [('long', 'warmup')] + [('long', i) for i in range(nl)]:
            if stopped.is_set(): raise SystemExit('guard stopped the engine')
            r = B.one('http://127.0.0.1:8095/v1', kind, f'native-{kind}-{i}-{seed}'); r.update(label='native', run=i)
            result['native'].append(r); print('  native', kind, i, {k: r.get(k) for k in ('prompt_tokens', 'ttft_s', 'decode_tok_s', 'prefill_tok_s', 'error')}, flush=True)
        # relay, in a fresh VM
        with tempfile.TemporaryDirectory(prefix='cachy-m4live-', dir='/tmp') as d:
            d = Path(d)
            def initramfs(script, extra):
                root = d / ('ir-' + script.stem)
                for x in ('dev', 'proc', 'work'): (root / x).mkdir(parents=True, exist_ok=True)
                sp.run(['gcc', '-O2', '-static', '-s', '-o', str(root / 'init'), str(top / 'm3' / 'init.c')], check=True, env=env)
                shutil.copyfile(f'/usr/lib/modules/{os.uname().release}/kernel/fs/overlayfs/overlay.ko.zst', root / 'overlay.ko.zst')
                shutil.copyfile(script, root / 'work' / 'test.sh')
                for x in extra: shutil.copyfile(here / x, root / 'work' / x)
                return L.cpio_gz(root)
            def vmargs(sock, with_pi):
                a = ['-drive', f'file={M4.BASE},if=virtio,format=raw,readonly=on']
                if with_pi: a += ['-drive', f'file={M4.PI},if=virtio,format=raw,readonly=on']
                return a + ['-device', 'virtio-serial-pci', '-chardev', f'socket,id=relay,path={sock}', '-device', 'virtserialport,chardev=relay,name=relay0']
            relay_log = []
            sock = d / 'relay-bench.sock'; rl = R.HostRelay(sock, 8095, relay_log); rl.start()
            try:
                v = L.vm(d, initramfs(here / 'guest-bench.sh', ['relay_guest.py', 'bench_client.py']), 'bench', [], '/x', 1800, None,
                         extra_qemu=vmargs(sock, False), mem='1024M', append=f'm4.n={ns},{nl}')
            finally: rl.close(); rl.join(3)
            con = v['console'].replace('\r', ''); (logs / 'relay-bench-console.log').write_text(con)
            for l in con.splitlines():
                if l.startswith('BENCH '):
                    r = json.loads(l[6:]); result['relay'].append(r)
                    print('  relay ', r['kind'], r['run'], {k: r.get(k) for k in ('prompt_tokens', 'ttft_s', 'decode_tok_s', 'prefill_tok_s', 'error')}, flush=True)
            if stopped.is_set(): raise SystemExit('guard stopped the engine')
            # Pi with live Qwen, in a fresh VM, publish policy as in M4.1
            store = out / 'checkpoints'; sock2 = d / 'relay-pi.sock'; pi_log = []
            rl2 = R.HostRelay(sock2, 8095, pi_log); rl2.start()
            try:
                r = L.run_and_maybe_publish(d, initramfs(here / 'guest-m4.sh', ['relay_guest.py']), store, 'm4', None, [], '/x', [], 900, None,
                                            extra_policy=M4.policy, extra_qemu=vmargs(sock2, True), mem=M4.MEM, append='m4.prompt=live')
            finally: rl2.close(); rl2.join(3)
            con = r['console'].replace('\r', ''); (logs / 'pi-live-console.log').write_text(con)
            (out / 'relay-log-pi.json').write_text(json.dumps(pi_log, indent=1))
            tm = re.search(r'^TIMING pi ([\d.]+) s$', con, re.M)
            result['pi_live'] = dict(checkpoint=r['checkpoint'], refused=r['refused'], pi_s=float(tm.group(1)) if tm else None,
                                     relay_requests=len(pi_log), denied=sum(1 for x in pi_log if x.get('status') == 403),
                                     dropped=sorted({f for x in pi_log for f in x.get('dropped', [])}),
                                     outcome=(re.search(r'^OUTCOME (.*)$', con, re.M) or [None, None])[1])
            print(f"Pi live: {'published ' + r['checkpoint'] if r['checkpoint'] else 'refused: ' + '; '.join(r['refused'])}; "
                  f"{result['pi_live']['outcome']}; Pi {result['pi_live']['pi_s']} s, {len(pi_log)} relay requests", flush=True)
            for l in con.splitlines():
                if re.match(r'(PI> |PI-ERR|GUEST ERROR|RELAY|BOUNDARY)', l): print('     ', l[:170])
            if store.exists() and r['checkpoint']: (out / 'transcript-pi-live.md').write_text(M4.transcript((store / r['checkpoint'] / 'session.jsonl').read_bytes()))
    finally:
        stop_engine()
        guard.stop_flag = True; guard.join(10)
        launcher_log.close()
    left = sp.run(['pgrep', '-af', 'strata'], capture_output=True, text=True).stdout.strip()
    print('Engine stopped; strata processes left:', left or 'none', flush=True)
    ok_all &= not left and guard.trip is None
    # summary
    def summ(rows, kind):
        rs = [r for r in rows if r['kind'] == kind and r['run'] != 'warmup' and not r.get('error')]
        return dict(n=len(rs), ttft_s=med([r['ttft_s'] for r in rs]), decode_tok_s=med([r['decode_tok_s'] for r in rs]),
                    prefill_tok_s=med([r['prefill_tok_s'] for r in rs]), prompt_tokens=med([r['prompt_tokens'] for r in rs]))
    table = {c: {k: summ(result[c], k) for k in ('short', 'long')} for c in ('native', 'relay')}
    errs = [r for c in ('native', 'relay') for r in result[c] if r.get('error')]
    print('\nMedians (5 runs each unless noted):')
    for k in ('short', 'long'):
        n, r = table['native'][k], table['relay'][k]
        print(f"  {k:<5} native: TTFT {n['ttft_s']} s, decode {n['decode_tok_s']} tok/s, prefill {n['prefill_tok_s']} tok/s ({n['prompt_tokens']} prompt tok, n={n['n']})")
        print(f"  {k:<5} relay : TTFT {r['ttft_s']} s, decode {r['decode_tok_s']} tok/s, prefill {r['prefill_tok_s']} tok/s ({r['prompt_tokens']} prompt tok, n={r['n']})")
    mins = {k: min(s[k] for s in guard.samples) for k in ('avail_gib', 'vram_free_mib', 'commit_gib')} if guard.samples else {}
    print(f"Guards: tripped={guard.trip}; lowest MemAvailable {mins.get('avail_gib')} GiB, lowest VRAM free {mins.get('vram_free_mib')} MiB, "
          f"max GPU {max((s['gpu_c'] for s in guard.samples), default=None)} C over {len(guard.samples)} samples")
    ok_all &= not errs and all(table[c][k]['n'] == (ns if k == 'short' else nl) for c in table for k in ('short', 'long'))
    ok_all &= bool(result['pi_live'] and result['pi_live']['checkpoint'])
    (out / 'results.json').write_text(json.dumps(dict(result=result, table=table, guard_samples=guard.samples, guard_trip=guard.trip,
                                                       errors=errs, pass_=ok_all), indent=1))
    print('M4.2:', 'PASS' if ok_all else 'FAIL')
    sys.exit(0 if ok_all else 1)

if __name__ == '__main__':
    main()
