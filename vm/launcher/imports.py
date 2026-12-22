"""Imports: host files the user names are checked and staged for the next start. Links, special files and credentials are refused."""
import hashlib, os, re, stat
from pathlib import Path

from .files import atomic_write, human
from .settings import FILE_NAME

IMPORT_MAX_FILE, IMPORT_MAX_TOTAL, IMPORT_MAX_COUNT = 64 * 2**20, 128 * 2**20, 2000
SENSITIVE = [re.compile(p, re.I) for p in (r'/\.ssh(/|$)', r'/\.gnupg(/|$)', r'/\.pi/agent/auth\.json$', r'/\.config/gh(/|$)', r'/\.aws(/|$)',
             r'/\.netrc$', r'/\.git-credentials$', r'/\.mozilla(/|$)', r'/\.zen(/|$)', r'/\.local/share/keyrings(/|$)', r'/\.password-store(/|$)',
             r'/\.claude(/|$)', r'/\.codex(/|$)', r'/\.docker/config\.json$', r'/\.kube(/|$)', r'(^|/)\.env(\..*)?$', r'\.(pem|key|p12|pfx|kdbx)$',
             r'(^|/)id_(rsa|ed25519|ecdsa|dsa)(\.pub)?$', r'^/etc/(shadow|gshadow|sudoers)', r'^/(proc|sys|dev|run)(/|$)')]

def sensitive(path):
    s = str(path)
    hit = next((p.pattern for p in SENSITIVE if p.search(s)), None)
    if hit: return hit
    try:
        rs = os.path.realpath(s)
        if rs != s:
            return next((p.pattern for p in SENSITIVE if p.search(rs)), None)
    except OSError:
        pass
    return None

def _safe_rel(rel):
    if not rel or rel.startswith('/') or '\\' in rel: return False
    parts = rel.split('/')
    return all(part not in ('', '.', '..') for part in parts) and bool(FILE_NAME.fullmatch(rel))

def plan_import(paths):
    """Expand explicitly named files/directories into (src, rel) pairs. Symlinks, special files and credential-like paths are refused."""
    plan, refused, total, seen_rel = [], [], 0, set()
    for raw in paths:
        p = Path(os.path.expanduser(raw)).absolute()
        try: st = os.lstat(p)
        except OSError: refused.append((raw, 'does not exist')); continue
        if stat.S_ISLNK(st.st_mode): refused.append((raw, 'is a symlink: name the real file')); continue
        if p.name in ('.', '..'): refused.append((raw, 'unsafe path segment')); continue
        if (why := sensitive(p)): refused.append((raw, f'looks like credentials or system state ({why})')); continue
        if stat.S_ISREG(st.st_mode): items = [(p, p.name)]
        elif stat.S_ISDIR(st.st_mode):
            items = []
            for root, dirs, files in os.walk(p):
                for dn in list(dirs):
                    q = Path(root) / dn
                    if os.path.islink(q) or sensitive(q): refused.append((str(q), 'symlink or sensitive directory')); dirs.remove(dn)
                for fn in sorted(files):
                    q = Path(root) / fn; qs = os.lstat(q)
                    if not stat.S_ISREG(qs.st_mode): refused.append((str(q), 'not a regular file')); continue
                    if (why := sensitive(q)): refused.append((str(q), f'looks like credentials ({why})')); continue
                    items.append((q, p.name + '/' + str(q.relative_to(p))))
        else: refused.append((raw, 'not a regular file or directory')); continue
        for src, rel in items:
            if not _safe_rel(rel): refused.append((str(src), 'file name has unsafe characters')); continue
            sz = os.lstat(src).st_size
            if sz > IMPORT_MAX_FILE: refused.append((str(src), f'over {human(IMPORT_MAX_FILE)}')); continue
            if total + sz > IMPORT_MAX_TOTAL or len(plan) >= IMPORT_MAX_COUNT: refused.append((str(src), 'import total over cap')); continue
            if rel in seen_rel: refused.append((str(src), f'duplicate name {rel}')); continue
            plan.append((src, rel)); seen_rel.add(rel); total += sz
    return plan, refused, total

def stage_import(sdir, paths, to):
    plan, refused, total = plan_import(paths)
    pend = sdir / 'imports' / 'pending'
    (pend / 'files').mkdir(parents=True, exist_ok=True)
    mf = pend / 'manifest.tsv'
    rows = [l.split('\t') for l in mf.read_text().splitlines() if l.strip()] if mf.exists() else []
    have = {r[1] for r in rows}
    cur_bytes = sum((pend / 'files' / r[1]).stat().st_size for r in rows if (pend / 'files' / r[1]).is_file())
    cur_count = len(rows)
    staged = []
    for src, rel in plan:
        rel = (to.rstrip('/')[len('/workspace'):].lstrip('/') + '/' + rel).lstrip('/') if to != '/workspace' else rel
        if not _safe_rel(rel): refused.append((str(src), 'unsafe destination path')); continue
        if rel in have: refused.append((str(src), f'already staged as {rel}')); continue
        if cur_count >= IMPORT_MAX_COUNT: refused.append((str(src), 'staged file count over cap')); continue
        if sensitive(src): refused.append((str(src), 'looks like credentials')); continue
        fd = os.open(src, os.O_RDONLY | os.O_NOFOLLOW | getattr(os, 'O_NONBLOCK', 0))
        with os.fdopen(fd, 'rb') as f:
            if not stat.S_ISREG(os.fstat(f.fileno()).st_mode):
                refused.append((str(src), 'not a regular file')); continue
            data = f.read(IMPORT_MAX_FILE + 1)
        if len(data) > IMPORT_MAX_FILE: refused.append((str(src), 'grew past the cap')); continue
        if cur_bytes + len(data) > IMPORT_MAX_TOTAL: refused.append((str(src), 'cumulative staged total over cap')); continue
        dest = pend / 'files' / rel; dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_bytes(data); h = hashlib.sha256(data).hexdigest()
        rows.append([h, rel]); have.add(rel); cur_bytes += len(data); cur_count += 1
        staged.append((str(src), rel, len(data), h))
    atomic_write(mf, ''.join(f'{h}\t{r}\n' for h, r in rows))
    return staged, refused
