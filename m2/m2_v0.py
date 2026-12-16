"""Milestone 2: fresh diskless VMs, synthetic project, excluded canary, durable 2-file export,
restore after a clean stop and after an interrupted run, older checkpoints preserved.
Guest data leaves only through a second serial port into a file; the host importer validates it.
No guest filesystem is ever mounted on the host."""
import argparse, base64, gzip, hashlib, importlib.util, json, os, re, secrets, shutil, subprocess as sp, sys, tempfile, time
from pathlib import Path

here = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location('replica', here.parent / 'mini' / 'replica.py')
replica = importlib.util.module_from_spec(spec); spec.loader.exec_module(replica)
env = {'PATH': '/usr/bin', 'HOME': '/nonexistent', 'LC_ALL': 'C', 'LANG': 'C'}

ALLOW = {'summary.txt', 'history.jsonl'}          # only these names may be exported
PROJECT_ALLOW = ['squares.c', 'notes.md']          # recipe: secrets.env is excluded
MAX_FILE = 64 * 1024
store = here / 'checkpoints'

def log(*a): print(*a, flush=True)

# ---------- image ----------
def cpio_gz(root):
    files = ['.'] + [str(p.relative_to(root)) for p in sorted(root.rglob('*'))]
    blob = replica.run(['cpio', '--null', '-o', '--format=newc', '--owner=0:0', '--quiet'], cwd=root,
                       input=('\0'.join(files) + '\0').encode())
    return replica.run(['gzip', '-n', '-1'], input=blob)

def build_base(d):
    root = d / 'base'
    inv = replica.build(root, extra='base64 sha256sum stty sleep sync wc mkdir head'.split())
    (root / 'test.sh').write_bytes((here / 'guest.sh').read_bytes())
    replica.run(['gcc', '-O1', '-s', '-o', str(root / 'init'), str(here / 'init.c')])
    proj = root / 'work' / 'project'; proj.mkdir(parents=True)
    for n in PROJECT_ALLOW: shutil.copyfile(here / 'project' / n, proj / n)
    img = cpio_gz(root)
    log(f'Base image: {len(inv)} system files, {len(img):,} bytes gzip')
    return img

def import_layer(d, ckpt):
    """Second initramfs layer holding /work/state/* from a verified checkpoint."""
    root = Path(tempfile.mkdtemp(prefix='imp-' + ckpt.name + '-', dir=d)); st = root / 'work' / 'state'; st.mkdir(parents=True)
    man = json.loads((ckpt / 'MANIFEST.json').read_text())
    for name, meta in man['files'].items():
        data = (ckpt / name).read_bytes()
        assert hashlib.sha256(data).hexdigest() == meta['sha256'], f'checkpoint {ckpt.name} corrupted: {name}'
        (st / name).write_bytes(data); (st / name).chmod(0o644)
    return cpio_gz(root)

# ---------- importer ----------
def parse_export(raw, session):
    """Strict parser. Returns (files, errors). Any error rejects the whole export."""
    errs, files = [], {}
    lines = raw.replace(b'\r', b'').decode('ascii', errors='strict').split('\n') if raw else []
    if not lines or lines[0] != f'M2EXPORT v1 session={session}':
        return {}, [f'bad or missing header: {lines[0][:60] if lines else "(empty)"}']
    i, ended = 1, False
    while i < len(lines):
        l = lines[i]
        if l == '' and i == len(lines) - 1: break
        m = re.fullmatch(r'END (\d+)', l)
        if m:
            if int(m.group(1)) != len(files) + len([e for e in errs if e.startswith('entry')]): errs.append('END count mismatch')
            ended = True; i += 1; break
        m = re.fullmatch(r'FILE (\S+) (\d+) ([0-9a-f]{64})', l)
        if not m: errs.append(f'unexpected line: {l[:60]}'); break
        name, size, h = m.group(1), int(m.group(2)), m.group(3)
        j = i + 1
        while j < len(lines) and lines[j] != 'ENDFILE': j += 1
        if j >= len(lines): errs.append(f'entry {name}: truncated (no ENDFILE)'); break
        try: data = base64.b64decode(''.join(lines[i + 1:j]), validate=True)
        except Exception: data = None
        bad = []
        if name not in ALLOW or not re.fullmatch(r'[a-z0-9][a-z0-9._-]*', name): bad.append('name not allowed')
        if name in files: bad.append('duplicate')
        if size > MAX_FILE: bad.append(f'size {size} > {MAX_FILE}')
        if data is None: bad.append('bad base64')
        elif len(data) != size: bad.append('size mismatch')
        elif hashlib.sha256(data).hexdigest() != h: bad.append('sha256 mismatch')
        if bad: errs.append(f'entry {name!r}: ' + ', '.join(bad))
        else: files[name] = data
        i = j + 1
    if not ended: errs.append('no END line (export incomplete)')
    if not errs and set(files) != ALLOW: errs.append(f'missing files: {sorted(ALLOW - set(files))}')
    return files, errs

