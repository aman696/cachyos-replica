"""Build a read-only ext4 image with Pi's node_modules, assembled only from npm tarballs whose sha512 matches
package-lock.json (taken from the local npm cache; no network, no npm, no install scripts).
Usage: python3 -I -B buildpi.py PI_TOOL_DIR OUTDIR"""
import base64, hashlib, io, json, os, subprocess as sp, sys, tarfile, tempfile, time
from pathlib import Path, PurePosixPath
here = Path(__file__).resolve().parent
CACHE = Path.home() / '.npm' / '_cacache' / 'content-v2' / 'sha512'

def wanted(v):
    if v.get('os') and 'linux' not in v['os']: return False
    if v.get('cpu') and 'x64' not in v['cpu']: return False
    if v.get('libc') and 'glibc' not in v['libc']: return False
    return True

def main():
    src, out = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve()
    lock = json.loads((src / 'package-lock.json').read_text())
    report = {'packages': {}, 'skipped_platform': [], 'errors': []}
    t0 = time.monotonic()
    with tempfile.TemporaryDirectory(prefix='m4-pi-', dir='/tmp') as d:
        d = Path(d); tpath = d / 'pi.tar'; seen = set()
        with tarfile.open(tpath, 'w', format=tarfile.PAX_FORMAT) as tar:
            def add(path, data=None, mode=0o644, link=None):
                parts = path.split('/')
                for i in range(1, len(parts)):
                    q = '/'.join(parts[:i])
                    if q not in seen:
                        ti = tarfile.TarInfo(q); ti.type = tarfile.DIRTYPE; ti.mode = 0o755; ti.uid = ti.gid = 0; tar.addfile(ti); seen.add(q)
                if path in seen: return
                ti = tarfile.TarInfo(path); ti.uid = ti.gid = 0; ti.mode = mode
                if data is None and link is None: ti.type = tarfile.DIRTYPE; tar.addfile(ti)
                elif link is not None: ti.type = tarfile.SYMTYPE; ti.linkname = link; tar.addfile(ti)
                else: ti.size = len(data); tar.addfile(ti, io.BytesIO(data))
                seen.add(path)
            add('package.json', (src / 'package.json').read_bytes()); add('package-lock.json', (src / 'package-lock.json').read_bytes())
            for k, v in sorted(lock['packages'].items()):
                if not k: continue
                if not wanted(v): report['skipped_platform'].append(k); continue
                integ = v['integrity']; assert integ.startswith('sha512-')
                hx = base64.b64decode(integ[7:]).hex()
                blob = (CACHE / hx[:2] / hx[2:4] / hx[4:]).read_bytes()
                if hashlib.sha512(blob).hexdigest() != hx: report['errors'].append(f'{k}: sha512 mismatch'); continue
                n = 0
                with tarfile.open(fileobj=io.BytesIO(blob), mode='r:gz') as t:
                    for m in t.getmembers():
                        p = PurePosixPath(m.name)
                        rel = PurePosixPath(*p.parts[1:]) if len(p.parts) > 1 else None   # strip "package/"
                        if rel is None: continue
                        if rel.is_absolute() or '..' in rel.parts: report['errors'].append(f'{k}: unsafe path {m.name}'); continue
                        dest = f'{k}/{rel}'
                        if m.isdir(): add(dest)
                        elif m.isfile():
                            add(dest, t.extractfile(m).read(), 0o755 if m.mode & 0o111 else 0o644); n += 1
                        elif m.issym(): add(dest, link=m.linkname)
                        else: report['errors'].append(f'{k}: unsupported member type {m.name}')
                report['packages'][k] = dict(version=v.get('version'), files=n, integrity=integ[:20] + '…')
        if report['errors']:
            print('ERRORS:', *report['errors'][:20], sep='\n  '); sys.exit(1)
        img = d / 'pi.img'; size = int(tpath.stat().st_size * 1.4) + 64 * 2**20; size -= size % 4096
        with open(img, 'wb') as f: f.truncate(size)
        sp.run(['mkfs.ext4', '-q', '-F', '-L', 'pi', '-m', '0', '-O', '^has_journal', '-N', str(len(seen) * 2 + 4096),
                '-E', 'root_owner=0:0', '-d', str(tpath), str(img)], check=True, env={'PATH': '/usr/bin', 'LC_ALL': 'C'})
        h = hashlib.sha256(img.read_bytes()).hexdigest()
        out.mkdir(parents=True)
        with open(img, 'rb') as fi, open(out / 'pi.img', 'xb') as fo:
            fo.write(fi.read()); fo.flush(); os.fsync(fo.fileno())
        ok = hashlib.sha256((out / 'pi.img').read_bytes()).hexdigest() == h
        report.update(image_sha256=h, image_bytes=size, entries=len(seen), readback_ok=ok, seconds=round(time.monotonic() - t0, 1))
        (out / 'MANIFEST.json').write_text(json.dumps(report, indent=1))
        trust = here.parent / 'trust' / 'base-images.json'
        rec = json.loads(trust.read_text())
        if out.name in rec: sys.exit('trust record exists')
        rec[out.name] = {'sha256': h, 'bytes': size, 'source': 'buildpi.py, from lockfile-verified npm tarballs', 'recorded': time.strftime('%Y-%m-%dT%H:%M:%S%z')}
        trust.chmod(0o644); trust.write_text(json.dumps(rec, indent=1)); trust.chmod(0o444)
    print(f"packages={len(report['packages'])} skipped (other platforms)={len(report['skipped_platform'])} entries={report['entries']} "
          f"image={size/2**20:.0f} MiB readback_ok={ok} sha256={h[:16]}… {report['seconds']} s")

if __name__ == '__main__':
    main()
