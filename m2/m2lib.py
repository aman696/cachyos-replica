"""M2.1 production logic: build, run one VM with bounded collection, parse, decide, publish, restore.
Test expectations live elsewhere (m2.py, m2unit.py). Nothing here trusts guest content; guest markers,
nonces and hashes are necessary conditions for publication, never proof that the content is good."""
import base64, hashlib, importlib.util, json, os, re, secrets, selectors, shutil, socket, stat, subprocess as sp, tempfile, time
from pathlib import Path

here = Path(__file__).resolve().parent
_spec = importlib.util.spec_from_file_location('replica', here.parent / 'mini' / 'replica.py')
replica = importlib.util.module_from_spec(_spec); _spec.loader.exec_module(replica)
env = {'PATH': '/usr/bin', 'HOME': '/nonexistent', 'LC_ALL': 'C', 'LANG': 'C'}

ALLOW = frozenset({'summary.txt', 'history.jsonl'})   # exact exported file set
PROJECT_ALLOW = ['squares.c', 'notes.md']             # recipe; secrets.env is excluded
MAX_FILE = 64 * 1024
# base64 at 76 cols: 4/3 * 65536 + newlines ~= 88.6 KiB per file; plus headers. Hard cap on raw bytes received.
EXPORT_CAP = 2 * 90 * 1024 + 4096
CONSOLE_CAP = 1024 * 1024
TIMEOUT = 60
DIAG = 120                                            # max chars of guest text quoted in a diagnostic

class Reject(Exception): pass
class CheckpointError(Exception): pass

def _q(b): return repr(b[:DIAG])

# ---------- image ----------
def cpio_gz(root):
    files = ['.'] + [str(p.relative_to(root)) for p in sorted(root.rglob('*'))]
    blob = replica.run(['cpio', '--null', '-o', '--format=newc', '--owner=0:0', '--quiet'], cwd=root,
                       input=('\0'.join(files) + '\0').encode())
    return replica.run(['gzip', '-n', '-1'], input=blob)

def build_base(d, guest_script=None, extra=()):
    root = d / 'base'
    inv = replica.build(root, extra='base64 sha256sum stty sleep sync wc mkdir head'.split() + list(extra))
    (root / 'test.sh').write_bytes((guest_script or here / 'guest.sh').read_bytes())
    replica.run(['gcc', '-O1', '-s', '-o', str(root / 'init'), str(here / 'init.c')])
    proj = root / 'work' / 'project'; proj.mkdir(parents=True, exist_ok=True)
    for n in PROJECT_ALLOW: shutil.copyfile(here / 'project' / n, proj / n)
    (root / 'sys').mkdir(exist_ok=True)
    return cpio_gz(root), len(inv)

def layer(d, files, prefix):
    """Extra initramfs layer: files is {guest_path: bytes}."""
    root = Path(tempfile.mkdtemp(prefix='layer-', dir=d))
    for gp, data in files.items():
        p = root / gp.lstrip('/'); p.parent.mkdir(parents=True, exist_ok=True); p.write_bytes(data); p.chmod(0o644)
    return cpio_gz(root)

# ---------- checkpoint store ----------
def _fsync_dir(p):
    fd = os.open(p, os.O_RDONLY | os.O_DIRECTORY)
    try: os.fsync(fd)
    finally: os.close(fd)

def resolve_latest(store):
    l = store / 'LATEST'
    if not l.exists() and not l.is_symlink(): return None
    if not l.is_symlink(): raise CheckpointError('LATEST is not a symlink')
    t = os.readlink(l)
    if not re.fullmatch(r'\d{4}', t): raise CheckpointError(f'LATEST points outside the store: {t!r}')
    return store / t

