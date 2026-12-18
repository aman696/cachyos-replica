"""M6.3: rebuild a reduced, bootable base image from discovery results and validate it without the tracer.

  plan()      discovery reports + approved pins + baseline layer -> package selection with a reason for every package
              and every rejected dependency. Invalid traces and unresolved dependencies stop here: there is never a
              fallback to the full discovery image.
  build()     selection -> read-only ext4 image in the layer store on /mnt/shared (30 GiB cap). Every file is the
              packaged original (sha256 equals the verified index), passes the privacy policy, or is left out with
              the reason. The image hash is computed in RAM before the image reaches NTFS and recorded on btrfs.
  converge()  fresh VM from the image, no tracer, original commands, outputs checked against golden content on the
              host. Failures are diagnosed (recognised missing names, else a traced rerun on the discovery image),
              eligible packages are added, and a new image is built. At most 3 rounds; otherwise an explicit failure.
              Earlier images and validated environments are never modified or removed.

Usage: python3 -I -B m6/reconstruct.py run TARGET [--initial WORKLOAD] [--out DIR]
       python3 -I -B m6/reconstruct.py plan WORKLOAD REPORT.json      (host only: show the selection, no build)
       python3 -I -B m6/reconstruct.py store                          (layer store usage and trust records)
"""
import argparse, hashlib, importlib.util, io, json, os, shutil, subprocess as sp, sys, tarfile, tempfile, time, uuid
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent
if 'discover' in sys.modules: D = sys.modules['discover']
else:
    _s = importlib.util.spec_from_file_location('discover', HERE / 'discover.py'); D = importlib.util.module_from_spec(_s)
    sys.modules['discover'] = D; _s.loader.exec_module(D)
I = D.I

STORE = Path(os.environ.get('CACHY_LAYERS', '/mnt/shared/AI/vm/cachy-layers'))
TRUST = Path(os.environ.get('CACHY_M6_TRUST', REPO / 'trust' / 'm6-images.json'))          # btrfs, read-only file
ENVS = Path(os.environ.get('CACHY_M6_ENVS', REPO / 'trust' / 'm6-environments.json'))       # validated environments
CAP = int(os.environ.get('CACHY_LAYERS_CAP', 30 * 2**30))
MAX_ROUNDS = 3
BUILDER = 'm6.3-builder-1'
EPOCH = 1797379200                                    # fixed timestamps: identical selections give identical images
BASELINES = {'c': ['gcc', 'make']}                    # ADR 0007 layers; boot core + C = the 94-package C baseline
DOC_PREFIXES = ('/usr/share/man/', '/usr/share/doc/', '/usr/share/info/', '/usr/share/locale/', '/usr/share/gtk-doc/',
                '/usr/share/help/')
GENERATED = {   # identity files are never copied from the host (privacy policy); clean ones are generated
    'etc/passwd': ('root:x:0:0:root:/root:/bin/bash\nagent:x:1000:1000:agent:/home/agent:/bin/bash\n'
                   'nobody:x:65534:65534:Nobody:/:/usr/bin/nologin\n', 0o644),
    'etc/group': ('root:x:0:root\nagent:x:1000:\nnobody:x:65534:\n', 0o644),
    'etc/shadow': ('root:!*:20000::::::\nagent:!*:20000::::::\nnobody:!*:20000::::::\n', 0o600),
    'etc/gshadow': ('root:!*::root\nagent:!*::\nnobody:!*::\n', 0o600),
    'etc/hostname': ('cachy-guest\n', 0o644),
    'etc/hosts': ('127.0.0.1 localhost\n::1 localhost\n', 0o644),
    'etc/resolv.conf': ('', 0o644),
}
MOUNT_DIRS = ['dev', 'proc', 'sys', 'run', 'tmp', 'root', 'home/agent', 'mnt', 'var/tmp', 'var/log', 'var/lib',
              'var/cache', 'workspace', 'opt']


