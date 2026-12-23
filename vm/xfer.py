"""Guest side of the export channel. Usage: xfer.py PORT SESSION REQID KIND BASEDIR SPEC
SPEC is '*' (regular files directly in BASEDIR) or base64 of a JSON list of relative paths (files or directories).
Refuses symlinks, special files, paths leaving BASEDIR and anything over the caps; refusals are reported, not sent."""
import base64, hashlib, json, os, re, stat, sys

MAX_FILE, MAX_TOTAL, MAX_COUNT = 64 * 2**20, 256 * 2**20, 2000
MAX_REFUSED = 500  # the host ends a transfer with more than 512
NAME = re.compile(r'[A-Za-z0-9._+@-]+(/[A-Za-z0-9._+@-]+)*')

def collect(base, spec):
    ok, refused = [], []
    if spec == '*':
        for n in sorted(os.listdir(base)):
            st = os.lstat(os.path.join(base, n))
            (ok if stat.S_ISREG(st.st_mode) else refused).append(n if stat.S_ISREG(st.st_mode) else (n, 'not a regular file'))
        return ok, refused
    try: paths = json.loads(base64.b64decode(spec, validate=True))
    except Exception: return [], [('?', 'bad path list')]
    if not isinstance(paths, list): return [], [('?', 'bad path list')]
    todo = []
    for p in paths:
        if not isinstance(p, str): refused.append(('?', 'not a string')); continue
        rel = os.path.normpath(p.lstrip('/')) if not p.startswith('/workspace/') else os.path.normpath(p[len('/workspace/'):])
        if rel.startswith('..') or rel == '.' or not NAME.fullmatch(rel): refused.append((p[:200], 'path outside the workspace or unsafe name')); continue
        todo.append(rel)
    while todo:
        rel = todo.pop(0); full = os.path.join(base, rel)
        parts = rel.split('/')
        if any(os.path.islink(os.path.join(base, *parts[:i + 1])) for i in range(len(parts))): refused.append((rel, 'symlink')); continue
        try: st = os.lstat(full)
        except OSError: refused.append((rel, 'missing')); continue
        if stat.S_ISDIR(st.st_mode):
            for n in sorted(os.listdir(full)):
                r2 = rel + '/' + n
                (todo.append(r2) if NAME.fullmatch(r2) else refused.append((r2[:200], 'unsafe name')))
        elif stat.S_ISREG(st.st_mode): ok.append(rel)
        else: refused.append((rel, 'not a regular file'))
    return ok, refused

def main():
    port, session, reqid, kind, base, spec = sys.argv[1:7]
    ok, refused = collect(base, spec)
    out = open(port, 'wb', buffering=0)
    w = lambda s: out.write(s if isinstance(s, bytes) else s.encode())
    w(f'XFER v1 session={session} id={reqid} kind={kind}\n')
    total = sent = 0
    for rel in ok:
        if sent >= MAX_COUNT: refused.append((rel, 'too many files')); continue
        full = os.path.join(base, rel)
        fd = os.open(full, os.O_RDONLY | os.O_NOFOLLOW)
        with os.fdopen(fd, 'rb') as f: data = f.read(MAX_FILE + 1)
        if len(data) > MAX_FILE: refused.append((rel, f'over {MAX_FILE} bytes')); continue
        if total + len(data) > MAX_TOTAL: refused.append((rel, 'export total over cap')); continue
        total += len(data); sent += 1
        w(f'FILE {rel} {len(data)} {hashlib.sha256(data).hexdigest()}\n')
        b = base64.b64encode(data)
        for i in range(0, len(b), 76): w(b[i:i + 76] + b'\n')
        w('ENDFILE\n')
    if len(refused) > MAX_REFUSED: refused[MAX_REFUSED:] = [(f'({len(refused) - MAX_REFUSED} more)', 'not listed')]
    for rel, why in refused:
        w(f'REFUSED {base64.b64encode(rel.encode()).decode()} {why.replace(" ", "_")}\n')
    w(f'END {sent} {len(refused)}\n')
    out.close()

if __name__ == '__main__':
    main()
