"""M6.2 automatic dependency discovery (host side).

The host never runs or parses project code. It
  1. stages a workload (repo files, or a tarball whose sha256 matches trust/sources.json) plus the trace toolkit,
  2. runs it in a fresh, offline discovery VM through the frozen cachy 1.0 launcher (base-20261216-node, 2 CPU, 2 GiB),
  3. receives trace.txt / missing.json / meta.json over cachy's framed, hashed export channel,
  4. parses them strictly as UNTRUSTED data and resolves them against the verified inventory (eligibility, privacy,
     strict ambiguity), and writes a machine-readable report explaining every selected package.

CLI:  discover.py run WORKLOAD [--out DIR] [--mode trace|plain|overflow-selftest]
      discover.py resolve TRACE_DIR [--workload W]          (re-resolve exported files; no VM)
"""
from __future__ import annotations
import argparse, hashlib, importlib.util, json, os, re, shutil, subprocess as sp, sys, time
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent
_spec = importlib.util.spec_from_file_location('inventory', HERE / 'inventory.py')
I = sys.modules.get('inventory') or importlib.util.module_from_spec(_spec)
if 'inventory' not in sys.modules: sys.modules['inventory'] = I; _spec.loader.exec_module(I)

CACHY = REPO / 'bin' / 'cachy'                                   # frozen cachy 1.0.0
DISCOVERY_BASE = 'base-20261216-node'
DISCOVERY_HOME = Path(os.environ.get('CACHY_DISCOVERY_HOME', '/mnt/shared/AI/vm/cachy-discovery'))
BASE_MANIFEST = Path('/mnt/shared/AI/vm/cachy-m3') / DISCOVERY_BASE / 'MANIFEST.json'
BOOT_CORE_ROOTS = ['filesystem', 'bash', 'coreutils', 'util-linux', 'gawk', 'python']     # ADR 0007
SOURCES = {'zlib-1.4.tar.gz': Path('/mnt/shared/AI/vm/cachy-m3/sources/zlib-1.4/zlib-1.4.tar.gz')}

# ---------------------------------------------------------------------------------------------- strict parsers
MAX_TRACE = 16 * 2**20
MAX_PATHS = 200_000
VOLATILE = ('/workspace/', '/tmp/', '/run/', '/proc/', '/sys/', '/dev/', '/home/', '/root/', '/var/tmp/', '/cachy/', '/mnt/')
_P = re.compile(r'^P ([O-])([X-]) (/[^\x00-\x1f\x7f]{0,4095})$')
_END = re.compile(r'^END status=(VALID|INVALID) reason=([a-z_]+) events=(\d+) paths=(\d+) overflow=(\d+) dropped=(\d+) '
                  r'exit=(-?\d+) elapsed_ms=(\d+)$')
MISSING_KINDS = ('commands', 'headers', 'libraries', 'sonames', 'python_modules', 'node_modules', 'pkgconfig')
_NAME = re.compile(r'^[A-Za-z0-9@][A-Za-z0-9._+/@-]{0,127}$')
_NODE_ABS = re.compile(r'^/usr/lib/node_modules/[A-Za-z0-9@._-]+(/[A-Za-z0-9@._-]+)?$')


class TraceError(ValueError): pass


