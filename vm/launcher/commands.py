"""The commands that create, run, change and destroy sessions. Those that only show something are in reports.py."""
import argparse, json, os, re, select, shlex, shutil, signal, socket, subprocess as sp, sys, termios, time, tty
from pathlib import Path

from .files import atomic_write, copy_sparse, human, sha256_file, size_bytes
from .imports import plan_import, stage_import
from .manifest import image_path, load_manifest
from .session import Session, make_checkpoint, store_history
from .settings import HERE, HOME, RUNTIME, CachyError

def cmd_create(a):
    cfg = load_manifest(a.manifest, a.name)
    sess = Session(cfg['name'])
    if sess.dir.exists(): raise CachyError(f'session {cfg["name"]} already exists')
    for rec in [cfg['base']] + cfg['disks']: image_path(rec)
    plan, refused, total = plan_import(cfg['import_files']) if cfg['import_files'] else ([], [], 0)
    HOME.mkdir(parents=True, exist_ok=True)
    tmp = HOME / f'.{cfg["name"]}.creating'; shutil.rmtree(tmp, ignore_errors=True); tmp.mkdir()
    img = tmp / 'workspace.img'
    with open(img, 'wb') as f: f.truncate(size_bytes(cfg['storage'], 'storage'))
    sp.run(['mkfs.ext4', '-q', '-F', '-L', 'workspace', '-m', '0', '-E', 'root_owner=0:0,lazy_itable_init=1,lazy_journal_init=1', str(img)], check=True)
    shutil.copyfile(a.manifest, tmp / 'manifest.toml')
    atomic_write(tmp / 'session.json', json.dumps(dict(cfg, created=time.strftime('%Y-%m-%dT%H:%M:%S%z')), indent=1))
    (tmp / 'history').mkdir()
    os.rename(tmp, sess.dir)
    print(f'created {cfg["name"]}: {cfg["cpus"]} CPU, {cfg["memory"]} RAM, {cfg["storage"]} workspace, OS overlay {cfg["os_overlay"]}, '
          f'base {cfg["base"]}{", disks " + ", ".join(cfg["disks"]) if cfg["disks"] else ""}{", model via relay" if cfg["model"] else ""}, network {cfg["network"]}')
    if cfg['import_files']: _report_import(*stage_import(sess.dir, cfg['import_files'], cfg['import_to']), cfg['import_to'])

def _report_import(staged, refused, to):
    for src, rel, n, h in staged: print(f'  import {src} -> /workspace/{rel} ({human(n)}, sha256 {h[:12]})')
    for src, why in refused: print(f'  REFUSED {src}: {why}')
    if staged: print(f'  {len(staged)} file(s) staged; copied into the guest at the next start')

def cmd_import(a):
    sess = Session(a.name); cfg = sess.cfg
    to = a.to or cfg['import_to']
    if not re.fullmatch(r'/workspace(/[A-Za-z0-9._+@-]+)*', to) or '/..' in to: raise CachyError('--to must be under /workspace')
    _report_import(*stage_import(sess.dir, a.paths, to), to)
    if sess.running(): print('  (session is running: stop and start it to apply)')

def wait_state(sess, want, timeout, supervisor=None):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        s = sess.state()
        if s.get('state') in want: return s
        if supervisor and supervisor.poll() is not None: return sess.failure(supervisor.pid)   # it ended: nothing more to wait for
        time.sleep(0.1)
    return sess.state()