def commit(files, session, parent):
    """Write a new checkpoint atomically; never touch older ones."""
    store.mkdir(exist_ok=True)
    nums = [int(p.name) for p in store.iterdir() if re.fullmatch(r'\d{4}', p.name)]
    cid = f'{max(nums, default=0) + 1:04d}'
    stage = store / f'.staging-{session}'; stage.mkdir()
    man = {'checkpoint': cid, 'session': session, 'parent': parent, 'time': time.strftime('%Y-%m-%dT%H:%M:%S%z'),
           'files': {n: {'size': len(b), 'sha256': hashlib.sha256(b).hexdigest()} for n, b in sorted(files.items())}}
    for n, b in files.items():
        with open(stage / n, 'wb') as f: f.write(b); f.flush(); os.fsync(f.fileno())
    with open(stage / 'MANIFEST.json', 'w') as f: json.dump(man, f, indent=1); f.flush(); os.fsync(f.fileno())
    os.rename(stage, store / cid)
    tmp = store / '.LATEST.tmp'; tmp.unlink(missing_ok=True); tmp.symlink_to(cid); os.rename(tmp, store / 'LATEST')
    fd = os.open(store, os.O_RDONLY); os.fsync(fd); os.close(fd)
    return store / cid

# ---------- one VM ----------
def vm(d, base, mode, restore_from, canary, timeout=60):
    session = secrets.token_hex(8)
    initrd = d / f'initrd-{session}.img'
    initrd.write_bytes(base + (import_layer(d, restore_from) if restore_from else b''))
    exp = d / f'export-{session}.bin'
    args = ['/usr/bin/qemu-system-x86_64', '-no-user-config', '-nodefaults', '-machine', 'q35,accel=kvm', '-cpu', 'host',
            '-smp', '1', '-m', '512M', '-display', 'none', '-nic', 'none', '-monitor', 'none', '-no-reboot',
            '-serial', 'stdio', '-chardev', f'file,id=exp,path={exp}', '-device', 'isa-serial,chardev=exp',
            '-kernel', '/boot/vmlinuz-linux-cachyos', '-initrd', str(initrd),
            '-append', f'console=ttyS0,115200 rdinit=/init panic=1 loglevel=4 m2.session={session} m2.mode={mode} m2.canary={canary}']
    t = time.monotonic(); out = b''; killed = False
    p = sp.Popen(args, env=env, stdout=sp.PIPE, stderr=sp.STDOUT, stdin=sp.DEVNULL)
    os.set_blocking(p.stdout.fileno(), False)
    while time.monotonic() - t < timeout:
        try: chunk = os.read(p.stdout.fileno(), 8192)
        except BlockingIOError: chunk = None
        if chunk: out += chunk
        if mode == 'interrupt' and b'EXPORT_PAUSED' in out and not killed:
            p.kill(); killed = True                      # hard crash mid-export (SIGKILL)
        if p.poll() is not None:
            rest = p.stdout.read() or b''; out += rest; break
        if not chunk: time.sleep(0.02)
    else:
        p.kill(); p.wait(); out += b'\n[host] TIMEOUT\n'
    elapsed = time.monotonic() - t
    raw = exp.read_bytes() if exp.exists() else b''
    return dict(session=session, mode=mode, out=out.decode(errors='replace'), rc=p.returncode, killed=killed,
                elapsed=elapsed, export=raw, restored_from=restore_from.name if restore_from else None)