def validate_checkpoint(ck):
    """Re-validate a stored checkpoint before any restore. Returns {name: bytes}."""
    st = os.lstat(ck)
    if not stat.S_ISDIR(st.st_mode): raise CheckpointError(f'{ck.name}: not a real directory')
    names = {e.name for e in os.scandir(ck)}
    if names != set(ALLOW) | {'MANIFEST.json'}: raise CheckpointError(f'{ck.name}: unexpected entries {sorted(names ^ (set(ALLOW) | {"MANIFEST.json"}))}')
    for n in names:
        if not stat.S_ISREG(os.lstat(ck / n).st_mode): raise CheckpointError(f'{ck.name}/{n}: not a regular file')
    if os.lstat(ck / 'MANIFEST.json').st_size > 16384: raise CheckpointError(f'{ck.name}: manifest too large')
    try: man = json.loads((ck / 'MANIFEST.json').read_text())
    except Exception as e: raise CheckpointError(f'{ck.name}: manifest unreadable ({type(e).__name__})')
    if not isinstance(man, dict) or not isinstance(man.get('files'), dict) or set(man['files']) != set(ALLOW):
        raise CheckpointError(f'{ck.name}: manifest file set wrong')
    out = {}
    for n in sorted(ALLOW):
        meta = man['files'][n]
        size = os.lstat(ck / n).st_size
        if size > MAX_FILE or size != meta.get('size'): raise CheckpointError(f'{ck.name}/{n}: size {size} vs manifest {meta.get("size")}')
        data = (ck / n).read_bytes()
        if hashlib.sha256(data).hexdigest() != meta.get('sha256'): raise CheckpointError(f'{ck.name}/{n}: sha256 mismatch')
        out[n] = data
    return out

def restore_layer(d, ck):
    files = validate_checkpoint(ck)
    return layer(d, {f'/work/state/{n}': b for n, b in files.items()}, 'restore')

def publish(store, files, session, parent):
    """Last step only. Staging -> fsync files+dir -> atomic rename -> fsync store -> atomic LATEST swap -> fsync."""
    store.mkdir(exist_ok=True)
    nums = [int(p.name) for p in store.iterdir() if re.fullmatch(r'\d{4}', p.name)]
    cid = f'{max(nums, default=0) + 1:04d}'
    stage = store / f'.staging-{session}'; stage.mkdir()
    man = {'checkpoint': cid, 'session': session, 'parent': parent, 'time': time.strftime('%Y-%m-%dT%H:%M:%S%z'),
           'files': {n: {'size': len(b), 'sha256': hashlib.sha256(b).hexdigest()} for n, b in sorted(files.items())}}
    for n, b in files.items():
        with open(stage / n, 'xb') as f: f.write(b); f.flush(); os.fsync(f.fileno())
    with open(stage / 'MANIFEST.json', 'x') as f: json.dump(man, f, indent=1); f.flush(); os.fsync(f.fileno())
    _fsync_dir(stage)
    os.rename(stage, store / cid)
    _fsync_dir(store)
    tmp = store / '.LATEST.tmp'; tmp.unlink(missing_ok=True); tmp.symlink_to(cid); os.rename(tmp, store / 'LATEST')
    _fsync_dir(store)
    return store / cid

