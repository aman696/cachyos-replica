"""Find cached packages not in the base whose deps the base satisfies; verify sha256 against sync DBs."""
import hashlib, io, re, sys, tarfile
from pathlib import Path
import importlib.util
s = importlib.util.spec_from_file_location('closure', Path(__file__).resolve().parent / 'closure.py'); C = importlib.util.module_from_spec(s); s.loader.exec_module(C)
base = {l.split()[0] for l in Path(sys.argv[1]).read_text().splitlines()}
prov = set(base)
for n in base:
    for pv in C.pkgs[n]['f'].get('PROVIDES', []): prov.add(re.split(r'[<>=]', pv)[0])
sync = {}
for db in Path('/var/lib/pacman/sync').glob('*.db'):
    with tarfile.open(db) as t:
        for m in t.getmembers():
            if m.name.endswith('/desc'):
                f, key = {}, None
                for line in t.extractfile(m).read().decode().splitlines():
                    if line.startswith('%') and line.endswith('%'): key = line.strip('%'); f[key] = []
                    elif line and key: f[key].append(line)
                sync[f['FILENAME'][0]] = (db.name, f)
for p in sorted(Path('/var/cache/pacman/pkg').glob('*.pkg.tar.zst')):
    if p.name not in sync: continue
    repo, f = sync[p.name]; n = f['NAME'][0]
    if n in base: continue
    deps = [re.split(r'[<>=]', d)[0] for d in f.get('DEPENDS', [])]
    if not all(d in prov for d in deps): continue
    ok = hashlib.sha256(p.read_bytes()).hexdigest() == f['SHA256SUM'][0]
    print(f"{n:<28} {f['VERSION'][0]:<22} {p.stat().st_size:>9} B  repo={repo:<26} sha256 vs sync db: {'MATCH' if ok else 'MISMATCH'}  deps={deps}")
