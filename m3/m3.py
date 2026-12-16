"""M3: one useful offline development guest. Read-only package-verified base image + disposable overlay.
Usage: python3 -I -B -u m3.py BASE_DIR OUTDIR
BASE_DIR holds base.img + base.img.sha256 (from buildbase.py). OUTDIR must not exist."""
import hashlib, importlib.util, json, os, re, shutil, subprocess as sp, sys, tarfile, tempfile, time
from pathlib import Path
here = Path(__file__).resolve().parent
def _load(name, path):
    s = importlib.util.spec_from_file_location(name, path); m = importlib.util.module_from_spec(s); s.loader.exec_module(m); return m
L = _load('m2lib', here.parent / 'm2' / 'm2lib.py')
R = _load('ref', here / 'ref.py')

# M3 export contract (same parser/policy/store code as M2.1, wider allowlist)
L.ALLOW = frozenset({'summary.txt', 'history.jsonl', 'change.patch'})
L.EXPORT_CAP = 3 * 90 * 1024 + 4096
PATCH_MAX = 16 * 1024
MEM = os.environ.get('M3_MEM', '1536M')   # guest RAM; scaled from measurements
STAGED = 'libyaml-0.2.5-3.1-x86_64_v4.pkg.tar.zst'   # verified below against the signed sync DB
env = {'PATH': '/usr/bin', 'HOME': '/nonexistent', 'LC_ALL': 'C', 'LANG': 'C'}

def sha256_file(p):
    h = hashlib.sha256()
    with open(p, 'rb') as f:
        for c in iter(lambda: f.read(1 << 20), b''): h.update(c)
    return h.hexdigest()

def review_patch(data, allowed=r'(src|tests)/[A-Za-z0-9_.\-/]+$'):
    """Host structural review of a guest-made change before it may be carried forward. Returns reasons to refuse."""
    why = []
    if not data: return why
    if len(data) > PATCH_MAX: why.append(f'patch {len(data)} B > {PATCH_MAX}')
    try: text = data.decode('ascii')
    except UnicodeDecodeError: return why + ['patch is not ASCII text']
    for bad in ('GIT binary patch', 'Binary files', 'new mode', 'old mode', 'deleted file mode', 'new file mode 120000', 'rename from', 'copy from'):
        if bad in text: why.append(f'patch contains "{bad}"')
    paths = re.findall(r'^diff --git a/(\S+) b/(\S+)$', text, re.M)
    if not paths: why.append('no diff headers')
    for a, b in paths:
        for p in (a, b):
            if '..' in p.split('/') or p.startswith('/') or not re.match(allowed, p): why.append(f'path not allowed: {p[:60]}')
    return why

def find_staged():
    p = Path('/var/cache/pacman/pkg') / STAGED
    db = Path('/var/lib/pacman/sync/cachyos-extra-znver4.db')
    with tarfile.open(db) as t:
        for m in t.getmembers():
            if m.name.endswith('/desc'):
                txt = t.extractfile(m).read().decode()
                if f'%FILENAME%\n{STAGED}\n' in txt:
                    want = re.search(r'%SHA256SUM%\n([0-9a-f]{64})', txt).group(1)
                    got = sha256_file(p)
                    if got != want: sys.exit(f'staged package hash mismatch: {got} vs {want}')
                    return p, want
    sys.exit('staged package not in sync db')