class ReconstructionError(Exception):
    def __init__(self, msg, detail=None):
        super().__init__(msg); self.detail = detail or {}


# ------------------------------------------------------------------------------------------------- trust records
def _read_json(p: Path) -> dict:
    try: return json.loads(p.read_text())
    except FileNotFoundError: return {}


def _write_json_ro(p: Path, obj: dict):
    """Atomic write of a read-only JSON record on the Linux disk (never on /mnt/shared or an untrusted filesystem)."""
    I._trust_path(p)
    p.parent.mkdir(parents=True, exist_ok=True)
    tmp = p.with_name(p.name + '.part')
    if tmp.exists(): tmp.unlink()
    with open(tmp, 'x') as f: f.write(json.dumps(obj, indent=1, sort_keys=True)); f.flush(); os.fsync(f.fileno())
    os.chmod(tmp, 0o444); os.replace(tmp, p)


def record_image(name: str, sha: str, size: int, note: str, trust: Path = None):
    trust = trust or TRUST
    rec = _read_json(trust)
    if name in rec and rec[name]['sha256'] != sha:
        raise ReconstructionError(f'trust record {name} exists with a different hash; refusing to change it')
    rec[name] = {'sha256': sha, 'bytes': size, 'source': note, 'recorded': time.strftime('%Y-%m-%dT%H:%M:%S%z')}
    _write_json_ro(trust, rec)


def record_environment(workload: str, entry: dict, envs: Path = None):
    """Append a validated environment. Entries are only ever added: a failed round never replaces a working one."""
    envs = envs or ENVS
    rec = _read_json(envs)
    w = rec.setdefault(workload, {'current': None, 'history': []})
    w['history'].append(entry); w['current'] = entry['image']
    _write_json_ro(envs, rec)