def start(sess, helper=False):
    if sess.running(): return sess.state()
    if sess.cfg.get('layers') and not helper:      # sessions saved by older versions; an empty list is fine
        raise CachyError(f'{sess.name} was created with layer disks, which cachy no longer supports; export its files and create it again')
    RUNTIME.mkdir(parents=True, exist_ok=True); os.chmod(RUNTIME, 0o700)
    sess.run.mkdir(parents=True, exist_ok=True)
    log = open(sess.run / 'supervisor.out', 'ab')
    child = sp.Popen([sys.executable, '-I', '-B', str(HERE / 'cachy.py'), '_supervise', sess.name] + (['--helper'] if helper else []),
                     stdin=sp.DEVNULL, stdout=log, stderr=sp.STDOUT, start_new_session=True, close_fds=True)
    s = wait_state(sess, ('running', 'failed'), 180, child)
    if s.get('state') != 'running':
        tail = (sess.run / 'supervisor.log').read_text()[-1500:] if (sess.run / 'supervisor.log').exists() else ''
        raise CachyError(f'{sess.name} failed to start: {s.get("error", "")}\n{tail}')
    return s

def cmd_start(a):
    sess = Session(a.name)
    was = sess.running(); s = start(sess)
    g = s.get('guest', {})
    if not was:
        print(f'{a.name} running: boot {s["boot_s"]} s (image check {s["verify_s"]} s), {g.get("nproc")} CPU, {int(g.get("mem_kib", 0)) // 1024} MiB RAM, '
              f'workspace {int(g.get("workspace_kib", 0)) // 1024} MiB, imported {g.get("imported")} file(s), {g.get("history")} conversation(s)')
    else: print(f'{a.name} is already running')
    if a.attach: return shell(sess)

def qemu_matches_session(argv, name):
    """Return True iff argv is a qemu-system-x86_64 process whose -append contains the exact token cachy.name=<name>."""
    if not any(Path(x).name == 'qemu-system-x86_64' for x in argv if x):
        return False
    want = f'cachy.name={name}'
    for i, tok in enumerate(argv):
        if tok == '-append' and i + 1 < len(argv):
            return want in argv[i + 1].split()
    return False

def cmd_stop(a):
    sess = Session(a.name)
    if not sess.running(): print(f'{a.name} is not running'); return
    if a.force:
        s = sess.state(); pid = s.get('qemu_pid')
        if pid:
            try:
                argv = Path(f'/proc/{pid}/cmdline').read_bytes().decode('utf-8', 'replace').split('\0')
                if qemu_matches_session(argv, a.name):
                    os.killpg(pid, signal.SIGKILL)
                else:
                    print(f'{a.name}: stale or mismatched PID {pid}; refusing to kill unrelated process', file=sys.stderr)
                    return
            except (OSError, ProcessLookupError):
                print(f'{a.name}: PID {pid} no longer exists', file=sys.stderr)
                return
        wait_state(sess, ('stopped',), 30); print(f'{a.name} killed (history since the last checkpoint/stop is lost)'); return
    r = sess.request('stop', timeout=120)
    wait_state(sess, ('stopped',), 30)
    print(f'{a.name} stopped {"cleanly; conversation history saved on the host" if r.get("clean") else "by force: " + r.get("reason", "")}')

def shell(sess):
    if not sys.stdin.isatty(): raise CachyError('shell needs a terminal')
    s = socket.socket(socket.AF_UNIX)
    try: s.connect(str(sess.run / 'console.sock'))
    except OSError: raise CachyError(f'{sess.name} is not running (or another terminal is attached)')
    def winsize(*_):
        try:
            cols, rows = os.get_terminal_size(); sess.request('winsize', timeout=10, rows=rows, cols=cols)
        except Exception: pass
    print(f'[cachy] attached to {sess.name}. Ctrl-] detaches (the session keeps running).\r')
    old = termios.tcgetattr(0); tty.setraw(0)
    signal.signal(signal.SIGWINCH, winsize); winsize()
    try:
        s.sendall(b'\r')
        while True:
            r, _, _ = select.select([0, s], [], [])
            if 0 in r:
                d = os.read(0, 4096)
                if not d or b'\x1d' in d:
                    if d and d.split(b'\x1d')[0]: s.sendall(d.split(b'\x1d')[0])
                    break
                s.sendall(d)
            if s in r:
                d = s.recv(65536)
                if not d: break
                os.write(1, d)
    finally:
        termios.tcsetattr(0, termios.TCSADRAIN, old); signal.signal(signal.SIGWINCH, signal.SIG_DFL); s.close()
    print(f'\n[cachy] detached from {sess.name}')

