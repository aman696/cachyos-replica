"""Host-side gate for a scout's export. Everything from the scout VM is untrusted.

Checks: only the expected files; size caps; strict schema per record; text only (no control characters, no long base64
runs, no binary/program signatures, no private keys or common API-token shapes); URLs http(s) only; every note marked
verified; report citations must name existing notes. Bad records are removed and listed, not silently fixed.
Writes gate.json (machine) and gate.md (for Aman's review) next to the export; the clean dossier goes to clean/.
"""
import hashlib, json, re, shutil, sys
from collections import Counter
from pathlib import Path
from urllib.parse import urlsplit

FILES = {'dossier.jsonl': 5 * 2**20, 'searches.jsonl': 10 * 2**20, 'pages.jsonl': 5 * 2**20, 'report.md': 512 * 2**10,
         'run.json': 2**20, 'transcript.jsonl': 40 * 2**20}
CTRL = re.compile(r'[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]')
B64 = re.compile(r'[A-Za-z0-9+/=_-]{200,}')
MAGIC = re.compile(r'\x7fELF|This program cannot be run in DOS mode|^#!\s*/|PK\x03\x04|%PDF-')
SECRETS = [('private key', re.compile(r'-----BEGIN [A-Z ]*PRIVATE KEY-----')), ('AWS key', re.compile(r'\bAKIA[0-9A-Z]{16}\b')),
           ('GitHub token', re.compile(r'\bgh[pousr]_[A-Za-z0-9]{36,}\b')), ('Slack token', re.compile(r'\bxox[abprs]-[A-Za-z0-9-]{10,}')),
           ('API key (sk-)', re.compile(r'\bsk-[A-Za-z0-9_-]{20,}')), ('Google API key', re.compile(r'\bAIza[0-9A-Za-z_-]{35}\b'))]
NOTE_KEYS = {'id': int, 'claim': str, 'quote': str, 'url': str, 'title': str, 'page_sha256': str, 'fetched': str, 'kind': str,
             'label': str, 'net': str, 'round': int, 'verified': bool}
# The content stop-list is enforced here too: the scout VM is untrusted, so its own filter is not enough.
sys.path.insert(0, str(Path(__file__).resolve().parent))
from scout import blocked          # noqa: E402  (host copies of scout.py and blocklist.txt, not the VM's)
CAPS = {'claim': 2000, 'quote': 4000, 'url': 2000, 'title': 300}


def text_problem(s):
    if CTRL.search(s): return 'control characters'
    if B64.search(s): return 'long encoded blob'
    if MAGIC.search(s): return 'binary or program signature'
    for name, rx in SECRETS:
        if rx.search(s): return f'looks like a secret ({name})'
    return None


def check_note(n):
    if not isinstance(n, dict) or set(n) != set(NOTE_KEYS): return 'wrong fields'
    for k, t in NOTE_KEYS.items():
        if not isinstance(n[k], t) or (t is int and isinstance(n[k], bool)): return f'{k}: wrong type'
    for k, cap in CAPS.items():
        if len(n[k]) > cap: return f'{k}: too long'
    sp = urlsplit(n['url'])
    if sp.scheme not in ('http', 'https') or not sp.hostname: return 'url: not http(s)'
    if not re.fullmatch(r'[0-9a-f]{64}', n['page_sha256']): return 'page_sha256: bad'
    if n['kind'] not in ('web', 'onion') or n['net'] not in ('warp', 'tor', 'internet'): return 'kind/net: bad'
    if n['verified'] is not True: return 'quote not verified against the page'
    cat = blocked(' '.join((n['claim'], n['quote'], n['title'], n['url'])))
    if cat: return f'block-list ({cat})'
    for k in ('claim', 'quote', 'title', 'url'):
        p = text_problem(n[k])
        if p: return f'{k}: {p}'
    return None