def parse_trace(data: bytes) -> dict:
    """Parse an exported trace. Any deviation from the format rejects the whole trace."""
    if len(data) > MAX_TRACE: raise TraceError(f'trace too large ({len(data)} bytes)')
    try: text = data.decode('utf-8')
    except UnicodeDecodeError: raise TraceError('trace is not UTF-8')
    lines = text.split('\n')
    if lines and lines[-1] == '': lines.pop()
    if not lines or lines[0] != 'CACHY-TRACE 1': raise TraceError('missing CACHY-TRACE 1 header')
    m = _END.match(lines[-1]) if len(lines) > 1 else None
    if not m: raise TraceError('missing or malformed END line')
    status, reason, events, npaths, overflow, dropped, exitc, elapsed = m.groups()
    paths = {}
    for ln in lines[1:-1]:
        pm = _P.match(ln)
        if not pm: raise TraceError(f'malformed line: {ln[:80]!r}')
        p = pm.group(3)
        if any(c in ('', '.', '..') for c in p[1:].split('/')): raise TraceError(f'non-canonical path {p[:80]!r}')
        if p in paths: raise TraceError(f'duplicate path {p[:80]!r}')
        paths[p] = ('O' if pm.group(1) == 'O' else '') + ('X' if pm.group(2) == 'X' else '')
        if len(paths) > MAX_PATHS: raise TraceError('too many paths')
    if int(npaths) != len(paths): raise TraceError(f'END says {npaths} paths, saw {len(paths)}')
    valid = status == 'VALID' and reason == 'ok' and int(overflow) == 0 and int(dropped) == 0
    if status == 'VALID' and not valid: raise TraceError('END claims VALID but reports overflow/dropped events')
    return {'valid': valid, 'reason': reason, 'events': int(events), 'paths': paths, 'overflow': int(overflow),
            'dropped': int(dropped), 'exit': int(exitc), 'elapsed_ms': int(elapsed)}


def parse_missing(data: bytes) -> dict:
    if len(data) > 256 * 1024: raise TraceError('missing.json too large')
    try: obj = json.loads(data)
    except (ValueError, UnicodeDecodeError): raise TraceError('missing.json is not JSON')
    if not isinstance(obj, dict) or set(obj) - set(MISSING_KINDS): raise TraceError('missing.json: unexpected keys')
    out = {}
    for k in MISSING_KINDS:
        v = obj.get(k, [])
        if not isinstance(v, list) or len(v) > 200: raise TraceError(f'missing.json: {k} must be a list of <= 200 names')
        for n in v:
            if not isinstance(n, str) or not (_NAME.match(n) or (k == 'node_modules' and _NODE_ABS.match(n))) or '..' in n.split('/'):
                raise TraceError(f'missing.json: bad name in {k}')
            if k != 'node_modules' and k != 'headers' and '/' in n: raise TraceError(f'missing.json: bad name in {k}')
        out[k] = sorted(set(v))
    return out


def parse_meta(data: bytes) -> dict:
    if len(data) > 64 * 1024: raise TraceError('meta.json too large')
    try: obj = json.loads(data)
    except (ValueError, UnicodeDecodeError): raise TraceError('meta.json is not JSON')
    want = {'mode': str, 'tracer_rc': int, 'workload_exit': int, 'elapsed_ms': int, 'mem_peak': int, 'guest_used': int, 'outputs': dict}
    if not isinstance(obj, dict) or set(obj) != set(want) or any(not isinstance(obj[k], t) or (t is int and isinstance(obj[k], bool)) for k, t in want.items()):
        raise TraceError('meta.json: wrong fields')
    if obj['mode'] not in ('trace', 'plain', 'overflow-selftest'): raise TraceError('meta.json: bad mode')
    for k, v in obj['outputs'].items():
        if not (isinstance(k, str) and _NAME.match(k) and isinstance(v, str) and re.fullmatch(r'[0-9a-f]{64}', v)):
            raise TraceError('meta.json: bad outputs entry')
    return obj


# ---------------------------------------------------------------------------------------------- resolution
def superset_packages() -> list[str]:
    """Packages of the discovery image, from its build manifest (informational: used for size comparison only)."""
    return sorted(json.loads(BASE_MANIFEST.read_text())['packages'])


