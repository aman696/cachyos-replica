"""M6.1 acceptance and benchmarks on the real pacman database (local only; read-only; no root).

Usage: nice -n 10 python3 -I -B host_check.py OUTDIR
Reads: /var/lib/pacman (local, sync), /proc/mounts, package-owned files of the core layer (mtree verification).
Runs (read-only queries, as oracles): `pacman -Qo` and `vercmp`. Writes: OUTDIR, the index on /mnt/shared, tmpfs staging.
"""
import importlib.util, json, os, random, re, resource, shutil, subprocess as sp, sys, time
from pathlib import Path

here = Path(__file__).resolve().parent
opens = []
sys.addaudithook(lambda ev, a: opens.append(str(a[0])) if ev in ('open', 'os.listdir', 'os.scandir') and a and isinstance(a[0], (str, bytes, os.PathLike)) else None)
spec = importlib.util.spec_from_file_location('inventory', here / 'inventory.py')
I = importlib.util.module_from_spec(spec); sys.modules['inventory'] = I; spec.loader.exec_module(I)

out = Path(sys.argv[1]); out.mkdir(parents=True, exist_ok=True)
INDEX = I.DEFAULT_OUT
res, ok_all = {}, True
def check(name, cond, detail=''):
    global ok_all
    ok_all &= bool(cond); print(('PASS  ' if cond else 'FAIL  ') + name + (f'   {detail}' if detail else ''), flush=True)
def rss(): return resource.getrusage(resource.RUSAGE_SELF).ru_maxrss / 1024

# 1. full build on the real db, with process-wide read audit ----------------------------------------------
n0 = len(opens); t = time.perf_counter()
st = I.build(I.DEFAULT_DB_ROOT, INDEX, previous=None, log=lambda *_: None)
res['full_build'] = dict(st, peak_rss_mib=round(rss(), 1))
allowed = ('/var/lib/pacman/', str(I.STAGING) + '/', str(INDEX.parent) + '/', '/proc/mounts', str(I.TRUST_FILE.parent) + '/', sys.prefix, sys.base_prefix)
outside = sorted({p for p in opens[n0:] if not p.startswith(allowed)})
check(f'full build: {st["packages"]} packages in {st["seconds"]:.2f} s, index {st["bytes"] / 2**20:.1f} MiB on {INDEX.parent}, '
      f'peak RSS {rss():.0f} MiB', st['packages'] > 1000)
check('read audit (build): every open was in the pacman db, staging, index dir, trust record or /proc/mounts', not outside, outside[:5])
res['audit_build'] = {'opens': len(opens) - n0, 'outside': outside}

# 2. incremental no-op rebuild -------------------------------------------------------------------------------
st2 = I.build(I.DEFAULT_DB_ROOT, INDEX, previous=INDEX, log=lambda *_: None)
res['noop_incremental'] = st2
check(f'incremental rebuild with no changes: {st2["reused"]} reused, {st2["parsed"]} parsed, {st2["seconds"]:.2f} s', st2['parsed'] == 0)

inv = I.Inventory.load(INDEX)

# 3. owner lookups vs pacman -Qo on 1000 sampled paths -------------------------------------------------------
rng = random.Random(20261216)
all_paths = [r[0] for r in inv.conn.execute("SELECT DISTINCT path FROM files WHERE kind!='d' ORDER BY path")]
sample = rng.sample(all_paths, 950) + [f'/usr/bin/cachy-not-a-file-{i}' for i in range(25)] + \
         [f'/usr/lib/cachy-absent-{i}.so' for i in range(25)]
oracle = {}
t = time.perf_counter()
for i in range(0, len(sample), 100):
    chunk = sample[i:i + 100]
    r = sp.run(['pacman', '-Qo', '--', *chunk], capture_output=True, text=True, env={'LC_ALL': 'C', 'PATH': '/usr/bin'})
    for line in r.stdout.splitlines():
        m = re.match(r'^(.*) is owned by (\S+) (\S+)$', line)
        if m: oracle.setdefault(m.group(1), set()).add(m.group(2))
t_oracle = time.perf_counter() - t
t = time.perf_counter(); ours = {p: set(inv.owners(p)) for p in sample}; t_ours = time.perf_counter() - t
mism = [(p, sorted(ours[p]), sorted(oracle.get(p, set()))) for p in sample if ours[p] != oracle.get(p, set())]
res['owner_vs_pacman'] = {'sampled': len(sample), 'owned_in_sample': 950, 'mismatches': mism[:50],
                          'pacman_seconds': round(t_oracle, 2), 'index_seconds': round(t_ours, 3)}
check(f'owner lookups match pacman -Qo on {len(sample)} paths (950 owned + 50 unowned)', not mism,
      f'{len(mism)} mismatches; pacman {t_oracle:.1f} s vs index {t_ours * 1000:.0f} ms')