# ------------------------------------------------------------------------------------------------- selection
def plan(inv, reports: list, spec: dict, extra: dict | None = None, boot_roots=None) -> dict:
    """Package selection for one workload. reports: discover.resolve() outputs (all must be valid). extra: packages
    added by validation rounds {pkg: reason}. spec: workload.json (pins, baseline). Raises ReconstructionError
    (with the partial manifest in .detail) when an input is invalid or a dependency cannot be resolved."""
    boot_roots = list(boot_roots or D.BOOT_CORE_ROOTS)
    extra = dict(extra or {})
    if not reports: raise ReconstructionError('no discovery report')
    for r in reports:
        if not r.get('valid'):
            raise ReconstructionError(f'discovery trace is invalid ({r.get("invalid_reason")}); refusing to build '
                                      '(no fallback to the full discovery image)')
    evidence: dict[str, list] = {}
    rejected: dict[str, str] = {}
    for r in reports:
        for pkg, v in r['packages'].items():
            if v.get('direct'):
                for why in v['reasons']:
                    if why['kind'] not in ('dependency', 'boot-core') and why not in evidence.setdefault(pkg, []):
                        evidence[pkg].append(why)
        for k, why in r.get('refused', {}).items(): rejected[k] = f'refused: {why}'
        for k, owners in r.get('ambiguous', {}).items():
            if k not in r.get('resolved', {}): rejected.setdefault(k, f'ambiguous: {", ".join(owners)}; not chosen automatically')
        for k, e in r.get('missing', {}).items():
            if e['result'].startswith('unknown'): rejected.setdefault(k, e['result'])
    for pkg, why in extra.items(): evidence.setdefault(pkg, []).append(why)
    pins = list(spec.get('pins', []))
    for p in pins:
        ok, why = inv.package_eligibility(p)
        if not ok: raise ReconstructionError(f'pin {p} is not eligible: {why}')
    base_name = spec.get('baseline')
    base_roots = BASELINES.get(base_name, []) if base_name else []
    if base_name and not base_roots: raise ReconstructionError(f'unknown baseline {base_name}')
    roots = sorted(set(boot_roots) | set(evidence) | set(pins) | set(base_roots))
    res = inv.closure(roots, prefer=pins)
    core = set(inv.closure(boot_roots).packages)
    base_set = set(inv.closure(boot_roots + base_roots, prefer=pins).packages) if base_name else set()
    for pkg, why in res.ineligible.items(): rejected[f'package:{pkg}'] = f'ineligible: {why}'
    packages = {}
    for pkg in res.packages:
        rs = list(evidence.get(pkg, []))
        if pkg in pins: rs.append({'kind': 'pin', 'source': 'workload.json (reviewed in Git)'})
        if pkg in base_roots: rs.append({'kind': f'baseline-{base_name}', 'root': True})
        if pkg in boot_roots: rs.append({'kind': 'boot-core', 'root': True})
        if not rs:
            parent, dep = res.why.get(pkg, ('?', '?'))
            rs.append({'kind': 'dependency', 'of': parent, 'via': dep,
                       'layer': 'boot-core' if pkg in core else (f'baseline-{base_name}' if pkg in base_set else 'workload')})
        packages[pkg] = {'version': inv.pkgs[pkg]['version'], 'size': inv.pkgs[pkg]['size'], 'reasons': rs}
    image = set(packages)
    out = {
        'builder': BUILDER, 'roots': roots, 'pins': pins, 'packages': packages, 'rejected': rejected,
        'unresolved': res.unresolved, 'ambiguous_providers': res.ambiguous,
        'baseline': ({'name': base_name, 'roots': base_roots, 'packages': len(base_set), 'preserved': base_set <= image,
                      'missing_from_image': sorted(base_set - image),
                      'extra': {p: packages[p]['reasons'] for p in sorted(image - base_set)}} if base_name else None),
        'counts': {'packages': len(image), 'boot_core': len(core & image), 'evidence': len(set(evidence) & image),
                   'installed_bytes': inv.installed_size(image)},
    }
    out['key'] = hashlib.sha256((BUILDER + '\n' + '\n'.join(f'{p}={packages[p]["version"]}' for p in sorted(image))).encode()).hexdigest()
    out['name'] = f'base-m6-{out["key"][:12]}'
    if res.unresolved:
        raise ReconstructionError('unresolved dependencies: ' + '; '.join(res.unresolved), out)
    if base_name and not out['baseline']['preserved']:
        raise ReconstructionError(f'baseline {base_name} not preserved: {out["baseline"]["missing_from_image"]}', out)
    return out


# ------------------------------------------------------------------------------------------------- image build
def store_usage(store: Path = None) -> int:
    store = store or STORE
    return sum(f.stat().st_size for f in store.glob('*/*.img')) if store.exists() else 0


def _sha_file(p: Path) -> str:
    h = hashlib.sha256()
    with open(p, 'rb') as f:
        for chunk in iter(lambda: f.read(1 << 20), b''): h.update(chunk)
    return h.hexdigest()


def _mem_available() -> int:
    return int(next(l for l in open('/proc/meminfo') if l.startswith('MemAvailable')).split()[1]) * 1024