def resolve_missing(inv, missing: dict) -> dict:
    """Map recognised missing names (commands, headers, libraries, ...) to eligible packages. One owner only; several
    owners are ambiguous (never chosen); ineligible owners and privacy-blocked candidates are refused."""
    out = {'selected': {}, 'entries': {}, 'refused': {}, 'ambiguous': {}}
    for kind in MISSING_KINDS:
        for name in missing.get(kind, []):
            cands = inv.candidates(kind, name)
            owners = sorted({o for c in cands for o in inv.owners(c)})
            entry = {'kind': kind, 'name': name, 'candidates': cands[:10], 'owners': owners}
            key = f'{kind}:{name}'
            if not owners: entry['result'] = 'unknown (no installed package provides it)'
            elif len(owners) > 1: entry['result'] = 'ambiguous (not chosen automatically)'; out['ambiguous'][key] = owners
            else:
                ok, w = inv.package_eligibility(owners[0])
                pe = [inv.path_eligibility(c, (inv.file(c) or [(None,) * 4])[0][3]) for c in cands]
                if not ok: entry['result'] = f'refused: {owners[0]}: {w}'; out['refused'][key] = f'{owners[0]}: {w}'
                elif not any(e for e, _ in pe): entry['result'] = f'refused: {pe[0][1]}'; out['refused'][key] = pe[0][1]
                else:
                    first_ok = next(c for c, (e, _) in zip(cands, pe) if e)
                    entry['result'] = f'selected {owners[0]}'
                    out['selected'].setdefault(owners[0], {'kind': 'missing-' + kind, 'name': name, 'candidate': first_ok})
            out['entries'][key] = entry
    return out


def resolve(inv, trace: dict | None, missing: dict, superset: list[str], boot_roots=BOOT_CORE_ROOTS) -> dict:
    """Turn untrusted discovery data into a selection with reasons. Nothing outside the verified inventory and its
    eligibility/privacy rules can be selected; ambiguity is reported, never guessed."""
    rep = {'valid': bool(trace and trace['valid']), 'packages': {}, 'refused': {}, 'unknown': [], 'ambiguous': {},
           'excluded_volatile': 0, 'aliases': {}, 'missing': {}, 'summary': {}}
    if trace is None or not trace['valid']:
        rep['invalid_reason'] = trace['reason'] if trace else 'no trace'
        return rep
    why: dict[str, list] = {}
    def reason(pkg, r): why.setdefault(pkg, []).append(r)

    # 1. accessed paths -> owners (privacy, eligibility and strict ambiguity enforced by accept_suggestions)
    paths = {}
    for p, fl in trace['paths'].items():
        if p.startswith(VOLATILE) or p in ('/workspace', '/tmp'): rep['excluded_volatile'] += 1; continue
        paths[p] = fl
    acc = inv.accept_suggestions(paths=sorted(paths))
    rep['refused'].update(acc['refused']); rep['unknown'] = acc['unknown'][:200]; rep['unknown_count'] = len(acc['unknown'])
    rep['ambiguous'].update(acc['ambiguous']); rep['resolved'] = dict(acc['resolved'])
    per_pkg: dict[str, list] = {}
    accepted = set(acc['accepted'])
    for p, fl in paths.items():
        if p in acc['refused'] or p in acc['unknown'] or p in acc['ambiguous'] and p not in acc['resolved']: continue
        owner = acc['resolved'].get(p) or (inv.owners(p) or [None])[0]
        if owner in accepted: per_pkg.setdefault(owner, []).append((p, fl))
    for pkg, items in per_pkg.items():
        items.sort()
        reason(pkg, {'kind': 'accessed', 'count': len(items), 'executed': sum('X' in f for _, f in items),
                     'examples': [p for p, _ in items[:5]]})
        # symlinks pointing at accessed files that belong to OTHER packages: reported, not selected (unknown use)
        for p, _ in items[:2000]:
            for link, owner in inv.symlinks_to(p):
                if owner != pkg: rep['aliases'].setdefault(owner, []).append({'link': link, 'target': p, 'target_owner': pkg})

    # 2. missing names -> candidate files -> owners
    mres = resolve_missing(inv, missing)
    missing_sel = set(mres['selected'])
    for pkg, r in mres['selected'].items(): reason(pkg, r)
    rep['missing'] = mres['entries']; rep['refused'].update(mres['refused']); rep['ambiguous'].update(mres['ambiguous'])

    # 3. closures
    direct = sorted(accepted | missing_sel)
    dclo = inv.closure(direct)
    image = inv.closure(direct + list(boot_roots))
    core = set(inv.closure(list(boot_roots)).packages)
    for pkg in image.packages:
        if pkg in why: continue
        if pkg in core and pkg not in dclo.packages: reason(pkg, {'kind': 'boot-core'}); continue
        parent, dep = image.why.get(pkg, ('?', '?'))
        reason(pkg, {'kind': 'dependency', 'of': parent, 'via': dep})
    for pkg in sorted(image.packages):
        rep['packages'][pkg] = {'version': inv.pkgs[pkg]['version'], 'size': inv.pkgs[pkg]['size'], 'direct': pkg in direct,
                                'reasons': why.get(pkg, [])}
    sup = [p for p in superset if p in inv.pkgs]
    img_size, sup_size = inv.installed_size(image.packages), inv.installed_size(sup)
    rep['summary'] = {
        'direct': len(direct), 'direct_packages': direct, 'closure_of_direct': len(dclo.packages),
        'image_packages': len(image.packages), 'image_installed_bytes': img_size,
        'superset_packages': len(sup), 'superset_installed_bytes': sup_size,
        'size_reduction': round(1 - img_size / sup_size, 4) if sup_size else None,
        'unresolved': image.unresolved, 'ineligible_in_closure': image.ineligible,
        'missing_selected': sorted(missing_sel), 'workload_exit': trace['exit'],
        'needs_rerun': bool(missing_sel) or trace['exit'] != 0,
    }
    return rep


