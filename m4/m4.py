"""M4.1: Pi inside offline guests, inference only through the host relay (mock backend here).
Usage: python3 -I -B -u m4.py OUTDIR"""
import hashlib, importlib.util, json, os, re, shutil, subprocess as sp, sys, tempfile, time
from pathlib import Path
here = Path(__file__).resolve().parent
top = here.parent
def _load(name, path):
    s = importlib.util.spec_from_file_location(name, path); m = importlib.util.module_from_spec(s); s.loader.exec_module(m); return m
L = _load('m2lib', top / 'm2' / 'm2lib.py')
R = _load('relay', here / 'relay.py')
VM_ROOT = Path('/mnt/shared/AI/vm/cachy-m3')
BASE, PI = VM_ROOT / 'base-20261216-node' / 'base.img', VM_ROOT / 'pi-0.73.1' / 'pi.img'
L.ALLOW = frozenset({'summary.txt', 'session.jsonl', 'hello.c'})
L.MAX_FILE = 256 * 1024
L.EXPORT_CAP = 3 * 350 * 1024 + 4096
MEM = os.environ.get('M4_MEM', '1536M')
env = {'PATH': '/usr/bin', 'HOME': '/nonexistent', 'LC_ALL': 'C', 'LANG': 'C'}
REF = sum(i * i for i in range(1, 21))          # host reference for the task: 2870

def sha256_file(p):
    h = hashlib.sha256()
    with open(p, 'rb') as f:
        for c in iter(lambda: f.read(1 << 20), b''): h.update(c)
    return h.hexdigest()

def session_entries(b):
    out = []
    for line in b.decode('utf-8').splitlines():
        if line.strip(): out.append(json.loads(line))
    return out

def transcript(b):
    """Readable fallback: role + text/tool lines from a Pi session file, without needing Pi."""
    lines = []
    for e in session_entries(b):
        m = e.get('message') if isinstance(e.get('message'), dict) else None
        if not m: continue
        role, c = m.get('role', '?'), m.get('content')
        parts = [c] if isinstance(c, str) else []
        for p in (c if isinstance(c, list) else []):
            if not isinstance(p, dict): continue
            if p.get('type') == 'text': parts.append(p.get('text', ''))
            elif p.get('type') in ('toolCall', 'tool_use', 'toolcall'): parts.append(f"[tool call {p.get('name')}] {json.dumps(p.get('arguments') or p.get('input'))[:300]}")
            elif p.get('type') == 'thinking': continue
        if role in ('toolResult', 'tool'): parts = [f"[tool result {m.get('toolName', '')}] " + ' '.join(parts)[:300]]
        lines.append(f'**{role}**: ' + ' '.join(x.strip() for x in parts if x).strip())
    return '\n\n'.join(lines) + '\n'

# prompt key -> (word, host reference). live2/live3 extend the program to 1..30.
EXPECT = {'task1': ('RESULT', REF), 'task2': ('RECOVERED', REF), 'tamper': ('RESULT', REF), 'live': ('RESULT', REF),
          'live1': ('RESULT', REF), 'live2': ('RESULT', sum(i * i for i in range(1, 31))), 'live3': ('RESULT', sum(i * i for i in range(1, 31)))}
MOCK_EDIT = {'task1', 'task2', 'tamper'}         # scripted mock always makes this edit

def policy(files, codeword=None):
    """Production rule before publish: bounded, well-formed state, and the reported result matches the host reference."""
    why = []
    s = files.get('summary.txt', b'').decode('ascii', 'replace')
    m = re.fullmatch(r'mode=([a-z0-9]+) prompt=([a-z0-9]+) outcome=(\S+) entries=(\d+)(?: code=(\S+))?\n', s)
    if not m: return ['summary.txt malformed']
    key = m.group(2)
    if key not in EXPECT: return [f'no host reference for prompt {key}']
    want = '%s_%d' % EXPECT[key]
    if m.group(3) != want: why.append(f'outcome {m.group(3)} != host reference {want}')
    if key == 'live3' and (codeword is None or m.group(5) != codeword): why.append(f'codeword {m.group(5)} != the one given in VM 1')
    try: hello = files['hello.c'].decode('ascii')
    except (KeyError, UnicodeDecodeError): return why + ['hello.c missing or not ASCII']
    if len(hello) > 16384: why.append('hello.c too large')
    if key in MOCK_EDIT and 'i <= 20' not in hello: why.append('hello.c does not contain the expected edit')
    try: ents = session_entries(files['session.jsonl'])
    except Exception: return why + ['session.jsonl is not JSON lines']
    if not ents or len(ents) > 5000 or not all(isinstance(e, dict) for e in ents): why.append('session.jsonl shape')
    if len(ents) != int(m.group(4)): why.append('entry count mismatch')
    return why