def build(inv, pl: dict, log=print, store: Path = None, trust: Path = None, root: Path = Path('/')) -> dict:
    """Build (or reuse) the image for a selection. Returns build facts; never overwrites an existing image."""
    store = I.require_storage(store or STORE); trust = trust or TRUST
    name = pl['name']; dst = store / name
    rec = _read_json(trust).get(name)
    if rec and (dst / 'base.img').exists():
        return {'name': name, 'reused': True, 'sha256': rec['sha256'], 'bytes': rec['bytes'],
                'disk_bytes': (dst / 'base.img').stat().st_blocks * 512, 'build_s': 0.0}
    if dst.exists(): raise ReconstructionError(f'{dst} exists without a trust record; refusing to touch it')
    est = int(pl['counts']['installed_bytes'] * 1.15) + 64 * 2**20
    used = store_usage(store)
    if used + est > CAP:
        raise ReconstructionError(f'layer store cap: {used / 2**30:.1f} GiB used + {est / 2**30:.1f} GiB needed > {CAP / 2**30:.0f} GiB')
    if _mem_available() < 2.5 * est + 4 * 2**30:
        raise ReconstructionError('not enough RAM for the in-memory build (needs 2.5x image + 4 GiB available)')
    t0 = time.monotonic()
    report = {'excluded': [], 'generated': sorted(GENERATED), 'doc_files_skipped': 0, 'files': 0, 'links': 0, 'dirs': 0,
              'file_bytes': 0}
    errors = []
    with tempfile.TemporaryDirectory(prefix='m6-build-') as d:
        d = Path(d); tpath = d / 'root.tar'; seen = {}
        with tarfile.open(tpath, 'w', format=tarfile.PAX_FORMAT) as tar:
            def add(path, kind, mode, data=None, link=None):
                if path in seen: return
                parts = path.split('/')
                for i in range(1, len(parts)):
                    q = '/'.join(parts[:i])
                    if q not in seen: add(q, 'dir', 0o755)
                ti = tarfile.TarInfo(path); ti.uid = ti.gid = 0; ti.uname = ti.gname = 'root'; ti.mode = mode; ti.mtime = EPOCH
                if kind == 'dir': ti.type = tarfile.DIRTYPE; tar.addfile(ti)
                elif kind == 'link': ti.type = tarfile.SYMTYPE; ti.linkname = link; tar.addfile(ti)
                else: ti.size = len(data); tar.addfile(ti, io.BytesIO(data))
                seen[path] = kind
            for pkg in sorted(pl['packages']):
                backup = inv.pkgs[pkg].get('backup', {})
                for path, kind, mode, size, sha, link in inv.files_of(pkg, kinds='fld'):
                    rel = path.lstrip('/')
                    if path.startswith(DOC_PREFIXES) or path + '/' in DOC_PREFIXES: report['doc_files_skipped'] += 1; continue
                    if rel in GENERATED: continue
                    ok, why = I.Inventory.path_eligibility(path, mode)
                    if not ok:
                        if kind != 'd' or path.rstrip('/').lstrip('/') not in MOUNT_DIRS:
                            report['excluded'].append({'pkg': pkg, 'path': path, 'reason': why})
                        continue
                    if kind == 'd': add(rel, 'dir', mode or 0o755); report['dirs'] += 1; continue
                    if kind == 'l': add(rel, 'link', 0o777, link=link); report['links'] += 1; continue
                    if sha is None:
                        report['excluded'].append({'pkg': pkg, 'path': path, 'reason': 'no packaged hash'}); continue
                    try: data = (root / rel).read_bytes()
                    except FileNotFoundError:
                        if path in backup: report['excluded'].append({'pkg': pkg, 'path': path, 'reason': 'config missing on host'}); continue
                        errors.append(f'{pkg}: {path} missing on host'); continue
                    except PermissionError:
                        errors.append(f'{pkg}: {path} unreadable'); continue
                    if hashlib.sha256(data).digest() != sha:
                        if path in backup:
                            report['excluded'].append({'pkg': pkg, 'path': path, 'reason': 'locally modified config (not the packaged original)'}); continue
                        errors.append(f'{pkg}: {path} differs from the package (sha256)'); continue
                    add(rel, 'file', mode or 0o644, data=data); report['files'] += 1; report['file_bytes'] += len(data)
            for p, (txt, mode) in GENERATED.items(): add(p, 'file', mode, data=txt.encode())
            for p in MOUNT_DIRS:
                parts = p.split('/')
                for i in range(1, len(parts) + 1):
                    q = '/'.join(parts[:i])
                    if q not in seen: add(q, 'dir', 0o1777 if q in ('tmp', 'var/tmp') else (0o700 if q == 'root' else 0o755))
        if errors:
            raise ReconstructionError(f'integrity: {len(errors)} file(s) are not the packaged originals; build refused',
                                      {'errors': errors[:50]})
        img = d / 'base.img'
        tsize = tpath.stat().st_size
        size = int(tsize * 1.3) + 64 * 2**20; size -= size % 4096
        with open(img, 'wb') as f: f.truncate(size)
        fs_uuid = str(uuid.UUID(pl['key'][:32]))
        env = {'PATH': '/usr/bin:/usr/sbin', 'LC_ALL': 'C', 'TZ': 'UTC', 'E2FSPROGS_FAKE_TIME': str(EPOCH)}
        sp.run(['mkfs.ext4', '-q', '-F', '-L', 'cachy-m6', '-m', '0', '-O', '^has_journal', '-U', fs_uuid,
                '-N', str(int(len(seen) * 1.2) + 2048), '-E', f'root_owner=0:0,hash_seed={fs_uuid}', '-d', str(tpath), str(img)],
               check=True, env=env)
        tpath.unlink()
        sp.run(['e2fsck', '-fy', str(img)], check=False, env=env, capture_output=True)
        sp.run(['resize2fs', '-M', str(img)], check=True, env=env, capture_output=True)
        info = sp.run(['dumpe2fs', '-h', str(img)], check=True, env=env, capture_output=True, text=True).stdout
        blocks = int(next(l for l in info.splitlines() if l.startswith('Block count:')).split()[-1])
        bsize = int(next(l for l in info.splitlines() if l.startswith('Block size:')).split()[-1])
        os.truncate(img, blocks * bsize)
        # e2fsck/resize2fs before 1.47.4 stamp the real time into 'Last checked'; pin it to the epoch for every version
        sp.run(['tune2fs', '-T', time.strftime('%Y%m%d%H%M%S', time.gmtime(EPOCH)), str(img)], check=True, env=dict(env, TZ='UTC'), capture_output=True)
        fsck = sp.run(['e2fsck', '-fn', str(img)], env=env, capture_output=True, text=True)
        if fsck.returncode != 0: raise ReconstructionError('built filesystem fails e2fsck', {'fsck': fsck.stdout[-2000:]})
        digest = _sha_file(img); nbytes = img.stat().st_size
        part = store / (name + '.part')
        if part.exists(): shutil.rmtree(part)
        part.mkdir(parents=True)
        with open(img, 'rb') as fi, open(part / 'base.img', 'xb') as fo:
            shutil.copyfileobj(fi, fo, 1 << 20); fo.flush(); os.fsync(fo.fileno())
    os.chmod(part / 'base.img', 0o444)
    readback = _sha_file(part / 'base.img')
    if readback != digest:
        shutil.rmtree(part); raise ReconstructionError('image readback hash differs from the in-memory build; discarded')
    manifest = dict(pl, build=dict(report, image_sha256=digest, image_bytes=nbytes, entries=len(seen),
                                   kernel=os.uname().release, built=time.strftime('%Y-%m-%dT%H:%M:%S%z'),
                                   build_s=round(time.monotonic() - t0, 1)))
    (part / 'MANIFEST.json').write_text(json.dumps(manifest, indent=1))
    os.rename(part, dst)
    record_image(name, digest, nbytes, f'{BUILDER}: hash of the in-memory build before it was written to NTFS', trust)
    log(f'  built {name}: {len(pl["packages"])} packages, {nbytes / 2**20:.0f} MiB, {manifest["build"]["build_s"]} s, '
        f'{len(report["excluded"])} files left out by policy')
    return {'name': name, 'reused': False, 'sha256': digest, 'bytes': nbytes, 'disk_bytes': (dst / 'base.img').stat().st_blocks * 512,
            'build_s': manifest['build']['build_s'], 'excluded': len(report['excluded'])}