# 4. vercmp vs pacman's vercmp on 300 pairs of real versions --------------------------------------------------
vers = sorted({m['version'] for m in inv.pkgs.values()})
pairs = [tuple(rng.sample(vers, 2)) for _ in range(250)] + [(v, v) for v in rng.sample(vers, 50)]
vbad = []
for a, b in pairs:
    o = int(sp.run(['vercmp', a, b], capture_output=True, text=True).stdout); o = (o > 0) - (o < 0)
    if o != I.vercmp(a, b): vbad.append((a, b, o, I.vercmp(a, b)))
res['vercmp_vs_pacman'] = {'pairs': len(pairs), 'mismatches': vbad}
check(f'vercmp matches pacman on {len(pairs)} pairs of installed versions', not vbad, vbad[:3])

# 5. graph facts: dependency satisfaction, providers, eligibility, ownership conflicts ------------------------
unsat = {}
for n, m in inv.pkgs.items():
    for d in m['depends']:
        if not inv.satisfiers(d): unsat.setdefault(n, []).append(d)
multi_prov = {d: inv.satisfiers(d) for m in inv.pkgs.values() for d in m['depends']
              if len(inv.satisfiers(d)) > 1 and I.parse_dep(d)[0] not in inv.satisfiers(d)}
elig = {n: inv.package_eligibility(n) for n in inv.pkgs}
inel = {n: why for n, (ok, why) in elig.items() if not ok}
amb = inv.ambiguous_ownership()
res['graph'] = {'packages': len(inv.pkgs), 'unsatisfied_installed_deps': unsat, 'ambiguous_virtuals': multi_prov,
                'ineligible': inel, 'ambiguous_ownership': amb[:50], 'ambiguous_ownership_count': len(amb),
                'versioned_deps': sum(1 for m in inv.pkgs.values() for d in m['depends'] if I.parse_dep(d)[1]),
                'optdepends': sum(len(m['optdepends']) for m in inv.pkgs.values()),
                'scriptlets': sum(m['has_install'] for m in inv.pkgs.values()),
                'backup_files': sum(len(m['backup']) for m in inv.pkgs.values())}
kinds = {}
for why in inel.values(): kinds[why.split(' (')[0]] = kinds.get(why.split(' (')[0], 0) + 1
check(f'graph: {len(inv.pkgs)} packages, {res["graph"]["versioned_deps"]} versioned deps, {len(multi_prov)} ambiguous virtual deps, '
      f'{len(amb)} paths with >1 owner; ineligible {len(inel)} {kinds}', True)
check('every installed dependency is satisfiable from the local db', not unsat, list(unsat.items())[:3])

# 6. boot core split and toolchain layers (ADR 0007) ----------------------------------------------------------
def clo(roots, **kw):
    r = inv.closure(roots, **kw); return r
legacy = json.loads(Path('/mnt/shared/AI/vm/cachy-m3/base-20261216/MANIFEST.json').read_text())
AUDIT_EXTRA = '/mnt/shared/AI/vm/cachy-m3/base-20261216/MANIFEST.json'   # our own build report, not personal data
sets = {
    'boot-core-min': ['filesystem', 'bash', 'coreutils', 'util-linux', 'gawk'],
    'boot-core': ['filesystem', 'bash', 'coreutils', 'util-linux', 'gawk', 'python'],   # + python: cachy agent (xfer.py, relay_guest.py)
    'c': ['gcc', 'make'],
    'c-full': ['gcc', 'make', 'binutils', 'pkgconf', 'grep', 'sed', 'findutils', 'diffutils', 'tar', 'gzip', 'which'],
    'python-dev': ['python', 'python-pip', 'python-setuptools', 'python-pytest'],
    'node': ['nodejs', 'npm'],
    'git': ['git'], 'pacman': ['pacman'],
}
layers = {}
core = set(clo(sets['boot-core']).packages)
for k, roots in sets.items():
    roots = [r for r in roots if inv.satisfiers(r)]
    r = clo(roots); s = set(r.packages)
    layers[k] = {'roots': roots, 'closure': len(s), 'closure_gib': round(inv.installed_size(s) / 2**30, 3),
                 'beyond_core': len(s - core), 'beyond_core_gib': round(inv.installed_size(s - core) / 2**30, 3),
                 'ambiguous': r.ambiguous, 'ineligible': r.ineligible, 'unresolved': r.unresolved}
legacy_set = set(legacy['packages'])
legacy_roots = legacy['roots']
cur_legacy = set(clo(legacy_roots).packages)
c_union = core | set(clo(sets['c']).packages)
res['layers'] = layers
res['legacy_base'] = {'packages': len(legacy_set), 'roots': legacy_roots, 'recomputed_today': len(cur_legacy),
                      'in_boot_core': len(legacy_set & core), 'c_layer_part': len((legacy_set - core) & c_union),
                      'other': sorted(legacy_set - c_union)}
res['zlib_target'] = {'boot_core_plus_c': len(c_union), 'gib': round(inv.installed_size(c_union) / 2**30, 3)}
for k, v in layers.items():
    print(f'      {k:14s} roots={",".join(v["roots"])}: closure {v["closure"]} ({v["closure_gib"]} GiB), beyond core {v["beyond_core"]} '
          f'({v["beyond_core_gib"]} GiB) ambiguous={list(v["ambiguous"])} ineligible={list(v["ineligible"])}')
