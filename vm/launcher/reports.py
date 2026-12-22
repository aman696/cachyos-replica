"""The commands that only show something: list, status and history."""
import json, os, re, time
from pathlib import Path

from .files import allocated, human, tree_allocated
from .session import Session
from .settings import HOME

def cmd_list(a):
    HOME.mkdir(parents=True, exist_ok=True)
    rows = []
    for d in sorted(HOME.iterdir()):
        if not (d / 'session.json').exists(): continue
        s = Session(d.name); c = s.cfg; st = s.state()
        rows.append((d.name, st['state'], c['base'], c['cpus'], c['memory'], c['storage'], len(s.checkpoints()),
                     len(list((d / 'history').glob('*.jsonl'))) if (d / 'history').exists() else 0, human(tree_allocated(d))))
    hdr = ('NAME', 'STATE', 'BASE', 'CPU', 'RAM', 'DISK', 'CKPT', 'CONV', 'ON DISK')
    w = [max(len(str(r[i])) for r in rows + [hdr]) for i in range(len(hdr))]
    for r in [hdr] + rows: print('  '.join(str(x).ljust(w[i]) for i, x in enumerate(r)))

def proc_cpu_rss(pid):
    st = Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()
    pss = int(re.search(r'^Pss:\s+(\d+)', Path(f'/proc/{pid}/smaps_rollup').read_text(), re.M).group(1)) * 1024
    rss = int(re.search(r'^VmRSS:\s+(\d+)', Path(f'/proc/{pid}/status').read_text(), re.M).group(1)) * 1024
    return (int(st[11]) + int(st[12])) / os.sysconf('SC_CLK_TCK'), rss, pss

def cmd_status(a):
    sess = Session(a.name); c = sess.cfg; s = sess.state()
    d = sess.dir
    store = dict(workspace_apparent=os.path.getsize(d / 'workspace.img'), workspace_on_disk=allocated(d / 'workspace.img'),
                 checkpoints_on_disk=tree_allocated(d / 'checkpoints') if (d / 'checkpoints').exists() else 0,
                 history_bytes=tree_allocated(d / 'history') if (d / 'history').exists() else 0, session_total=tree_allocated(d))
    out = dict(name=a.name, state=s['state'], storage=store)
    if s['state'] != 'stopped':
        out.update(boot_s=s.get('boot_s'), image_check_s=s.get('verify_s'), guest=s.get('guest'))
        if a.measure:
            pids = {'qemu': s['qemu_pid'], 'supervisor': s['supervisor_pid']}
            a0 = {k: proc_cpu_rss(p) for k, p in pids.items()}; t0 = time.monotonic()
            time.sleep(a.measure)
            a1 = {k: proc_cpu_rss(p) for k, p in pids.items()}; dt = time.monotonic() - t0
            out['idle'] = {k: dict(cpu_percent=round(100 * (a1[k][0] - a0[k][0]) / dt, 2), rss=a1[k][1], pss=a1[k][2]) for k in pids}
            out['idle']['seconds'] = round(dt, 1)
    if a.json: print(json.dumps(out, indent=1)); return
    print(f'{a.name}: {s["state"]}' + (f', booted in {s.get("boot_s")} s' if s['state'] != 'stopped' else ''))
    print(f'  limits: {c["cpus"]} CPU, {c["memory"]} RAM, {c["storage"]} workspace, {c["os_overlay"]} OS overlay')
    print(f'  network: {s.get("network", c.get("network", "none"))}' + (f' ({net_summary(sess.run / "net.log")})' if s['state'] != 'stopped' and c.get('network') in ('internet', 'tor') else ''))
    print(f'  storage: workspace {human(store["workspace_on_disk"])} used of {human(store["workspace_apparent"])}, '
          f'checkpoints {human(store["checkpoints_on_disk"])}, history {human(store["history_bytes"])}, total {human(store["session_total"])}')
    if 'idle' in out:
        for k in ('qemu', 'supervisor'):
            i = out['idle'][k]; print(f'  idle {k}: {i["cpu_percent"]} % of one CPU, RSS {human(i["rss"])}, PSS {human(i["pss"])} (over {out["idle"]["seconds"]} s)')

def net_summary(path):
    try: recs = [json.loads(l) for l in path.read_text().splitlines()]
    except (OSError, ValueError): return 'no log'
    closed = [r for r in recs if r.get('event') == 'closed']
    return (f'{len(closed)} connection(s), {human(sum(r.get("sent", 0) for r in closed))} sent, {human(sum(r.get("received", 0) for r in closed))} received, '
            f'{sum(r.get("event") == "refused" for r in recs)} refused; log {path}')

def transcript(b):
    """Readable conversation from a Pi session file (host side, no VM or Pi needed)."""
    lines = []
    for raw in b.decode('utf-8').splitlines():
        if not raw.strip(): continue
        m = json.loads(raw).get('message')
        if not isinstance(m, dict): continue
        role, c = m.get('role', '?'), m.get('content')
        parts = [c] if isinstance(c, str) else []
        for p in (c if isinstance(c, list) else []):
            if not isinstance(p, dict): continue
            if p.get('type') == 'text': parts.append(p.get('text', ''))
            elif p.get('type') in ('toolCall', 'tool_use'): parts.append(f"[tool call {p.get('name')}] {json.dumps(p.get('arguments') or p.get('input'))[:300]}")
        if role == 'toolResult': parts = [f"[tool result {m.get('toolName', '')}] " + ' '.join(parts)[:300]]
        lines.append(f'**{role}**: ' + ' '.join(x.strip() for x in parts if x).strip())
    return '\n\n'.join(lines) + '\n'

def cmd_history(a):
    sess = Session(a.name); sess.cfg
    if sess.running(): sess.request('history')
    files = sorted((sess.dir / 'history').glob('*.jsonl')) if (sess.dir / 'history').exists() else []
    if not files: print('no conversation history yet'); return

    for f in files:
        n = len([l for l in f.read_text().splitlines() if l.strip()])
        print(f'{f.name}: {n} entries, {human(f.stat().st_size)}')
        if a.transcript: print(transcript(f.read_bytes()))
