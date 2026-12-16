"""Dependency closure of installed packages, from pacman's local db only. Usage: closure.py PKG..."""
import re, sys
from pathlib import Path
DB = Path('/var/lib/pacman/local')
def fields(p):
    out, key = {}, None
    for line in (p / 'desc').read_text().splitlines():
        if line.startswith('%') and line.endswith('%'): key = line.strip('%'); out[key] = []
        elif line and key: out[key].append(line)
    return out
pkgs, provides = {}, {}
for d in DB.iterdir():
    if not (d / 'desc').exists(): continue
    f = fields(d); n = f['NAME'][0]; pkgs[n] = dict(dir=d, f=f)
    provides.setdefault(n, n)
    for pv in f.get('PROVIDES', []): provides.setdefault(re.split(r'[<>=]', pv)[0], n)
def closure(roots):
    seen, todo, missing = set(), list(roots), set()
    while todo:
        x = todo.pop(); n = provides.get(re.split(r'[<>=]', x)[0])
        if n is None: missing.add(x); continue
        if n in seen: continue
        seen.add(n); todo += pkgs[n]['f'].get('DEPENDS', [])
    return seen, missing
if __name__ == '__main__':
    s, m = closure(sys.argv[1:])
    size = sum(int(pkgs[n]['f'].get('SIZE', ['0'])[0]) for n in s)
    for n in sorted(s): print(n, pkgs[n]['f']['VERSION'][0], pkgs[n]['f'].get('SIZE', ['0'])[0])
    print(f'# {len(s)} packages, {size/2**20:.0f} MiB installed; unresolved: {sorted(m)}', file=sys.stderr)