# ------------------------------------------------------------------------------------------------- VMs
def validation_toolkit(dest: Path) -> Path:
    """Guest scripts for validation: runner, missing-command hook and recognisers. No tracer binary."""
    tk = dest / 'validation' / 'toolkit'; tk.mkdir(parents=True, exist_ok=True)    # guest path /workspace/import/toolkit, like discovery
    for f in ('trace-run.sh', 'hooks.sh', 'recognize.py'): shutil.copy2(HERE / 'trace' / f, tk / f)
    return tk


def drop_cache(path: Path):
    """Evict a file's clean pages from the page cache (no root needed) so the next boot reads it cold."""
    fd = os.open(path, os.O_RDONLY)
    try: os.posix_fadvise(fd, 0, 0, os.POSIX_FADV_DONTNEED)
    finally: os.close(fd)


def image_env(store: Path = None, trust: Path = None) -> dict:
    return {'CACHY_IMAGES': str(store or STORE), 'CACHY_TRUST': str(trust or TRUST)}


def run_in_vm(name: str, home: Path, imports: list, project: str, mode: str, tag: str, evidence: Path, base: str,
              env: dict | None = None, timeout=900, before_start=None) -> dict:
    """One fresh VM: boot, run one workload, export, measure host peak memory, destroy."""
    t0 = time.perf_counter()
    sess = D.Session(name, home, imports, base=base, env=env, before_start=before_start)
    try:
        t1 = time.perf_counter()
        r = D.guest_run(sess, project, mode, tag, evidence, timeout=timeout)
        r['run_s'] = round(time.perf_counter() - t1, 2)
        r['host_mem_peak'] = sess.host_mem_peak()
    finally: sess.close()
    r.update(boot_s=round(sess.boot_s, 2), verify_s=sess.verify_s, vm_s=round(time.perf_counter() - t0, 2), vm=name, base=base)
    return r