def verifier_initramfs(d):
    root = d / 'verifier-initramfs'
    for x in ('dev', 'proc', 'work'): (root / x).mkdir(parents=True, exist_ok=True)
    sp.run(['gcc', '-O2', '-static', '-s', '-o', str(root / 'init'), str(top / 'm3' / 'init.c')], check=True, env=env)
    shutil.copyfile(f'/usr/lib/modules/{os.uname().release}/kernel/fs/overlayfs/overlay.ko.zst', root / 'overlay.ko.zst')
    shutil.copyfile(here / 'guest-pi-verify.sh', root / 'work' / 'test.sh')
    return L.cpio_gz(root)

def make_publish_check(d, vlog, codeword=None):
    """policy first; if it passes, an independent fresh VM (base disk only: no Pi, no relay) rebuilds and runs the
    candidate hello.c. Its printed number must equal the host reference, and it must have built exactly this file."""
    vbase = verifier_initramfs(d)
    def check(files):
        why = policy(files, codeword)
        if why: return why
        key = re.search(rb'prompt=([a-z0-9]+)', files['summary.txt']).group(1).decode()
        vlayer = L.layer(d, {'/work/state/hello.c': files['hello.c']}, 'pv')
        v = L.vm(d, vbase, 'verify', [vlayer], '/nonexistent-host-canary', 120, None,
                 extra_qemu=['-drive', f'file={BASE},if=virtio,format=raw,readonly=on'], mem='768M')
        saved = L.ALLOW; L.ALLOW = frozenset({'summary.txt'})          # verifier exports only its summary
        try: vf, verrs = L.parse_export(v['export'], v['session'])
        finally: L.ALLOW = saved
        vwhy = L.decide(v, vf, verrs, [])
        g = None
        if not vwhy:
            g = re.fullmatch(r'verify src=([0-9a-f]{64}) compile=(\w+) warnings=(\d+) run=(\w+) output=(-?\d+|none)\n', vf['summary.txt'].decode('ascii', 'replace'))
            if not g: vwhy = ['verifier summary malformed']
        entry = dict(prompt=key, session=v['session'], elapsed=round(v['elapsed'], 2), summary=vf.get('summary.txt', b'').decode('ascii', 'replace').strip(), refused=vwhy)
        vlog.append(entry)
        if vwhy: return ['verifier VM failed: ' + '; '.join(vwhy)]
        out = []
        if g.group(1) != hashlib.sha256(files['hello.c']).hexdigest(): out.append('verifier built a different hello.c')
        if g.group(2) != 'ok': out.append('verifier: hello.c does not compile')
        if g.group(4) != 'ok': out.append(f'verifier: program exit {g.group(4)}')
        if g.group(5) != str(EXPECT[key][1]): out.append(f'verifier ran the code and got {g.group(5)}, Pi reported {EXPECT[key][1]}')
        return out
    return check