check(f'legacy base {len(legacy_set)} = boot core {len(legacy_set & core)} + C layer {len((legacy_set - core) & c_union)} + '
      f'other {len(legacy_set - c_union)}; zlib target (core ∪ C) = {len(c_union)} packages', len(c_union) < len(legacy_set))

# 7. incremental update benchmark on a tmpfs copy of the db ----------------------------------------------------
stage = I.STAGING / 'dbcopy'; shutil.rmtree(stage, ignore_errors=True)
shutil.copytree('/var/lib/pacman/local', stage / 'local'); shutil.copytree('/var/lib/pacman/sync', stage / 'sync')
bench_idx = Path('/mnt/shared/AI/vm/cachy-index/bench.sqlite')
b0 = I.build(stage, bench_idx, log=lambda *_: None)
inc = []
names = sorted(n for n in os.listdir(stage / 'local') if n != 'ALPM_DB_VERSION')
for k in (1, 10, 100):
    for dn in rng.sample(names, k):
        p = stage / 'local' / dn / 'desc'; p.write_text(p.read_text().replace('%REASON%', '%REASON%'))   # rewrite -> new mtime
        os.utime(p, ns=(time.time_ns(), time.time_ns()))
    s = I.build(stage, bench_idx, previous=bench_idx, log=lambda *_: None)
    inc.append({'changed': k, **s})
    print(f'      incremental: {k:3d} changed -> {s["parsed"]} parsed, {s["reused"]} reused, {s["seconds"]:.2f} s')
full_after = I.build(stage, Path('/mnt/shared/AI/vm/cachy-index/bench-full.sqlite'), log=lambda *_: None)
same = (sorted(I.sqlite3.connect(bench_idx).execute('SELECT name,version,fp FROM packages')) ==
        sorted(I.sqlite3.connect('/mnt/shared/AI/vm/cachy-index/bench-full.sqlite').execute('SELECT name,version,fp FROM packages')))
cnt = lambda p: I.sqlite3.connect(p).execute('SELECT count(*), sum(length(path)) FROM files').fetchone()
same &= cnt(bench_idx) == cnt('/mnt/shared/AI/vm/cachy-index/bench-full.sqlite')
res['incremental'] = {'baseline_full': b0, 'runs': inc, 'full_after': full_after, 'identical_to_full': same}
check(f'incremental updates (1/10/100 changed) match a full rebuild; full {b0["seconds"]:.2f} s', same and all(r['parsed'] == r['changed'] for r in inc))
for f in ('bench.sqlite', 'bench-full.sqlite'): (INDEX.parent / f).unlink(missing_ok=True); I.forget_trust(INDEX.parent / f)
shutil.rmtree(stage, ignore_errors=True)

# 8. lookup speed on the NTFS-resident index -------------------------------------------------------------------
probe = rng.sample(all_paths, 10000)
t = time.perf_counter(); [inv.owners(p) for p in probe]; dt = time.perf_counter() - t
t2 = time.perf_counter(); r = inv.closure(sets['c-full']); dt2 = time.perf_counter() - t2
res['lookup'] = {'owner_10k_s': round(dt, 3), 'closure_c_full_ms': round(dt2 * 1000, 1)}
check(f'lookups: 10,000 owner queries {dt:.2f} s ({dt / 10:.2f} ms each), C-full closure {dt2 * 1000:.0f} ms', dt < 10)

# 9. mtree verification of the boot core (reads only package-owned, policy-eligible files) ----------------------
n1 = len(opens); t = time.perf_counter(); ver = {}
for p in sorted(core):
    ver[p] = inv.verify(p)
tv = time.perf_counter() - t
reads = opens[n1:]
listed = {r[0] for p in core for r in inv.files_of(p)}
stray = [p for p in reads if p not in listed]
mm = {p: v['mismatch'] for p, v in ver.items() if v['mismatch']}
res['verify_core'] = {'packages': len(core), 'files_ok': sum(v['ok'] for v in ver.values()), 'mismatch': mm,
                      'missing': {p: v['missing'] for p, v in ver.items() if v['missing']},
                      'skipped': sum(len(v['skipped']) for v in ver.values()), 'seconds': round(tv, 2), 'stray_reads': stray[:20]}
check(f'mtree verify boot core: {len(core)} packages, {res["verify_core"]["files_ok"]} files ok, '
      f'{sum(map(len, mm.values()))} mismatched, {res["verify_core"]["skipped"]} skipped by policy, {tv:.1f} s', True)
check('read audit (verify): only files the index lists for those packages were opened', not stray, stray[:5])

res['peak_rss_mib'] = round(rss(), 1)
res['ok'] = ok_all
(out / 'host-check.json').write_text(json.dumps(res, indent=1, default=list))
print('M6.1 HOST CHECK:', 'PASS' if ok_all else 'FAIL', f'(peak RSS {rss():.0f} MiB) -> {out / "host-check.json"}')
sys.exit(0 if ok_all else 1)
