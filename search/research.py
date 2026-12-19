"""cachy-research: scout -> gate -> (Aman approves) -> no-network builder.

  cachy-research searxng start|stop|status        the SearXNG VM (install once: see docs/research/deep-search.md)
  cachy-research run NAME "question" [--net tor|internet] [--profile plain|short|deep] [--driver script|agent] [--engines a,b] [--keep]
  cachy-research approve NAME                      after reading jobs/NAME/gate.md
  cachy-research build NAME                        creates builder-NAME (network = "none") with the approved dossier

Every scout VM is created for one run and destroyed afterwards (unless --keep). Only the exported files leave it, and
they pass gate.py before anything else sees them. Qwen must already be running (qwen --no-web); this tool never starts
or stops it.
"""
import argparse, hashlib, importlib.util, json, os, re, shutil, signal, socket, subprocess as sp, sys, time
from pathlib import Path

HERE = Path(__file__).resolve().parent
TOP = HERE.parent
CACHY = [sys.executable, '-I', '-B', str(TOP / 'm5' / 'cachy.py')]
HOME = Path(os.environ.get('CACHY_RESEARCH_HOME', '/mnt/shared/AI/vm/cachy-research'))
JOBS = Path(os.environ.get('CACHY_RESEARCH_JOBS', '/mnt/shared/AI/vm/cachy-research-jobs'))
BASE = os.environ.get('CACHY_RESEARCH_BASE', 'base-20261216-node')
PI = 'pi-0.73.1'
NAME_RE = re.compile(r'[a-z0-9][a-z0-9-]{0,15}')
SCOUT_FILES = ['scout.py', 'agent_scout.py', 'engines.py', 'minidom.py', 'blocklist.txt']
EXPORTS = ['dossier.jsonl', 'searches.jsonl', 'pages.jsonl', 'report.md', 'run.json', 'transcript.jsonl']

_s = importlib.util.spec_from_file_location('gate', HERE / 'gate.py'); G = importlib.util.module_from_spec(_s); _s.loader.exec_module(G)


class ResearchError(Exception): pass


def env():
    if not Path('/mnt/shared/AI/vm').is_dir(): raise ResearchError('/mnt/shared is not mounted (no fallback to the Linux disk)')
    HOME.mkdir(parents=True, exist_ok=True); JOBS.mkdir(parents=True, exist_ok=True)
    return dict(os.environ, CACHY_HOME=str(HOME))


def cachy(*args, timeout=600, check=True):
    r = sp.run(['nice', '-n', '10'] + CACHY + list(args), env=env(), capture_output=True, text=True, timeout=timeout)
    if check and r.returncode != 0: raise ResearchError(f'cachy {" ".join(args[:2])} failed: {(r.stdout + r.stderr)[-1500:]}')
    return r


def state(name):
    r = cachy('status', name, '--json', check=False)
    try: return json.loads(r.stdout).get('state')
    except ValueError: return None


def qwen_up():
    try: socket.create_connection(('127.0.0.1', 8095), 2).close(); return True
    except OSError: return False


# ---------------------------------------------------------------- SearXNG VM
def searxng(action):
    st = state('searxng')
    if st is None: raise ResearchError('no searxng session: install it first (docs/research/deep-search.md, "Install SearXNG")')
    if action == 'status': print(f'searxng: {st}'); return st
    if action == 'start' and st != 'running': cachy('start', 'searxng', timeout=300)
    if action == 'stop' and st == 'running': cachy('stop', 'searxng', timeout=300)
    print(f'searxng: {state("searxng")}')


# ---------------------------------------------------------------- run
def run(a):
    if not NAME_RE.fullmatch(a.name): raise ResearchError('NAME must match [a-z0-9][a-z0-9-]{0,15}')
    if a.net not in ('tor', 'internet'): raise ResearchError('--net must be tor or internet')
    if not qwen_up(): raise ResearchError('Qwen is not running on 127.0.0.1:8095: start it with `qwen --no-web` first')
    job = JOBS / a.name
    if job.exists(): raise ResearchError(f'{job} exists: pick another NAME')
    if state('searxng') != 'running': searxng('start')
    stage = job / 'stage' / 'scout'; (stage / 'engines').mkdir(parents=True)
    for f in SCOUT_FILES: shutil.copy2(HERE / f, stage / f)
    for d in sorted((HERE / 'engines').iterdir()):
        if (d / 'engine.toml').exists(): shutil.copytree(d, stage / 'engines' / d.name, ignore=shutil.ignore_patterns('__pycache__'))
    spec = dict(question=a.question, profile=a.profile, driver=a.driver, network='tor' if a.net == 'tor' else 'warp')
    if a.engines: spec['engines'] = a.engines.split(',')
    (stage / 'job.json').write_text(json.dumps(spec, indent=1))
    sess = f'scout-{a.name}'
    manifest = job / 'scout.toml'
    manifest.write_text(f'name = "{sess}"\nbase = "{BASE}"\ndisks = ["{PI}"]\nmodel = true\ncpus = 2\nmemory = "2048M"\n'
                        f'storage = "1G"\nnetwork = "{a.net}"\nservices = ["searxng"]\n')
    t0 = time.monotonic(); log = []
    def step(*x, **k):
        r = cachy(*x, **k); log.append(' '.join(x[:2])); return r
    try:
        step('create', str(manifest))
        step('import', sess, str(stage), '--to', '/workspace/import')
        step('start', sess, timeout=300)
        minutes = {'plain': 15, 'short': 25, 'deep': 45}[a.profile]
        r = cachy('exec', '--timeout', str(minutes * 60 + 600), sess, '--',
                  'python3 /workspace/import/scout/scout.py /workspace/import/scout/job.json /workspace/out', timeout=minutes * 60 + 900, check=False)
        (job / 'scout.log').write_text(r.stdout[-200000:] + r.stderr[-20000:])
        present = cachy('exec', '--timeout', '60', sess, '--', 'ls /workspace/out', check=False).stdout.split()
        files = [f'out/{f}' for f in EXPORTS if f in present]
        if files: step('export', sess, *files, '--out', str(job / 'export'), timeout=600)
    finally:
        for sg in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT): signal.signal(sg, signal.SIG_IGN)   # cleanup is not interruptible
        if state(sess) not in (None, 'stopped'):
            cachy('stop', sess, timeout=300, check=False)
            if state(sess) not in (None, 'stopped'): cachy('stop', sess, '--force', timeout=120, check=False)
        if not a.keep: cachy('destroy', sess, '--yes', check=False)
        if state(sess) not in (None, 'stopped'): print(f'cachy-research: WARNING {sess} is still {state(sess)}; stop it by hand', file=sys.stderr)
        for sg in (signal.SIGTERM, signal.SIGHUP): signal.signal(sg, _stop_on_signal)
        signal.signal(signal.SIGINT, signal.default_int_handler)
    res = G.gate(job / 'export' / 'out', job / 'clean')
    res['wall_s'] = round(time.monotonic() - t0, 1)
    (job / 'gate.json').write_text(json.dumps(res, indent=1))
    print(f'{a.name}: gate {"OK" if res["ok"] else "PROBLEMS"}; {res["notes"]} verified note(s) from {len(res["sites"])} site(s); '
          f'{res["refused_notes"]} refused; {res["wall_s"]} s. Review: {job / "gate.md"}; then: cachy-research approve {a.name}')
    return res