def main():
    out = Path(sys.argv[1]).resolve(); out.mkdir(parents=True); logs = out / 'logs'; logs.mkdir(); store = out / 'checkpoints'
    os.nice(10)
    trust = json.loads((top / 'trust' / 'base-images.json').read_text())
    for img, key in ((BASE, 'base-20261216-node'), (PI, 'pi-0.73.1')):
        if sha256_file(img) != trust[key]['sha256']: sys.exit(f'{img} does not match trusted record')
    print('Base (with nodejs) and Pi images match trusted records on /home', flush=True)
    rows, ok_all = [], True
    relay_log = []
    mock = R.Mock(); msrv = R.serve_mock(mock); mport = msrv.server_address[1]
    with tempfile.TemporaryDirectory(prefix='cachy-m4-', dir='/tmp') as d:
        d = Path(d)
        root = d / 'initramfs'
        for x in ('dev', 'proc', 'work'): (root / x).mkdir(parents=True, exist_ok=True)
        sp.run(['gcc', '-O2', '-static', '-s', '-o', str(root / 'init'), str(top / 'm3' / 'init.c')], check=True, env=env)
        shutil.copyfile(f'/usr/lib/modules/{os.uname().release}/kernel/fs/overlayfs/overlay.ko.zst', root / 'overlay.ko.zst')
        shutil.copyfile(here / 'guest-m4.sh', root / 'work' / 'test.sh')
        shutil.copyfile(here / 'relay_guest.py', root / 'work' / 'relay_guest.py')
        base = L.cpio_gz(root)
        vlog = []
        publish_check = make_publish_check(d, vlog)

        def case(label, prompt, restore, expect='publish'):
            nonlocal ok_all
            if restore and not (store / restore).exists():
                ok_all = False; rows.append(dict(test=label, verdict='FAIL', refused=[f'restore point {restore} missing'])); print(f'FAIL  {label}: restore point {restore} missing')
                return {'refused': [f'restore point {restore} missing'], 'checkpoint': None}
            sock = d / f'relay-{label}.sock'
            before = len(relay_log); merr = len(mock.errors)
            relay = R.HostRelay(sock, mport, relay_log); relay.start()
            drives = ['-drive', f'file={BASE},if=virtio,format=raw,readonly=on', '-drive', f'file={PI},if=virtio,format=raw,readonly=on',
                      '-device', 'virtio-serial-pci', '-chardev', f'socket,id=relay,path={sock}', '-device', 'virtserialport,chardev=relay,name=relay0']
            try:
                r = L.run_and_maybe_publish(d, base, store, 'm4', store / restore if restore else None, [], '/nonexistent-host-canary', [],
                                            300, None, extra_policy=publish_check, extra_qemu=drives, mem=MEM, append=f'm4.prompt={prompt}')
            finally:
                relay.close(); relay.join(3)
            con = r['console'].replace('\r', '')
            (logs / f'{label}-console.log').write_text(con)
            reqs = relay_log[before:]
            ok = (r['checkpoint'] is not None) if expect == 'publish' else r['checkpoint'] is None
            ok &= len(mock.errors) == merr
            ok_all &= ok
            tm = re.search(r'^TIMING pi ([\d.]+) s$', con, re.M)
            row = dict(test=label, prompt=prompt, restored_from=restore, checkpoint=r['checkpoint'], refused=r['refused'],
                       mock_errors=mock.errors[merr:], relay_requests=len(reqs), relay_denied=sum(1 for x in reqs if x.get('status') == 403),
                       relay_dropped_fields=sorted({f for x in reqs for f in x.get('dropped', [])}),
                       ready_s=r['marks'].get('GUEST_READY'), pi_s=float(tm.group(1)) if tm else None, total_s=round(r['elapsed'], 1),
                       qemu_peak_rss_mib=round(r['qemu_peak_rss_kib'] / 1024), verdict='PASS' if ok else 'FAIL')
            rows.append(row)
            print(f"{row['verdict']}  {label:<24} -> {r['checkpoint'] or 'refused'}  ready {row['ready_s']} s, Pi {row['pi_s']} s, total {row['total_s']} s, "
                  f"QEMU peak {row['qemu_peak_rss_mib']} MiB, relay {row['relay_requests']} requests ({row['relay_denied']} denied)", flush=True)
            if r['refused']: print('      refused:', '; '.join(r['refused']))
            if row['mock_errors']: print('      mock errors:', row['mock_errors'])
            for l in con.splitlines():
                if re.match(r'(BOUNDARY|RELAY|RESUME|OUTCOME|TAMPER|GUEST ERROR|INIT FAIL)', l): print('     ', l[:160])
            return r

        case('A-task1-fresh-vm', 'task1', None)
        case('B-task2-resume-fresh-vm', 'task2', '0001')
        r = case('C-tampered-code-refused', 'tamper', None, expect='refuse')
        tamper_reason = '; '.join(r['refused'])

    msrv.shutdown()
    checks = {}
    checks['verifier VMs rebuilt Pi code for A and B and agreed (2870)'] = [x['summary'].rsplit('output=', 1)[-1] for x in vlog[:2]] == ['2870', '2870'] and not vlog[0]['refused'] and not vlog[1]['refused']
    checks['tampered hello.c (claims 2870) refused by the verifier VM'] = 'verifier ran the code and got 2871' in tamper_reason
    if (store / '0002').exists():
        sess = (store / '0002' / 'session.jsonl').read_bytes()
        tr = transcript(sess); (out / 'transcript-0002.md').write_text(tr)
        checks['transcript fallback readable without Pi (TASK-1, RESULT, TASK-2, RECOVERED)'] = all(x in tr for x in ('TASK-1', 'RESULT 2870', 'TASK-2', 'RECOVERED 2870'))
        e1 = session_entries((store / '0001' / 'session.jsonl').read_bytes()); e2 = session_entries(sess)
        checks['resumed session extends the original (same first entries)'] = e2[:len(e1)] == e1 and len(e2) > len(e1)
    tools_offered = sorted({t for q in mock.requests for t in q['tools']})
    checks['tools offered to the model: exactly read, bash, edit, write'] = tools_offered == ['bash', 'edit', 'read', 'write']
    checks['model saw tool results for every tool call (mock checks)'] = not mock.errors
    denied = [x for x in relay_log if x.get('status') == 403]
    checks['relay refused admin route, strata_mcp and other model in all 3 VMs'] = len(denied) == 9
    checks['no denied or dropped field from Pi itself'] = all(not x.get('dropped') for x in relay_log if x.get('status') == 200)
    for k, v in checks.items(): print(('PASS  ' if v else 'FAIL  ') + k)
    ok_all &= all(checks.values())
    print('fields Pi sent (from mock):', sorted({f for q in mock.requests for f in q['fields']}))
    (out / 'verifier-log.json').write_text(json.dumps(vlog, indent=1))
    (out / 'relay-log.json').write_text(json.dumps(relay_log, indent=1))
    (out / 'results.json').write_text(json.dumps(dict(rows=rows, checks=checks, mock_requests=len(mock.requests), pass_=ok_all), indent=1))
    print('M4.1 SUITE:', 'PASS' if ok_all else 'FAIL')
    sys.exit(0 if ok_all else 1)

if __name__ == '__main__':
    main()