# ------------------------------------------------------------------------------------------------- convergence
class Context:
    """Shared state for one benchmark or CLI run: staging area, toolkits, counters."""
    def __init__(self, inv, run_id: str, evidence: Path, log=print, store=None, trust=None):
        self.inv, self.run_id, self.evidence, self.log = inv, run_id, evidence, log
        self.store, self.trust = store or STORE, trust or TRUST
        self.home = I.require_storage(D.DISCOVERY_HOME / f'm63-{run_id}')
        self.stage = self.home / 'stage'; self.stage.mkdir(parents=True, exist_ok=True)
        self.tk = D.make_toolkit(self.stage); self.vtk = validation_toolkit(self.stage)
        self.projects = {}; self.n = 0
        self.superset = D.superset_packages()

    def project(self, w):
        if w not in self.projects: self.projects[w] = D.stage_workload(w, self.stage)
        return self.projects[w]

    def vm_name(self, kind):
        self.n += 1; return f'{kind}{self.run_id[-6:]}-{self.n}'.lower()[:24]

    def discover(self, w, why='initial'):
        """Traced run of workload w in a fresh discovery VM -> resolved report."""
        t0 = time.perf_counter()
        r = run_in_vm(self.vm_name('d'), self.home / 'sessions', [self.tk, self.project(w)], w, 'trace', f'disc-{w}',
                      self.evidence / f'discover-{w}-{why}', D.DISCOVERY_BASE)
        rep = D.resolve(self.inv, r.get('trace'), r['missing'], self.superset)
        rep['trace_error'] = r.get('trace_error')
        t = r.get('trace')
        self.log(f'  discovery {w} ({why}): valid={rep["valid"]} exit={r["meta"]["workload_exit"]} direct={rep["summary"].get("direct")} '
                 f'image={rep["summary"].get("image_packages")} {time.perf_counter() - t0:.1f} s')
        return rep, {'workload': w, 'why': why, 'seconds': round(time.perf_counter() - t0, 2), 'boot_s': r['boot_s'],
                     'traced_ms': t['elapsed_ms'] if t else None, 'exit': r['meta']['workload_exit'], 'outputs': r['outputs'],
                     'golden': D.check_golden(spec_of(w), r['outputs'], self.evidence / f'discover-{w}-{why}', f'disc-{w}')}

    def validate(self, image: str, w: str, rnd: int, before_start=None):
        tag = f'val-{w}-r{rnd}'; ev = self.evidence / f'validate-{w}-r{rnd}'
        r = run_in_vm(self.vm_name('v'), self.home / 'sessions', [self.vtk, self.project(w)], w, 'plain', tag, ev, image,
                      env=image_env(self.store, self.trust), before_start=before_start)
        r['golden'] = D.check_golden(spec_of(w), r['outputs'], ev, tag)
        r['ok'] = r['meta']['workload_exit'] == 0 and r['golden']['ok']
        return r