# ---------- parser ----------
def parse_export(raw, session):
    """Strict, bounded. Returns (files, errors). Any error means reject the whole export."""
    if len(raw) > EXPORT_CAP: return {}, [f'export larger than cap {EXPORT_CAP}']
    try: text = raw.decode('ascii')
    except UnicodeDecodeError as e: return {}, [f'non-ASCII byte at offset {e.start}']
    text = text.replace('\r', '')
    if not text.endswith('\n'): return {}, ['export does not end with a newline (incomplete)']
    lines = text[:-1].split('\n')
    if lines[0] != f'M2EXPORT v1 session={session}': return {}, [f'bad header: {_q(lines[0])}']
    files, errs, i, nfile = {}, [], 1, 0
    while i < len(lines):
        l = lines[i]
        m = re.fullmatch(r'END (\d{1,3})', l)
        if m:
            if int(m.group(1)) != nfile: errs.append(f'END says {m.group(1)}, saw {nfile} entries')
            if i != len(lines) - 1: errs.append(f'{len(lines) - 1 - i} line(s) after END')
            break
        m = re.fullmatch(r'FILE (\S{1,64}) (\d{1,7}) ([0-9a-f]{64})', l)
        if not m: errs.append(f'unexpected line {i}: {_q(l)}'); break
        nfile += 1
        name, size, h = m.group(1), int(m.group(2)), m.group(3)
        try: j = lines.index('ENDFILE', i + 1)
        except ValueError: errs.append(f'entry {name!r}: truncated (no ENDFILE)'); break
        bad = []
        if name not in ALLOW: bad.append('name not allowed')
        if name in files: bad.append('duplicate')
        if size > MAX_FILE: bad.append(f'declared size {size} > {MAX_FILE}')
        body = ''.join(lines[i + 1:j])
        if not re.fullmatch(r'[A-Za-z0-9+/]*={0,2}', body): bad.append('invalid base64 characters')
        else:
            try: data = base64.b64decode(body, validate=True)
            except Exception: data = None; bad.append('invalid base64')
            if data is not None:
                if len(data) != size: bad.append(f'size mismatch {len(data)} vs {size}')
                elif hashlib.sha256(data).hexdigest() != h: bad.append('sha256 mismatch')
        if bad: errs.append(f'entry {name[:40]!r}: ' + ', '.join(bad))
        else: files[name] = data
        i = j + 1
    else:
        errs.append('no END line (export incomplete)')
    if not errs and set(files) != ALLOW: errs.append(f'file set {sorted(files)} != {sorted(ALLOW)}')
    return (files if not errs else {}), errs

# ---------- policy ----------
def decide(run, files, parse_errs, excluded_tokens):
    """Production publication policy. Returns a list of reasons to refuse; empty list = publish."""
    why = list(parse_errs)
    if run['timeout']: why.append('VM timed out')
    if run['killed']: why.append('VM was killed before a clean stop')
    if run['rc'] != 0: why.append(f'QEMU exit status {run["rc"]}')
    if run['export_overflow']: why.append(f'export channel exceeded {EXPORT_CAP} bytes')
    if run['console_overflow']: why.append(f'console exceeded {CONSOLE_CAP} bytes')
    if run['connect_error']: why.append(run['connect_error'])
    con = run['console']
    if 'VM_TEST_FAIL' in con or 'VM_TEST_PASS' not in con: why.append('guest did not report VM_TEST_PASS')
    if 'REPLICA_OK' not in con: why.append('guest did not report REPLICA_OK')
    for t in excluded_tokens:
        if t in run['export'] or any(t in b for b in files.values()): why.append('excluded fixture content found in export')
    return why

