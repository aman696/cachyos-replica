"""Build the M3 read-only base: an ext4 image holding the files of a package closure, copied from the host
only when they match pacman's local mtree sha256 (i.e. the packaged original). Locally modified config files
are left out; a few are generated clean. No project code runs here. No package is downloaded.
Usage: python3 -I -B buildbase.py OUTDIR PKG...   (OUTDIR must not exist)"""
import gzip, hashlib, io, json, os, re, stat, subprocess as sp, sys, tarfile, tempfile, time
from pathlib import Path
import importlib.util
here = Path(__file__).resolve().parent
_s = importlib.util.spec_from_file_location('closure', here / 'closure.py'); C = importlib.util.module_from_spec(_s); _s.loader.exec_module(C)

EXCLUDE = ('usr/share/man/', 'usr/share/doc/', 'usr/share/info/', 'usr/share/locale/', 'usr/share/gtk-doc/', 'usr/share/help/')
ROOT = Path('/')

def unvis(s):  # mtree octal escapes, e.g. \040
    return re.sub(rb'\\([0-7]{3})', lambda m: bytes([int(m.group(1), 8)]), s.encode()).decode('utf-8', 'surrogateescape')

def mtree_entries(pkgdir):
    defaults = {}
    for line in gzip.decompress((pkgdir / 'mtree').read_bytes()).decode().splitlines():
        if not line or line.startswith('#'): continue
        parts = line.split()
        if parts[0] == '/set':
            defaults.update(dict(p.split('=', 1) for p in parts[1:])); continue
        if parts[0] == '/unset': continue
        e = dict(defaults); e.update(dict(p.split('=', 1) for p in parts[1:] if '=' in p))
        path = unvis(parts[0])
        if path.startswith('./'): path = path[2:]
        if path in ('.BUILDINFO', '.INSTALL', '.PKGINFO', '.MTREE', '.CHANGELOG'): continue
        e['path'] = path
        if 'link' in e: e['link'] = unvis(e['link'])
        yield e

GENERATED = {
    'etc/passwd': ('root:x:0:0:root:/root:/bin/bash\nagent:x:1000:1000:agent:/home/agent:/bin/bash\nnobody:x:65534:65534:Nobody:/:/usr/bin/nologin\n', 0o644),
    'etc/group': ('root:x:0:root\nagent:x:1000:\nnobody:x:65534:\n', 0o644),
    'etc/shadow': ('root:!*:20000::::::\nagent:!*:20000::::::\nnobody:!*:20000::::::\n', 0o600),
    'etc/gshadow': ('root:!*::root\nagent:!*::\nnobody:!*::\n', 0o600),
    'etc/hostname': ('cachy-guest\n', 0o644),
    'etc/resolv.conf': ('', 0o644),
    'etc/pacman.conf': ('# M3 guest: only the staged local repo; no mirrors, no network.\n[options]\nArchitecture = auto\n'
                        'CheckSpace\nNoExtract = usr/share/man/* usr/share/doc/* usr/share/info/* usr/share/locale/* usr/share/help/* usr/share/gtk-doc/*\n'
                        '# Packages in [staged] were verified on the host: sha256 vs a sync DB whose signature was checked.\n'
                        '[staged]\nSigLevel = Never\nServer = file:///work/repo\n', 0o644),
}
EXTRA_DIRS = ['dev', 'proc', 'sys', 'run', 'tmp', 'root', 'home/agent', 'work', 'var/lib/pacman/sync', 'var/cache/pacman/pkg', 'var/log', 'var/tmp', 'mnt']

SKIP_UNREADABLE = {  # root-only files not needed in a guest; skipped by name, anything else unreadable is an error
    'usr/lib/dbus-daemon-launch-helper', 'usr/share/factory/etc/shadow', 'usr/share/factory/etc/gshadow',
    'usr/share/factory/etc/crypttab', 'usr/share/factory/etc/libaudit.conf'}