def gate(raw, out=None):
    raw = Path(raw); out = Path(out or raw.parent / 'clean')
    res = dict(ok=True, refused=[], files={}, unexpected=[])
    for f in sorted(raw.iterdir()) if raw.exists() else []:
        if f.name not in FILES: res['unexpected'].append(f.name)
    for name, cap in FILES.items():
        p = raw / name
        if not p.exists(): res['files'][name] = 'missing'; continue
        if p.is_symlink() or not p.is_file(): res['files'][name] = 'not a regular file'; res['ok'] = False; continue
        if p.stat().st_size > cap: res['files'][name] = f'over {cap} bytes'; res['ok'] = False; continue
        res['files'][name] = p.stat().st_size
    if res['unexpected']: res['ok'] = False
    notes = []
    if isinstance(res['files'].get('dossier.jsonl'), int):
        for i, line in enumerate((raw / 'dossier.jsonl').read_text('utf-8', 'replace').splitlines(), 1):
            try: n = json.loads(line)
            except ValueError: res['refused'].append(dict(file='dossier.jsonl', line=i, why='not JSON')); continue
            why = check_note(n)
            if why: res['refused'].append(dict(file='dossier.jsonl', line=i, why=why, url=str(n.get('url', ''))[:200] if isinstance(n, dict) else ''))
            else: notes.append(n)
    ids = {f'n{n["id"]}' for n in notes}
    report = ''
    if isinstance(res['files'].get('report.md'), int):
        report = (raw / 'report.md').read_text('utf-8', 'replace')
        p = text_problem(report) or (f'block-list ({blocked(report)})' if blocked(report) else None)
        if p: res['refused'].append(dict(file='report.md', why=p)); report = ''
        else: report = re.sub(r'\[(n\d+)\]', lambda m: m.group(0) if m.group(1) in ids else '[removed]', report)
    run = {}
    if isinstance(res['files'].get('run.json'), int):
        try: run = json.loads((raw / 'run.json').read_text())
        except ValueError: res['refused'].append(dict(file='run.json', why='not JSON'))
    sites = Counter(urlsplit(n['url']).hostname for n in notes)
    res.update(notes=len(notes), refused_notes=sum(1 for r in res['refused'] if r['file'] == 'dossier.jsonl'),
               kinds=dict(Counter(n['kind'] for n in notes)), labels=dict(Counter(n['label'] or 'none' for n in notes)),
               sites=dict(sites.most_common()), run={k: run.get(k) for k in ('status', 'profile', 'network', 'rounds', 'used_queries',
               'pages', 'notes', 'rejected_quotes', 'unsupported_notes', 'mbytes', 'model_calls', 'tokens', 'seconds', 'engines', 'engine_errors', 'blocked_hosts')})
    if out.exists(): shutil.rmtree(out)
    out.mkdir(parents=True)
    with open(out / 'dossier.jsonl', 'w') as f:
        for n in notes: f.write(json.dumps(n, ensure_ascii=False) + '\n')
    (out / 'report.md').write_text(safe_report(report))
    res['clean_sha256'] = {f.name: hashlib.sha256(f.read_bytes()).hexdigest() for f in sorted(out.iterdir())}
    (out.parent / 'gate.json').write_text(json.dumps(res, indent=1))     # reports sit beside clean/, in the job folder
    (out.parent / 'gate.md').write_text(render(res, notes, report))
    return res


def safe(t):
    """Text from the web, made inert for Markdown viewers: no images, HTML, autolinks or link syntax that could load or
    open anything (a remote image in a previewer would reveal the host's real IP, outside Tor/WARP)."""
    t = str(t).replace('&', '&amp;').replace('<', '&lt;').replace('>', '&gt;')
    return re.sub(r'([!\[\]()`*_|])', r'\\\1', t)


def safe_report(text):
    """Qwen's Markdown report keeps headings, lists and bold; images, HTML and links are made inert."""
    t = str(text).replace('&', '&amp;').replace('<', '&lt;').replace('>', '&gt;')
    t = t.replace('![', '!\\[')
    t = re.sub(r'\]\(', '\\](', t)                     # [text](url) no longer forms a link
    t = re.sub(r'^\s*\[[^\]]+\]:\s*\S+', lambda m: '\\' + m.group(0).lstrip(), t, flags=re.M)   # reference-style link definitions
    return t


def code(t): return '`' + str(t).replace('`', "'") + '`'


def render(res, notes, report):
    r = res['run']; L = [f'# Gate report — {"OK" if res["ok"] else "PROBLEMS"}', '',
                         '> Web text below is shown as plain text. URLs are not links on purpose: opening one in a normal browser '
                         'goes out from your real IP; open .onion addresses only in Tor Browser.', '']
    L.append(f'- Run: {r.get("status")}, profile {r.get("profile")}, network {r.get("network")}, {r.get("rounds")} round(s), '
             f'queries {r.get("used_queries")}, {r.get("pages")} pages, {r.get("mbytes")} MB, {r.get("seconds")} s, '
             f'{r.get("model_calls")} Qwen calls, tokens {r.get("tokens")}')
    L.append(f'- Notes kept: {res["notes"]} (kinds {res["kinds"]}, labels {res["labels"]}); refused by the gate: {res["refused_notes"]}; '
             f'quotes the scout rejected as not verbatim: {r.get("rejected_quotes")}; '
             f'notes dropped because the quote did not support the claim: {r.get("unsupported_notes")}')
    if r.get('engine_errors') or r.get('blocked_hosts'): L.append(f'- Engine errors: {r.get("engine_errors")}; blocked sites: {r.get("blocked_hosts")}')
    if res['unexpected']: L.append(f'- Unexpected files (refused): {res["unexpected"]}')
    L += ['', '## Sources', ''] + [f'- {code(h)}: {c} note(s)' for h, c in res['sites'].items()]
    if res['refused']: L += ['', '## Refused', ''] + [f'- {x["file"]}{":" + str(x["line"]) if "line" in x else ""}: {x["why"]}' for x in res['refused'][:100]]
    L += ['', '## Notes', ''] + [f'- **n{n["id"]}** ({n["kind"]}{", " + n["label"] if n["label"] else ""}) {safe(n["claim"])}\n  > {safe(n["quote"][:400])}\n  — {code(n["url"])}' for n in notes]
    L += ['', '## Scout report (citations checked)', '', safe_report(report)]
    return '\n'.join(L) + '\n'


if __name__ == '__main__':
    r = gate(sys.argv[1])
    print(json.dumps({k: r[k] for k in ('ok', 'notes', 'refused_notes', 'kinds', 'sites')}, indent=1))