def spec_of(w: str) -> dict:
    return json.loads((HERE / 'workloads' / w / 'workload.json').read_text())


def unsatisfiable(rep: dict) -> list:
    """Discovery-level blockers no rebuild can fix: the workload failed and every recognised missing name was refused,
    unknown or ambiguous (none could be selected)."""
    if rep['summary'].get('workload_exit', 0) == 0 or rep['summary'].get('missing_selected'): return []
    return [f'{k}: {e["result"]}' for k, e in rep['missing'].items() if not e['result'].startswith('selected')]


def converge(ctx: Context, target: str, initial: str | None = None) -> dict:
    """Discovery on `initial` (default: target), then up to MAX_ROUNDS build+validate rounds on `target`."""
    initial = initial or target
    spec = spec_of(target)
    out = {'target': target, 'initial': initial, 'rounds': [], 'discoveries': [], 'result': None, 'reason': None,
           'images': []}
    t_disc = time.perf_counter()
    rep, info = ctx.discover(initial)
    out['discoveries'].append(info); reports = [rep]
    out['discovery_s'] = round(time.perf_counter() - t_disc, 2)
    out['first_report'] = {k: rep[k] for k in ('valid', 'summary', 'refused', 'ambiguous', 'missing', 'aliases')}
    blockers = unsatisfiable(rep)
    if not rep['valid'] or blockers:
        out.update(result='fail', reason=('invalid discovery trace' if not rep['valid'] else 'unsatisfiable: ' + '; '.join(blockers)))
        ctx.log(f'  {target}: FAIL before building: {out["reason"]}'); return out
    extra: dict[str, dict] = {}
    t_rec = 0.0
    for rnd in range(1, MAX_ROUNDS + 1):
        t0 = time.perf_counter()
        try:
            pl = plan(ctx.inv, reports, spec, extra)
        except ReconstructionError as e:
            out.update(result='fail', reason=str(e), failed_plan={k: e.detail.get(k) for k in
                       ('rejected', 'unresolved', 'ambiguous_providers', 'counts', 'errors')} if e.detail else None)
            ctx.log(f'  {target}: FAIL at round {rnd} planning: {e}'); return out
        b = build(ctx.inv, pl, ctx.log, ctx.store, ctx.trust)
        t_rec += time.perf_counter() - t0
        v = ctx.validate(pl['name'], target, rnd)
        rd = {'round': rnd, 'image': pl['name'], 'packages': len(pl['packages']), 'installed_bytes': pl['counts']['installed_bytes'],
              'build': b, 'baseline': pl['baseline'] and {k: pl['baseline'][k] for k in ('name', 'packages', 'preserved')} | {'extra': sorted(pl['baseline']['extra'])},
              'rejected': pl['rejected'], 'exit': v['meta']['workload_exit'], 'golden': v['golden'], 'ok': v['ok'],
              'boot_s': v['boot_s'], 'verify_s': v['verify_s'], 'run_ms': v['meta']['elapsed_ms'], 'guest_mem_peak': v['meta']['mem_peak'],
              'guest_used': v['meta']['guest_used'], 'host_mem_peak': v['host_mem_peak'], 'outputs': v['outputs'],
              'missing': v['missing']}
        out['rounds'].append(rd); out['images'].append(pl['name'])
        ctx.log(f'  {target} round {rnd}: {pl["name"]} {len(pl["packages"])} pkgs exit={rd["exit"]} golden={v["golden"]["files"]} -> {"PASS" if v["ok"] else "fail"}')
        if v['ok']:
            out.update(result='pass', image=pl['name'], manifest=pl)
            record_environment(target, {'image': pl['name'], 'sha256': b['sha256'], 'rounds': rnd, 'initial': initial,
                                        'validated': time.strftime('%Y-%m-%dT%H:%M:%S%z'), 'run': ctx.run_id})
            break
        # diagnose: recognised missing names first, then a traced rerun of the target on the discovery image
        mres = D.resolve_missing(ctx.inv, v['missing'])
        new = {p: dict(r, round=rnd, source='validation-error') for p, r in mres['selected'].items() if p not in pl['packages']}
        rd['diagnosis'] = {'missing': {k: e['result'] for k, e in mres['entries'].items()}, 'new_from_errors': sorted(new)}
        if not new:
            rep2, info2 = ctx.discover(target, why=f'rediscovery-r{rnd}')
            out['discoveries'].append(info2)
            if rep2['valid']:
                reports.append(rep2)
                new = {p: {'kind': 'rediscovery', 'round': rnd, 'evidence': v2['reasons'][:1]}
                       for p, v2 in rep2['packages'].items() if v2.get('direct') and p not in pl['packages']}
            rd['diagnosis']['new_from_rediscovery'] = sorted(new)
        if not new:
            why = ('workload exited %d' % rd['exit']) if rd['exit'] else 'outputs differ from the golden result'
            refused = {**mres['refused'], **mres['ambiguous']}
            out.update(result='fail', reason=f'cannot converge: {why} and no eligible package explains it'
                       + (f' (refused/ambiguous: {refused})' if refused else ''))
            ctx.log(f'  {target}: FAIL: {out["reason"]}'); break
        extra.update(new)
    else:
        out.update(result='fail', reason=f'did not converge in {MAX_ROUNDS} rounds')
    out['reconstruction_s'] = round(t_rec, 2)
    return out