def cmd_shell(a): shell(Session(a.name))

def cmd_resume(a):
    sess = Session(a.name)
    if not sess.running():
        s = start(sess); g = s.get('guest', {})
        print(f'{a.name} resumed: boot {s["boot_s"]} s; workspace kept, fresh OS, {g.get("history")} conversation(s) restored')
    if sys.stdin.isatty(): shell(sess)

def cmd_exec(a):
    sess = Session(a.name)
    cmd = a.command[1:] if a.command[:1] == ['--'] else a.command
    if not cmd: raise CachyError('nothing to run')
    r = sess.request('exec', timeout=a.timeout + 60, cmd=cmd[0] if len(cmd) == 1 else shlex.join(cmd), run_timeout=a.timeout)
    sys.stdout.write(r['output']); sys.stdout.flush()
    return r['rc']

def cmd_checkpoint(a):
    sess = Session(a.name); sess.cfg
    m = make_checkpoint(sess, a.m or '', sess.running())
    print(f'checkpoint {m["id"]} of {a.name}{" (live, workspace frozen " + str(m["seconds"]) + " s)" if m["live"] else ""}: '
          f'{human(m["image_allocated"])} on disk, history included')

def cmd_rollback(a):
    sess = Session(a.name)
    if sess.running(): raise CachyError('stop the session first (rollback replaces the workspace disk)')
    ck = sess.dir / 'checkpoints' / a.id
    if not re.fullmatch(r'\d{4}', a.id) or not ck.is_dir(): raise CachyError(f'no checkpoint {a.id}')
    meta = json.loads((ck / 'meta.json').read_text())
    if sha256_file(ck / 'workspace.img') != meta['image_sha256']: raise CachyError(f'checkpoint {a.id} is corrupt (hash mismatch); not restoring')
    pre = make_checkpoint(sess, f'automatic, before rollback to {a.id}', False)
    tmp = sess.dir / 'workspace.img.rollback'; copy_sparse(ck / 'workspace.img', tmp); os.replace(tmp, sess.dir / 'workspace.img')
    if a.history and (ck / 'history').exists():
        store_history(sess.dir, {p.name: p.read_bytes() for p in (ck / 'history').glob('*.jsonl')})
    print(f'{a.name}: workspace rolled back to {a.id} ({meta["label"] or "no label"}); previous state saved as {pre["id"]}; '
          f'conversation history {"also rolled back" if a.history else "kept as it was"}')

def cmd_export(a):
    sess = Session(a.name)
    helper = not sess.running()
    if helper: start(sess, helper=True)
    try: r = sess.request('export', paths=a.paths, out=a.out, force=a.force)
    finally:
        if helper: sess.request('stop', timeout=60); wait_state(sess, ('stopped',), 30)
    for w in r['written']: print(f'  exported {w}')
    for n, why in r['refused']: print(f'  REFUSED {n}: {why}')
    return 0 if r['written'] and not r['refused'] else 1

def cmd_destroy(a):
    sess = Session(a.name); sess.cfg
    if not a.yes:
        if not sys.stdin.isatty(): raise CachyError('pass --yes to destroy without a prompt')
        if input(f'Destroy {a.name} with its workspace, {len(sess.checkpoints())} checkpoint(s) and history? Type the name: ') != a.name: print('kept'); return
    if sess.running():
        if not a.force: raise CachyError('session is running: stop it first or pass --force')
        cmd_stop(argparse.Namespace(name=a.name, force=False))
    d = sess.dir.resolve()
    if d.parent != HOME.resolve() or not (d / 'session.json').exists(): raise CachyError('refusing: not a session directory')
    shutil.rmtree(d); shutil.rmtree(sess.run, ignore_errors=True)
    print(f'{a.name} destroyed')