def score(rep: dict, expect: dict) -> dict:
    """Compare a report with a workload's hand-written expectations (host-side ground truth)."""
    direct = set(rep['summary'].get('direct_packages', [])); image = set(rep['packages'])
    must, must_not = set(expect.get('must', [])), set(expect.get('must_not', []))
    out = {'must': len(must), 'found': sorted(must & direct), 'missed': sorted(must - direct),
           'coverage': round(len(must & direct) / len(must), 3) if must else None,
           'false_positives': sorted(must_not & direct),           # traced evidence for something the workload doesn't use
           'must_not_via_closure': sorted((must_not & image) - direct)}   # pulled in only as a dependency (not a trace error)
    if 'expect_missing' in expect:
        got = {k.partition(':')[2]: v for k, v in rep['missing'].items()}
        ok = {n: (n in got and got[n]['kind'] == kind and got[n]['result'] == f'selected {pkg}') for n, (kind, pkg) in expect['expect_missing'].items()}
        ref = {n: any(n == k.partition(':')[2] and pkg in v for k, v in rep['refused'].items()) for n, pkg in expect.get('expect_refused', {}).items()}
        unk = {n: n in got and got[n]['result'].startswith('unknown') for n in expect.get('expect_unknown', [])}
        out.update(missing_detected=ok, refused_as_expected=ref, unknown_as_expected=unk,
                   missing_coverage=round(sum(ok.values()) / len(ok), 3))
    return out


# ---------------------------------------------------------------------------------------------- VM orchestration
def build_tracer(dest: Path) -> Path:
    exe = dest / 'cachy-trace'
    sp.run(['gcc', '-static', '-O2', '-Wall', '-Wextra', '-Werror', '-o', str(exe), str(HERE / 'trace' / 'cachy-trace.c')], check=True)
    return exe


def stage_workload(name: str, dest: Path) -> Path:
    """Copy repo-owned workload files (and verified tarballs) into dest/<name>. Never reads anything else."""
    wdir = HERE / 'workloads' / name
    spec = json.loads((wdir / 'workload.json').read_text())
    out = dest / name
    if 'source' in spec: shutil.copytree(REPO / spec['source'], out)
    else: out.mkdir(parents=True)
    for f in wdir.iterdir():
        if f.name == 'workload.json': continue
        (shutil.copytree if f.is_dir() else shutil.copy2)(f, out / f.name)
    if 'source_tarball' in spec:
        t = spec['source_tarball']; src = SOURCES[t]
        want = json.loads((REPO / 'trust' / 'sources.json').read_text())[t]['sha256']
        data = src.read_bytes()
        if hashlib.sha256(data).hexdigest() != want: raise RuntimeError(f'{t} does not match trust/sources.json')
        (out / t).write_bytes(data)
    return out