# ------------------------------------------------------------------------------------------------- CLI
def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split('\n')[0])
    sub = ap.add_subparsers(dest='cmd', required=True)
    r = sub.add_parser('run'); r.add_argument('target'); r.add_argument('--initial'); r.add_argument('--out')
    p = sub.add_parser('plan'); p.add_argument('workload'); p.add_argument('report')
    sub.add_parser('store')
    a = ap.parse_args(argv)
    if a.cmd == 'store':
        rec = _read_json(TRUST)
        print(json.dumps({'store': str(STORE), 'used_gib': round(store_usage() / 2**30, 2), 'cap_gib': CAP / 2**30,
                          'images': {k: v['bytes'] for k, v in rec.items()}, 'environments': _read_json(ENVS)}, indent=1))
        return 0
    inv = I.Inventory.load()
    if a.cmd == 'plan':
        rep = json.loads(Path(a.report).read_text())
        try: pl = plan(inv, [rep], spec_of(a.workload))
        except ReconstructionError as e: print('FAIL:', e); print(json.dumps(e.detail, indent=1)[:4000]); return 1
        print(json.dumps(pl, indent=1)); return 0
    run_id = time.strftime('%Y%m%d-%H%M%S')
    out = Path(a.out or HERE / 'runs' / f'reconstruct-{a.target}-{run_id}'); out.mkdir(parents=True, exist_ok=True)
    ctx = Context(inv, run_id, out / 'evidence')
    res = converge(ctx, a.target, a.initial)
    (out / 'result.json').write_text(json.dumps(res, indent=1, default=list))
    print(json.dumps({k: res.get(k) for k in ('target', 'initial', 'result', 'reason', 'image')}, indent=1))
    return 0 if res['result'] == 'pass' else 1


if __name__ == '__main__':
    sys.exit(main())