def backup_set(pkgdir):
    out, on = set(), False
    for line in (pkgdir / 'files').read_text().splitlines():
        if line.startswith('%'): on = line == '%BACKUP%'; continue
        if on and line: out.add(line.split('\t')[0])
    return out

def main():
    out = Path(sys.argv[1]).resolve(); roots = sys.argv[2:]
    names, missing = C.closure(roots)
    if missing: sys.exit(f'unresolved deps: {missing}')
    t0 = time.monotonic()
    report = {'roots': roots, 'packages': {}, 'excluded_modified_config': [], 'excluded_unreadable_config': [],
              'generated': sorted(GENERATED), 'excluded_prefixes': EXCLUDE, 'errors': []}
    with tempfile.TemporaryDirectory(prefix='m3-base-', dir='/tmp') as d:
        d = Path(d); tpath = d / 'base.tar'
        seen = {}
        with tarfile.open(tpath, 'w', format=tarfile.PAX_FORMAT) as tar:
            def add(path, kind, mode, mtime, data=None, link=None):
                if path in seen: return
                parts = path.split('/')
                for i in range(1, len(parts)):
                    q = '/'.join(parts[:i])
                    if q not in seen: add(q, 'dir', 0o755, mtime)
                ti = tarfile.TarInfo(path); ti.uid = ti.gid = 0; ti.uname = ti.gname = 'root'; ti.mode = mode; ti.mtime = int(float(mtime))
                if kind == 'dir': ti.type = tarfile.DIRTYPE; tar.addfile(ti)
                elif kind == 'link': ti.type = tarfile.SYMTYPE; ti.linkname = link; tar.addfile(ti)
                else: ti.size = len(data); tar.addfile(ti, io.BytesIO(data))
                seen[path] = kind
            for n in sorted(names):
                pk = C.pkgs[n]; backup = backup_set(pk['dir'])
                cnt = {'files': 0, 'bytes': 0, 'links': 0, 'dirs': 0, 'skipped_docs': 0}
                for e in mtree_entries(pk['dir']):
                    p, typ = e['path'], e.get('type', 'file')
                    if p.startswith(EXCLUDE) or any(p + '/' == x for x in EXCLUDE): cnt['skipped_docs'] += 1; continue
                    mode = int(e.get('mode', '644'), 8)
                    if typ == 'dir': add(p, 'dir', mode, e.get('time', '0')); cnt['dirs'] += 1; continue
                    if typ == 'link': add(p, 'link', 0o777, e.get('time', '0'), link=e['link']); cnt['links'] += 1; continue
                    if p in GENERATED: continue
                    try: data = (ROOT / p).read_bytes()
                    except PermissionError:
                        if p in SKIP_UNREADABLE: report.setdefault('skipped_unreadable', []).append(f'{n}: {p}'); continue
                        (report['excluded_unreadable_config'] if p in backup else report['errors']).append(f'{n}: {p} unreadable'); continue
                    except FileNotFoundError:
                        (report['excluded_modified_config'] if p in backup else report['errors']).append(f'{n}: {p} missing on host'); continue
                    if hashlib.sha256(data).hexdigest() != e.get('sha256digest'):
                        if p in backup: report['excluded_modified_config'].append(f'{n}: {p}'); continue
                        report['errors'].append(f'{n}: {p} sha256 differs from package'); continue
                    add(p, 'file', mode, e.get('time', '0'), data=data); cnt['files'] += 1; cnt['bytes'] += len(data)
                report['packages'][n] = dict(version=pk['f']['VERSION'][0], **cnt)
                # pacman local db entry so the guest's pacman knows what is installed
                dbdir = f'var/lib/pacman/local/{pk["dir"].name}'
                for x in ('desc', 'files', 'mtree'):
                    if (pk['dir'] / x).exists(): add(f'{dbdir}/{x}', 'file', 0o644, time.time(), data=(pk['dir'] / x).read_bytes())
            add('var/lib/pacman/local/ALPM_DB_VERSION', 'file', 0o644, time.time(), data=Path('/var/lib/pacman/local/ALPM_DB_VERSION').read_bytes())
            for p, (txt, mode) in GENERATED.items(): add(p, 'file', mode, time.time(), data=txt.encode())
            for p in EXTRA_DIRS:
                for i in range(1, len(p.split('/')) + 1):
                    q = '/'.join(p.split('/')[:i])
                    if q not in seen: add(q, 'dir', 0o1777 if q in ('tmp', 'var/tmp') else 0o755, time.time())
        if report['errors']:
            print('ERRORS (build refused):'); [print(' ', x) for x in report['errors'][:40]]; sys.exit(1)
        tsize = tpath.stat().st_size
        img = d / 'base.img'
        size = int(tsize * 1.25) + 128 * 2**20; size -= size % 4096
        with open(img, 'wb') as f: f.truncate(size)
        sp.run(['mkfs.ext4', '-q', '-F', '-L', 'cachy-m3-base', '-m', '0', '-O', '^has_journal', '-N', str(int(len(seen) * 1.3) + 4096),
                '-E', 'root_owner=0:0', '-d', str(tpath), str(img)], check=True, env={'PATH': '/usr/bin', 'LC_ALL': 'C'})
        h = hashlib.sha256()
        with open(img, 'rb') as f:
            for chunk in iter(lambda: f.read(1 << 20), b''): h.update(chunk)
        digest = h.hexdigest()
        out.mkdir(parents=True)
        dst = out / 'base.img'
        with open(img, 'rb') as fi, open(dst, 'xb') as fo:
            for chunk in iter(lambda: fi.read(1 << 20), b''): fo.write(chunk)
            fo.flush(); os.fsync(fo.fileno())
        os.chmod(dst, 0o444)
        h2 = hashlib.sha256()
        with open(dst, 'rb') as f:
            for chunk in iter(lambda: f.read(1 << 20), b''): h2.update(chunk)
        report.update(image_sha256=digest, image_bytes=size, tar_bytes=tsize, entries=len(seen),
                      readback_sha256_matches=h2.hexdigest() == digest, build_seconds=round(time.monotonic() - t0, 1),
                      kernel=os.uname().release, built=time.strftime('%Y-%m-%dT%H:%M:%S%z'))
        (out / 'MANIFEST.json').write_text(json.dumps(report, indent=1))
        (out / 'base.img.sha256').write_text(f'{digest}  base.img\n')
        # trusted copy of the hash lives on the Linux partition, not next to the image on shared NTFS
        trust = here.parent / 'trust' / 'base-images.json'
        rec = json.loads(trust.read_text()) if trust.exists() else {}
        if out.name in rec: sys.exit(f'trust record for {out.name} already exists')
        rec[out.name] = {'sha256': digest, 'bytes': size, 'source': 'buildbase.py, hash of the /tmp build copy', 'recorded': report.get('built') or time.strftime('%Y-%m-%dT%H:%M:%S%z')}
        if trust.exists(): trust.chmod(0o644)
        trust.write_text(json.dumps(rec, indent=1)); trust.chmod(0o444)
    tot = sum(v['bytes'] for v in report['packages'].values())
    print(f"packages={len(report['packages'])} entries={report['entries']} file bytes={tot/2**20:.0f} MiB tar={report['tar_bytes']/2**20:.0f} MiB "
          f"image={report['image_bytes']/2**20:.0f} MiB build={report['build_seconds']} s")
    print(f"modified configs left out: {len(report['excluded_modified_config'])}, unreadable configs left out: {len(report['excluded_unreadable_config'])}")
    print('image sha256', report['image_sha256'], '| readback on target matches:', report['readback_sha256_matches'])
    sys.exit(0 if report['readback_sha256_matches'] else 1)

if __name__ == '__main__':
    main()