# ---------- one VM, bounded collection ----------
def vm(d, base, mode, layers=(), canary='/nonexistent-canary', timeout=TIMEOUT, kill_on=None, extra_qemu=(), mem='512M',
       marks=('GUEST_READY',), append=''):
    session = secrets.token_hex(8)
    initrd = d / f'initrd-{session}.img'
    initrd.write_bytes(base + b''.join(layers))
    sock_path = d / f'exp-{session}.sock'
    srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM); srv.bind(str(sock_path)); srv.listen(1)
    args = ['/usr/bin/qemu-system-x86_64', '-no-user-config', '-nodefaults', '-machine', 'q35,accel=kvm', '-cpu', 'host',
            '-smp', '1', '-m', mem, '-display', 'none', '-nic', 'none', '-monitor', 'none', '-no-reboot',
            '-serial', 'stdio', '-chardev', f'socket,id=exp,path={sock_path}', '-device', 'isa-serial,chardev=exp',
            *extra_qemu, '-kernel', '/boot/vmlinuz-linux-cachyos', '-initrd', str(initrd),
            '-append', f'console=ttyS0,115200 rdinit=/init panic=1 loglevel=4 m2.session={session} m2.mode={mode} m2.canary={canary} {append}'.rstrip()]
    r = dict(session=session, mode=mode, killed=False, timeout=False, export_overflow=False, console_overflow=False,
             connect_error=None, marks={}, qemu_peak_rss_kib=0)
    con, exp, conn = bytearray(), bytearray(), None
    t0 = time.monotonic()
    p = sp.Popen(args, env=env, stdout=sp.PIPE, stderr=sp.STDOUT, stdin=sp.DEVNULL)
    sel = selectors.DefaultSelector()
    os.set_blocking(p.stdout.fileno(), False); sel.register(p.stdout, selectors.EVENT_READ, 'con')
    srv.setblocking(False); sel.register(srv, selectors.EVENT_READ, 'srv')
    def stop(flag):
        if p.poll() is None: p.kill(); r[flag] = True
    try:
        while True:
            if time.monotonic() - t0 > timeout: stop('timeout'); break
            try:
                for ln in open(f'/proc/{p.pid}/status'):
                    if ln.startswith('VmHWM:'): r['qemu_peak_rss_kib'] = max(r['qemu_peak_rss_kib'], int(ln.split()[1]))
            except (FileNotFoundError, ProcessLookupError, ValueError): pass
            for key, _ in sel.select(0.1):
                if key.data == 'srv':
                    conn, _a = srv.accept(); conn.setblocking(False)
                    sel.unregister(srv); sel.register(conn, selectors.EVENT_READ, 'exp')
                    continue
                try: chunk = os.read(key.fileobj.fileno(), 65536)
                except BlockingIOError: continue
                if not chunk:
                    sel.unregister(key.fileobj); continue
                if key.data == 'con':
                    con += chunk
                    for m in marks:
                        if m not in r['marks'] and m.encode() in con: r['marks'][m] = round(time.monotonic() - t0, 3)
                    if len(con) > CONSOLE_CAP: del con[CONSOLE_CAP:]; r['console_overflow'] = True; stop('killed')
                    elif kill_on and kill_on.encode() in con: stop('killed')
                else:
                    exp += chunk
                    if len(exp) > EXPORT_CAP: del exp[EXPORT_CAP + 1:]; r['export_overflow'] = True; stop('killed')
            if p.poll() is not None:
                # drain what is already buffered, still bounded
                for key in list(sel.get_map().values()):
                    if key.data == 'srv': continue
                    try:
                        while True:
                            chunk = os.read(key.fileobj.fileno(), 65536)
                            if not chunk: break
                            buf = con if key.data == 'con' else exp
                            cap = CONSOLE_CAP if key.data == 'con' else EXPORT_CAP + 1
                            buf += chunk
                            if len(buf) > cap: del buf[cap:]; r['console_overflow' if key.data == 'con' else 'export_overflow'] = True; break
                    except (BlockingIOError, OSError): pass
                break
    finally:
        if p.poll() is None: p.kill()
        p.wait()
        sel.close(); srv.close()
        if conn: conn.close()
        sock_path.unlink(missing_ok=True); initrd.unlink(missing_ok=True)
    if conn is None: r['connect_error'] = 'export channel never connected'
    r.update(rc=p.returncode, elapsed=time.monotonic() - t0, console=con.decode(errors='replace'), export=bytes(exp))
    return r

def run_and_maybe_publish(d, base, store, mode, restore_from=None, extra_layers=(), canary='/nonexistent-canary',
                          excluded_tokens=(), timeout=TIMEOUT, kill_on=None, extra_policy=None, **vmkw):
    """Production path: run, parse, decide, and publish only if decide() returns no reasons."""
    layers = ([restore_layer(d, restore_from)] if restore_from else []) + list(extra_layers)
    r = vm(d, base, mode, layers, canary, timeout, kill_on, **vmkw)
    files, errs = parse_export(r['export'], r['session'])
    why = decide(r, files, errs, excluded_tokens)
    if extra_policy and files: why += extra_policy(files)   # e.g. review of a carried change; still before publish
    r['refused'] = why
    r['checkpoint'] = None if why else publish(store, files, r['session'], restore_from.name if restore_from else None).name
    r['restored_from'] = restore_from.name if restore_from else None
    return r