def main():
    ap = argparse.ArgumentParser(description=__doc__); ap.parse_args()
    if os.geteuid() == 0: sys.exit('Run as a normal user.')
    os.nice(10)
    if store.exists() and any(store.iterdir()): sys.exit(f'{store} not empty; move it aside first.')
    logs = here / 'logs'; logs.mkdir(exist_ok=True)
    token = (here / 'project' / 'secrets.env').read_text().strip().split('=', 1)[1].encode()
    results, ok_all = [], True
    with tempfile.TemporaryDirectory(prefix='cachy-m2-', dir='/tmp') as d:
        d = Path(d)
        canary = d / 'host-canary'; canary.write_text('outside the guest')
        base = build_base(d)
        tok_in_img = token in gzip.decompress(base)
        log('Excluded canary token in base image:', 'FOUND (FAIL)' if tok_in_img else 'absent (pass)')
        ok_all &= not tok_in_img

        def step(label, mode, restore, expect_commit):
            nonlocal ok_all
            r = vm(d, base, mode, restore, canary)
            files, errs = parse_export(r['export'], r['session'])
            committed = None
            if not errs: committed = commit(files, r['session'], r['restored_from'])
            passed_guest = 'REPLICA_OK' in r['out'] and 'VM_TEST_PASS' in r['out']
            if mode == 'interrupt': good = r['killed'] and bool(errs) and committed is None
            elif mode == 'hostile': good = bool(errs) and committed is None and passed_guest
            else: good = passed_guest and committed is not None and r['rc'] == 0 and not r['killed']
            good &= token not in r['export']
            ok_all &= good
            (logs / f'{label}-serial.log').write_text(r['out'])
            (logs / f'{label}-export.bin').write_bytes(r['export'])
            row = dict(label=label, mode=mode, session=r['session'], restored_from=r['restored_from'],
                       qemu_rc=r['rc'], killed=r['killed'], elapsed_s=round(r['elapsed'], 2),
                       export_bytes=len(r['export']), import_errors=errs,
                       checkpoint=committed.name if committed else None, verdict='PASS' if good else 'FAIL')
            results.append(row)
            gl = [l for l in r['out'].splitlines() if re.match(r'(GUEST|ERROR|HOST CANARY|PROJECT|CLEAN|COMPILE|RESTORE|STATE|EXPORT|VM_TEST|\[host\])', l)]
            log(f'\n== {label} ({mode}, restore={r["restored_from"]}) {row["verdict"]}  {row["elapsed_s"]} s, qemu rc={r["rc"]}, killed={r["killed"]}')
            for l in gl: log('   ', l)
            log('    import:', 'REJECTED ' + '; '.join(errs) if errs else f'committed checkpoint {committed.name}')
            return committed

        c1 = step('A-fresh', 'fresh', None, True)
        c2 = step('B-restore-clean', 'restore', c1, True) if c1 else None
        latest_before = os.readlink(store / 'LATEST') if (store / 'LATEST').exists() else None
        step('C-interrupted', 'interrupt', c2, False) if c2 else None
        latest_after = os.readlink(store / 'LATEST') if (store / 'LATEST').exists() else None
        log(f'\nLATEST before C: {latest_before}, after C: {latest_after}', '(pass)' if latest_before == latest_after else '(FAIL)')
        ok_all &= latest_before == latest_after
        c4 = step('D-restore-after-crash', 'restore', store / latest_after, True) if latest_after else None
        step('E-hostile-export', 'hostile', c4, False) if c4 else None
        if c1: step('F-restore-oldest', 'restore', c1, True)

    # final integrity audit of every checkpoint
    log('\nCheckpoint audit:')
    store.mkdir(exist_ok=True)
    for ck in sorted(p for p in store.iterdir() if re.fullmatch(r'\d{4}', p.name)):
        man = json.loads((ck / 'MANIFEST.json').read_text())
        good = all(hashlib.sha256((ck / n).read_bytes()).hexdigest() == m['sha256'] for n, m in man['files'].items())
        good &= sorted(x.name for x in ck.iterdir()) == sorted(list(man['files']) + ['MANIFEST.json'])
        good &= all(token not in (ck / n).read_bytes() for n in man['files'])
        summ = (ck / 'summary.txt').read_text().strip()
        log(f'  {ck.name}: parent={man["parent"]} summary="{summ}" hashes+canary {"ok" if good else "BAD"}')
        ok_all &= good
    log('  LATEST ->', os.readlink(store / 'LATEST') if (store / 'LATEST').is_symlink() else None)
    leftovers = [p.name for p in store.iterdir() if p.name.startswith('.')]
    log('  staging leftovers:', leftovers or 'none'); ok_all &= not leftovers
    (logs / 'results.json').write_text(json.dumps(results, indent=1))
    log('\nMILESTONE 2:', 'PASS' if ok_all else 'FAIL')
    sys.exit(0 if ok_all else 1)

if __name__ == '__main__':
    main()