class Session:
    """A fresh discovery VM driven through the frozen cachy 1.0 CLI."""
    def __init__(self, name: str, home: Path, imports: list[Path], cpus=2, memory='2048M', storage='2G', base=DISCOVERY_BASE,
                 env: dict | None = None, before_start=None):
        self.name, self.home, self.base = name, home, base
        self.env = dict(os.environ, CACHY_HOME=str(home), **(env or {}))
        home.mkdir(parents=True, exist_ok=True)
        man = home / f'{name}.toml'
        man.write_text(f'name = "{name}"\nbase = "{base}"\ncpus = {cpus}\nmemory = "{memory}"\nstorage = "{storage}"\n'
                       f'[import]\nfiles = {json.dumps([str(p) for p in imports])}\nto = "/workspace/import"\n')
        self.cli('create', str(man))
        if before_start: before_start()
        self.started = time.perf_counter(); self.cli('start', name)
        self.boot_s = time.perf_counter() - self.started
        self.verify_s = self.run_state().get('verify_s')

    def run_state(self) -> dict:
        st = Path(os.environ.get('XDG_RUNTIME_DIR', f'/run/user/{os.getuid()}')) / 'cachy' / self.name / 'state.json'
        try: return json.loads(st.read_text())
        except (OSError, ValueError): return {}

    def host_mem_peak(self) -> int | None:
        """Peak memory of the VM's systemd scope (QEMU + guest RAM actually touched), from cgroup v2 memory.peak."""
        unit = self.run_state().get('unit')
        if not unit: return None
        for c in Path('/sys/fs/cgroup').glob(f'user.slice/user-{os.getuid()}.slice/user@{os.getuid()}.service/**/{unit}.scope'):
            try: return int((c / 'memory.peak').read_text())
            except (OSError, ValueError): return None
        return None

    def cli(self, *args, timeout=900, check=True):
        r = sp.run(['nice', '-n', '10', str(CACHY), *args], env=self.env, capture_output=True, text=True, timeout=timeout)
        if check and r.returncode != 0: raise RuntimeError(f'cachy {" ".join(args[:2])} failed: {r.stdout[-800:]} {r.stderr[-800:]}')
        return r

    def exec(self, cmd: str, timeout=900):
        return self.cli('exec', '--timeout', str(timeout), self.name, '--', cmd, timeout=timeout + 120, check=False)

    def export(self, paths: list[str], out: Path):
        out.mkdir(parents=True, exist_ok=True)
        return self.cli('export', self.name, *paths, '--out', str(out), '--force')

    def close(self):
        self.cli('stop', self.name, check=False); self.cli('destroy', self.name, '--yes', check=False)


def guest_run(sess: Session, project: str, mode: str, tag: str, evidence: Path, timeout=900) -> dict:
    """Run one workload in the guest and fetch its exports. Returns parsed (untrusted→validated) results."""
    gout = f'/workspace/out/{tag}'
    r = sess.exec(f'bash /workspace/import/toolkit/trace-run.sh {mode} /workspace/import/{project} {gout} {timeout}', timeout)
    evidence.mkdir(parents=True, exist_ok=True)
    (evidence / f'driver-{tag}.log').write_text(f'rc={r.returncode}\n{r.stdout[-20000:]}\n{r.stderr[-4000:]}')
    files = ['meta.json', 'missing.json'] + (['trace.txt'] if mode != 'plain' else [])
    sess.export([f'out/{tag}/{f}' for f in files], evidence)
    d = evidence / 'out' / tag
    res = {'driver': r.stdout.strip().splitlines()[-1:] if r.stdout else [], 'meta': parse_meta((d / 'meta.json').read_bytes()),
           'missing': parse_missing((d / 'missing.json').read_bytes())}
    res['outputs'] = fetch_outputs(sess, tag, res['meta']['outputs'], evidence)
    if mode != 'plain':
        try: res['trace'] = parse_trace((d / 'trace.txt').read_bytes())
        except TraceError as e: res['trace'] = None; res['trace_error'] = str(e)
    return res