def main():
    base_dir, out = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve()
    out.mkdir(parents=True); logs = out / 'logs'; logs.mkdir(); store = out / 'checkpoints'
    os.nice(10)
    img = base_dir / 'base.img'
    trust = json.loads((here.parent / 'trust' / 'base-images.json').read_text())   # Linux partition, not the shared NTFS volume
    want = trust[base_dir.name]['sha256']
    side = (base_dir / 'base.img.sha256').read_text().split()[0] if (base_dir / 'base.img.sha256').exists() else None
    t = time.monotonic(); before = sha256_file(img); hash_s = time.monotonic() - t
    print(f'Base image {img.stat().st_size/2**20:.0f} MiB, sha256 vs trusted record on /home: {"matches" if before == want else "MISMATCH"}'
          f' ({hash_s:.1f} s); copy on NTFS {"agrees" if side == want else "DISAGREES (ignored, not trusted)"}', flush=True)
    if before != want: sys.exit(1)
    pin = (here / 'PIN').read_text().strip()
    pkg, pkg_sha = find_staged()
    print(f'Staged package {pkg.name}: sha256 matches signed cachyos-extra-znver4.db ({pkg_sha[:16]}…)', flush=True)
    token = None  # M3 has no secret fixture; the M2.1 canary suite covers that
    rows, ok_all = [], True
    with tempfile.TemporaryDirectory(prefix='cachy-m3-', dir='/tmp') as d:
        d = Path(d)
        # small initramfs: static init + overlay module + /work (test script, pinned project)
        root = d / 'initramfs'
        for x in ('dev', 'proc', 'work/project'): (root / x).mkdir(parents=True, exist_ok=True)
        sp.run(['gcc', '-O2', '-static', '-s', '-o', str(root / 'init'), str(here / 'init.c')], check=True, env=env)
        mod = Path(f'/usr/lib/modules/{os.uname().release}/kernel/fs/overlayfs/overlay.ko.zst')
        shutil.copyfile(mod, root / 'overlay.ko.zst')
        shutil.copyfile(here / 'guest.sh', root / 'work' / 'test.sh')
        sp.run(['git', 'clone', '-q', '--no-hardlinks', str(here / 'fixture.git'), str(root / 'work' / 'project')], check=True,
               env={**env, 'GIT_CONFIG_NOSYSTEM': '1'})
        sp.run(['git', '-C', str(root / 'work' / 'project'), 'checkout', '-q', pin], check=True, env={**env, 'GIT_CONFIG_NOSYSTEM': '1'})
        base = L.cpio_gz(root)
        print(f'Initramfs {len(base):,} bytes gzip (static init, overlay module, test script, pinned project)', flush=True)
        # staged local repo for the in-guest pacman test
        repo = d / 'repo'; repo.mkdir(); shutil.copyfile(pkg, repo / pkg.name)
        sp.run(['repo-add', '-q', str(repo / 'staged.db.tar.gz'), str(repo / pkg.name)], check=True, env=env, capture_output=True)
        # symlinks made by repo-add (staged.db -> staged.db.tar.gz) are stored as plain copies of their target
        repo_files = {f'/work/repo/{p.name}': p.resolve(strict=True).read_bytes() for p in repo.iterdir()}
        repo_layer = L.layer(d, repo_files, 'repo')
        proposal_layer = L.layer(d, {'/work/proposal/change.patch': (here / 'change.patch').read_bytes()}, 'proposal')
        drive = ['-drive', f'file={img},if=virtio,format=raw,readonly=on']
        ref_alt = R.tally((here / 'fixture-src' / 'inputs' / 'b.txt').read_bytes())
        ref_uni = R.unique((here / 'fixture-src' / 'inputs' / 'b.txt').read_bytes())

        approved_patch = (here / 'change.patch').read_bytes()
        verifier_log = []

        def fields(summary):
            m = re.fullmatch(r'rev=([0-9a-f]{40}) patched=([01]) alt=([0-9]+ [0-9]+ [0-9]+ [0-9a-f]{8}) unique=(none|[0-9]+) tests=(pass) bin=([0-9a-f]{64}) runs=([0-9]+)\n',
                             summary.decode('ascii', 'replace'))
            return dict(zip(('rev', 'patched', 'alt', 'unique', 'tests', 'bin', 'runs'), m.groups())) if m else None

        def fixture_policy(files):
            """Production rule, before publish: review the change, check the exported result against the host reference,
            then have a separate fresh VM rebuild from the candidate state and match it."""
            why = review_patch(files.get('change.patch', b''))
            f = fields(files.get('summary.txt', b''))
            if f is None: return why + ['summary.txt malformed']
            if f['rev'] != pin: why.append('wrong revision')
            if f['alt'] != ref_alt: why.append(f'alt result {f["alt"]!r} != host reference {ref_alt!r}')
            patch = files.get('change.patch', b'')
            if (f['patched'] == '1') != bool(patch): why.append('patched flag does not match change.patch')
            if patch and patch == approved_patch and f['unique'] != ref_uni: why.append(f'unique {f["unique"]} != host reference {ref_uni}')
            if not patch and f['unique'] != 'none': why.append('unique reported without a change')
            if patch and patch != approved_patch: why.append('no host reference for this change (only the approved change is known)')
            if why: return why
            vlayer = L.layer(d, {f'/work/state/{n}': b for n, b in files.items()}, 'verify')
            v = L.vm(d, base, 'verify', [vlayer], '/nonexistent-host-canary', 180, None, extra_qemu=drive, mem=MEM, append=f'm3.pin={pin}')
            vf, verrs = L.parse_export(v['export'], v['session'])
            vwhy = L.decide(v, vf, verrs, [])
            verifier_log.append(dict(session=v['session'], elapsed=round(v['elapsed'], 2), refused=vwhy))
            if vwhy: return ['verifier VM failed: ' + '; '.join(vwhy)]
            g = fields(vf['summary.txt'])
            for k in ('rev', 'patched', 'alt', 'unique', 'tests', 'bin'):
                if g is None or g[k] != f[k]: why.append(f'verifier disagrees on {k}: {f[k]} vs {g[k] if g else None}')
            return why

        def case(label, mode, restore, expect_patched, layers=(), expect='publish', reason=None):
            nonlocal ok_all
            rf = store / restore if restore else None
            r = L.run_and_maybe_publish(d, base, store, mode, rf, layers, '/nonexistent-host-canary', [], 180,
                                        None, extra_policy=fixture_policy,
                                        extra_qemu=drive, mem=MEM, append=f'm3.pin={pin}')
            con = r['console'].replace('\r', '')   # serial console uses CRLF
            # host-side checks of what the guest claimed, against independent references
            alt = re.search(r'^ALT inputs/b.txt => (.+)$', con, re.M)
            uni = re.search(r'^UNIQUE inputs/b.txt => (\d+)$', con, re.M)
            binsha = re.search(r'^BIN sha256=([0-9a-f]{64})$', con, re.M)
            growth = re.search(r'^GROWTH overlay_upper_bytes=(-?\d+) initramfs_work_bytes=(-?\d+) guest_tmp_bytes=(-?\d+)$', con, re.M)
            checks = {'alt output = host reference': bool(alt) and alt.group(1) == ref_alt,
                      'unique: ' + ('= host reference' if expect_patched else 'unsupported'):
                          (bool(uni) and uni.group(1) == ref_uni) if expect_patched else ('UNIQUE unsupported (exit 2)' in con),
                      'make test passed': bool(re.search(r'^ok\s+tally tests/data/a\.txt -> 3 11 52 7805dee8$', con, re.M)),
                      'OS clean at start': 'OS CLEAN:' in con}
            if mode == 'osdirty': checks['package installed+working in guest'] = 'PKG works: libyaml 0.2.5' in con
            if expect == 'refuse':
                checks = {'refused before publish': r['checkpoint'] is None and bool(r['refused'])}
                if reason: checks[f'refused because: {reason}'] = any(reason in x for x in r['refused'])
            ok = (r['checkpoint'] is not None or expect == 'refuse') and all(checks.values())
            ok_all &= ok
            (logs / f'{label}-console.log').write_text(con)
            row = dict(test=label, mode=mode, restored_from=restore, checkpoint=r['checkpoint'], refused=r['refused'],
                       checks=checks, bin_sha256=binsha.group(1) if binsha else None,
                       launch_to_ready_s=r['marks'].get('GUEST_READY'), total_s=round(r['elapsed'], 2),
                       qemu_peak_rss_mib=round(r['qemu_peak_rss_kib'] / 1024), overlay_upper_kib=int(growth.group(1)) // 1024 if growth else None,
                       initramfs_work_kib=int(growth.group(2)) // 1024 if growth else None,
                       guest_tmp_kib=int(growth.group(3)) // 1024 if growth else None, verdict='PASS' if ok else 'FAIL')
            rows.append(row)
            print(f"{row['verdict']}  {label:<24} -> {r['checkpoint'] or 'refused'}  ready {row['launch_to_ready_s']} s, total {row['total_s']} s, "
                  f"QEMU peak {row['qemu_peak_rss_mib']} MiB, overlay +{row['overlay_upper_kib']} KiB, /work +{row['initramfs_work_kib']} KiB, /tmp {row['guest_tmp_kib']} KiB", flush=True)
            for k, v in checks.items():
                if not v: print('      FAILED CHECK:', k)
            if r['refused']: print('      refused:', '; '.join(r['refused']))
            for l in con.splitlines():
                if re.match(r'(GUEST ERROR|INIT FAIL|CARRIED|CHANGE|PKG|OSDIRTY|TOOLS|PKGDB|BOUNDARY)', l): print('     ', l)
            return r

        case('A-clean-build-1', 'build', None, False)
        case('B-clean-build-2', 'build', None, False)
        rc = case('C-change-in-guest', 'change', '0002', True, [proposal_layer])
        case('D-change-carried', 'build', '0003', True)
        case('E-unapproved-os-changes', 'osdirty', '0004', True, [repo_layer])
        case('F-os-changes-gone', 'build', '0005', True)
        case('G-recover-older-version', 'build', '0002', False)
        bad_layer = L.layer(d, {'/work/proposal/change.patch': (here / 'bad-change.patch').read_bytes()}, 'bad')
        case('H-bad-change-refused', 'change', '0002', True, [bad_layer], expect='refuse', reason='path not allowed: Makefile')
        case('I-wrong-result-refused', 'lie', '0004', True, expect='refuse', reason='!= host reference')
        case('J-wrong-binary-hash-refused', 'liebin', '0004', True, expect='refuse', reason='verifier disagrees on bin')

    a, b = rows[0]['bin_sha256'], rows[1]['bin_sha256']
    repro = a is not None and a == b
    print(f'\nClean build twice: binary sha256 {"identical" if repro else "DIFFERENT"} ({a[:16] if a else None}…)')
    ok_all &= repro
    patch = (store / '0003' / 'change.patch').read_bytes() if (store / '0003').exists() else b''
    pr = review_patch(patch)
    print(f'Carried change 0003: {len(patch)} B, review {"passed" if not pr else "FAILED " + str(pr)}; '
          f'same as proposal: {patch == (here / "change.patch").read_bytes()}')
    after = sha256_file(img)
    print('Base image unchanged after all VMs:', after == before)
    ok_all &= after == before
    audit = {}
    for c in sorted(p.name for p in store.iterdir() if re.fullmatch(r'\d{4}', p.name)):
        try: L.validate_checkpoint(store / c); audit[c] = 'ok'
        except L.CheckpointError as e: audit[c] = f'BAD {e}'; ok_all = False
    print('Checkpoint audit:', audit, '| LATEST ->', L.resolve_latest(store).name)
    (out / 'results.json').write_text(json.dumps(dict(rows=rows, base_image=str(img), base_sha256=before, base_unchanged=after == before,
                                                       clean_build_identical=repro, staged_package=pkg.name, verifier_runs=verifier_log, pin=pin, audit=audit,
                                                       pass_=ok_all), indent=1))
    print('M3 SUITE:', 'PASS' if ok_all else 'FAIL')
    sys.exit(0 if ok_all else 1)

if __name__ == '__main__':
    main()