def approve(a):
    job = JOBS / a.name; g = json.loads((job / 'gate.json').read_text())
    clean = job / 'clean'
    now = {f.name: hashlib.sha256(f.read_bytes()).hexdigest() for f in sorted(clean.iterdir())}
    if now != g['clean_sha256']: raise ResearchError('clean dossier changed since the gate ran; refusing')
    appr = job / 'approved'
    if appr.exists(): raise ResearchError('already approved')
    shutil.copytree(clean, appr)
    (appr / 'APPROVED.json').write_text(json.dumps(dict(files=now, approved=time.strftime('%Y-%m-%dT%H:%M:%S%z')), indent=1))
    for f in appr.iterdir(): os.chmod(f, 0o444)
    print(f'approved {a.name}: {len(now)} file(s); next: cachy-research build {a.name}')


def build(a):
    job = JOBS / a.name; appr = job / 'approved'
    if not (appr / 'APPROVED.json').exists(): raise ResearchError(f'{a.name} is not approved (cachy-research approve {a.name})')
    rec = json.loads((appr / 'APPROVED.json').read_text())['files']
    for f, h in rec.items():
        if hashlib.sha256((appr / f).read_bytes()).hexdigest() != h: raise ResearchError(f'approved/{f} changed after approval; refusing')
    sess = f'builder-{a.name}'
    m = job / 'builder.toml'
    m.write_text(f'name = "{sess}"\nbase = "{BASE}"\ndisks = ["{PI}"]\nmodel = true\ncpus = 2\nmemory = "2048M"\nstorage = "4G"\n'
                 f'network = "none"\n[import]\nfiles = {json.dumps([str(appr / f) for f in rec])}\nto = "/workspace/dossier"\n')
    cachy('create', str(m))
    print(f'{sess} created: no network; the approved dossier is at /workspace/dossier.\n'
          f'  CACHY_HOME={HOME} bin/cachy-dev start {sess} --attach   then run pi-agent inside')


def _stop_on_signal(signum, frame):
    # A plain `kill` (SIGTERM) or a closed terminal (SIGHUP) must still run the cleanup in run(): stop and destroy the
    # scout VM. Python's default for these signals exits at once and would leave a networked VM running.
    raise KeyboardInterrupt(f'signal {signum}')


def main(argv=None):
    for sig in (signal.SIGTERM, signal.SIGHUP): signal.signal(sig, _stop_on_signal)
    p = argparse.ArgumentParser(prog='cachy-research', description=__doc__.split('\n')[0])
    sub = p.add_subparsers(dest='cmd', required=True)
    x = sub.add_parser('searxng'); x.add_argument('action', choices=['start', 'stop', 'status'])
    x = sub.add_parser('run'); x.add_argument('name'); x.add_argument('question'); x.add_argument('--net', default='tor')
    x.add_argument('--profile', default='short', choices=['plain', 'short', 'deep']); x.add_argument('--engines'); x.add_argument('--keep', action='store_true')
    x.add_argument('--driver', default='script', choices=['script', 'agent'], help='script: the program plans each step; agent: Qwen chooses each action')
    x = sub.add_parser('approve'); x.add_argument('name')
    x = sub.add_parser('build'); x.add_argument('name')
    a = p.parse_args(argv)
    try:
        if a.cmd == 'searxng': searxng(a.action)
        elif a.cmd == 'run': run(a)
        elif a.cmd == 'approve': approve(a)
        elif a.cmd == 'build': build(a)
    except ResearchError as e:
        print(f'cachy-research: {e}', file=sys.stderr); return 1
    except KeyboardInterrupt as e:
        print(f'cachy-research: stopped ({e or "Ctrl-C"}); the scout VM was stopped and removed', file=sys.stderr); return 130
    return 0


if __name__ == '__main__':
    sys.exit(main())