def output_name(rel: str) -> str:
    return rel.replace('/', '__')


def fetch_outputs(sess, tag: str, claimed: dict, evidence: Path) -> dict:
    """Export the output files themselves and hash them on the host. Returns {rel: {'sha256', 'bytes', 'claimed_match'}};
    the guest's own hash (claimed) is only cross-checked, never trusted."""
    if not claimed: return {}
    names = [f'out/{tag}/outputs/{output_name(k)}' for k in claimed]
    sess.export(names, evidence)
    got = {}
    for k, want in claimed.items():
        f = evidence / 'out' / tag / 'outputs' / output_name(k)
        if not f.is_file(): got[k] = {'sha256': None, 'bytes': 0, 'claimed_match': False}; continue
        data = f.read_bytes(); h = hashlib.sha256(data).hexdigest()
        got[k] = {'sha256': h, 'bytes': len(data), 'claimed_match': h == want}
    return got


def check_golden(spec: dict, outputs: dict, evidence_dir: Path, tag: str) -> dict:
    """Independent validation: compare exported output files byte-for-byte with the golden content in workload.json
    (written by hand / computed on the host with the Python standard library, never by the workload)."""
    gold = spec.get('golden') or {}
    res = {}
    for rel, content in gold.items():
        f = evidence_dir / 'out' / tag / 'outputs' / output_name(rel)
        try: data = f.read_bytes()
        except OSError: res[rel] = 'missing'; continue
        res[rel] = 'match' if data == content.encode() else 'MISMATCH'
    return {'files': res, 'ok': bool(gold) and all(v == 'match' for v in res.values())}


def make_toolkit(dest: Path) -> Path:
    tk = dest / 'toolkit'; tk.mkdir(parents=True, exist_ok=True)
    build_tracer(tk)
    for f in ('trace-run.sh', 'hooks.sh', 'recognize.py'): shutil.copy2(HERE / 'trace' / f, tk / f)
    return tk


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split('\n')[0])
    sub = ap.add_subparsers(dest='cmd', required=True)
    r = sub.add_parser('run'); r.add_argument('workload'); r.add_argument('--out'); r.add_argument('--mode', default='trace')
    v = sub.add_parser('resolve'); v.add_argument('dir'); v.add_argument('--workload')
    a = ap.parse_args(argv)
    inv = I.Inventory.load()
    if a.cmd == 'run':
        run = time.strftime('%Y%m%d-%H%M%S')
        home = I.require_storage(DISCOVERY_HOME / run)
        stage = home / 'stage'; stage.mkdir(parents=True)
        tk = make_toolkit(stage); proj = stage_workload(a.workload, stage)
        out = Path(a.out or HERE / 'runs' / f'discover-{a.workload}-{run}')
        sess = Session(f'd-{a.workload[:10]}', home / 'sessions', [tk, proj])
        try: res = guest_run(sess, a.workload, a.mode, 'r1', out)
        finally: sess.close()
        rep = resolve(inv, res.get('trace'), res['missing'], superset_packages())
        rep['score'] = score(rep, json.loads((HERE / 'workloads' / a.workload / 'workload.json').read_text()))
        rep['meta'] = res['meta']
        (out / 'report.json').write_text(json.dumps(rep, indent=1))
        s = rep['summary']
        print(json.dumps({'valid': rep['valid'], **{k: s.get(k) for k in ('direct', 'image_packages', 'size_reduction', 'workload_exit')},
                          'score': rep['score']}, indent=1))
        print(f'report: {out / "report.json"}')
    elif a.cmd == 'resolve':
        d = Path(a.dir)
        tr = parse_trace((d / 'trace.txt').read_bytes()); mi = parse_missing((d / 'missing.json').read_bytes())
        rep = resolve(inv, tr, mi, superset_packages())
        if a.workload: rep['score'] = score(rep, json.loads((HERE / 'workloads' / a.workload / 'workload.json').read_text()))
        print(json.dumps(rep, indent=1))


if __name__ == '__main__':
    main()
