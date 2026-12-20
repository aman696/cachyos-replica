"""Phase 1 host orchestrator for a disposable sibling js-fetch VM (no nested KVM, no downloads).

See docs/research/js-fetch-plan.md. The host owns creation, network mode matching (never mixed),
memory pre-flight guard, concurrency lock (max 1), wall timeout (35s), hidden-node prompt-injection
stripping, payload cap (<= 1 MiB), and SHA-256 snapshot verification.
"""
import hashlib, html as _html, ipaddress, json, re, threading
from pathlib import Path
from urllib.parse import urlsplit

MIN_MEM_AVAILABLE = int(1.5 * 2**30)
MAX_BYTES = 1 * 2**20
WALL_TIMEOUT_S = 35
PROFILE_CAPS = {'plain': 0, 'short': 2, 'deep': 8}
RESPONSE_KEYS = {'ok', 'final_url', 'title', 'text', 'links', 'sha256', 'truncated', 'error'}

HIDDEN_TAG_RE = re.compile(
    r'<(script|style|noscript|template)\b[^>]*>.*?</\1>',
    re.I | re.S,
)
COMMENT_RE = re.compile(r'<!--.*?-->', re.S)
HIDDEN_NODE_RE = re.compile(
    r'<([a-z][a-z0-9]*)\b([^>]*(?:'
    r'display\s*:\s*none|'
    r'visibility\s*:\s*hidden|'
    r'opacity\s*:\s*0(?:\.0+)?\b|'
    r'font-size\s*:\s*0(?:px|em|rem|%)?\b|'
    r'aria-hidden\s*=\s*["\']true["\']'
    r')[^>]*)>.*?</\1>',
    re.I | re.S,
)
TAG_RE = re.compile(r'<[^>]+>')
JS_SHELL_RE = re.compile(r'(?:id=["\'](?:root|app|__next)["\']|<noscript\b|window\.__INITIAL_STATE__)', re.I)


class JSFetchError(Exception):
    pass


def mem_available_bytes():
    try:
        m = re.search(r'MemAvailable:\s+(\d+)\s+kB', Path('/proc/meminfo').read_text())
        return int(m.group(1)) * 1024 if m else 0
    except OSError:
        return 0


def check_url(url, network='tor'):
    """Allow only public http(s) or v3 .onion URLs via netproxy.check_target(). Rejects file://, CGNAT, trailing dots, short IPv4, userinfo, non-80/443."""
    import sys
    here = str(Path(__file__).resolve().parent)
    if here not in sys.path:
        sys.path.insert(0, here)
    import netproxy as NP
    sp = urlsplit(str(url))
    if sp.scheme not in ('http', 'https') or not sp.hostname:
        raise JSFetchError(f'bad URL scheme: {sp.scheme!r}')
    if sp.username is not None or sp.password is not None:
        raise JSFetchError('userinfo in URL refused')
    raw_host = sp.hostname.lower().strip('[]')
    host = raw_host.rstrip('.')
    if not host or host == 'localhost' or host.endswith(('.local', '.cachy')):
        raise JSFetchError(f'blocked host: {raw_host}')
    # Reject decimal/octal/short IPv4 literals (e.g. 127.1, 2130706433) before calling check_target.
    if re.fullmatch(r'(?:\d+\.){0,3}\d+|0x[0-9a-f]+', host):
        try:
            ip = ipaddress.ip_address(host)
            if not ip.is_global:
                raise JSFetchError(f'blocked non-public IP: {host}')
        except ValueError:
            raise JSFetchError(f'blocked ambiguous numeric host: {host}')
    port = sp.port if sp.port is not None else (443 if sp.scheme == 'https' else 80)
    try:
        NP.check_target(host, port, tor=(network == 'tor'))
    except Exception as e:
        raise JSFetchError(f'blocked target {host}:{port}: {e}')
    return sp.geturl()


def looks_like_js_shell(raw_html, visible_len, min_text=200):
    if visible_len >= min_text:
        return False
    low = (raw_html or '')[:50000]
    return '<script' in low.lower() and bool(JS_SHELL_RE.search(low))


def strip_hidden_html(raw_html):
    """Remove scripts, styles, comments, and CSS/ARIA-hidden elements before text extraction."""
    s = str(raw_html or '')
    s = COMMENT_RE.sub(' ', s)
    s = HIDDEN_TAG_RE.sub(' ', s)
    # Iterate to handle nested hidden nodes cleanly (bounded passes).
    for _ in range(5):
        s2 = HIDDEN_NODE_RE.sub(' ', s)
        if s2 == s:
            break
        s = s2
    s = TAG_RE.sub(' ', s)
    s = _html.unescape(s)
    return ' '.join(s.split())


def build_manifest(run_id, n, base, network, disks=None):
    """Build hardened sibling js-fetch VM manifest (no model, no services, no nested KVM)."""
    if network not in ('tor', 'internet'):
        raise JSFetchError(f'invalid network mode: {network!r}')
    if not re.fullmatch(r'[a-z0-9][a-z0-9-]{0,12}', str(run_id)):
        raise JSFetchError('bad run_id')
    name = f'jsfetch-{run_id}-{int(n)}'[:24]
    disk_line = f'disks = {json.dumps(list(disks))}\n' if disks else ''
    return (
        f'name = "{name}"\n'
        f'base = "{base}"\n'
        f'{disk_line}'
        f'model = false\n'
        f'services = []\n'
        f'cpus = 1\n'
        f'memory = "1024M"\n'
        f'storage = "512M"\n'
        f'network = "{network}"\n'
    )


def validate_response(raw_bytes):
    """Validate framed JSON response exported from the disposable js-fetch VM."""
    if not isinstance(raw_bytes, (bytes, bytearray)):
        raise JSFetchError('response must be bytes')
    if len(raw_bytes) > MAX_BYTES + 65536:
        raise JSFetchError('response exceeds size cap')
    try:
        data = json.loads(raw_bytes.decode('utf-8'))
    except Exception as e:
        raise JSFetchError(f'response is not valid UTF-8 JSON: {e}')
    if not isinstance(data, dict) or set(data) != RESPONSE_KEYS:
        raise JSFetchError('response schema mismatch')
    if not isinstance(data['ok'], bool):
        raise JSFetchError('ok must be bool')
    if data['ok']:
        if not isinstance(data['text'], str) or len(data['text'].encode('utf-8')) > MAX_BYTES:
            raise JSFetchError('text missing or exceeds 1 MiB cap')
        got_sha = hashlib.sha256(data['text'].encode('utf-8')).hexdigest()
        if data['sha256'] != got_sha:
            raise JSFetchError('sha256 mismatch on exported text')
        check_url(data['final_url'])
        if not isinstance(data['links'], list) or len(data['links']) > 200:
            raise JSFetchError('links invalid or exceeds cap')
        for lnk in data['links']:
            if not isinstance(lnk, dict) or not isinstance(lnk.get('url'), str):
                raise JSFetchError('bad link entry')
            check_url(lnk['url'])
    return data


def mock_guest_render(req):
    """Deterministic mock guest responder for Phase 1 unit tests (no VM, no browser binary)."""
    html = req.get('_mock_html', '<div id="root"><p>Rendered SPA content.</p></div>')
    text = strip_hidden_html(html)
    if len(text.encode('utf-8')) > MAX_BYTES:
        text = text.encode('utf-8')[:MAX_BYTES].decode('utf-8', 'ignore')
        truncated = True
    else:
        truncated = False
    out = {
        'ok': True,
        'final_url': req['url'],
        'title': req.get('_mock_title', 'Mock Page'),
        'text': text,
        'links': req.get('_mock_links', []),
        'sha256': hashlib.sha256(text.encode('utf-8')).hexdigest(),
        'truncated': truncated,
        'error': None,
    }
    return json.dumps(out).encode('utf-8')


class JSFetchOrchestrator:
    """Enforces RAM guard, render cap, single concurrency, manifest hardening, and validation."""

    def __init__(self, run_id, network='tor', profile='short', base='base-jsfetch-mock',
                 disks=None, runner=None, mem_fn=mem_available_bytes):
        if network not in ('tor', 'internet'):
            raise JSFetchError(f'invalid network mode: {network!r}')
        self.run_id = run_id
        self.network = network
        self.profile = profile
        self.base = base
        self.disks = list(disks) if disks else None
        self.cap = PROFILE_CAPS.get(profile, 0)
        self.used = 0
        self.runner = runner
        self.mem_fn = mem_fn
        self._lock = threading.Lock()

    def render(self, url, mock_html=None):
        safe_url = check_url(url)
        if not self._lock.acquire(blocking=False):
            raise JSFetchError('another js-fetch VM is already running (max 1 concurrent)')
        try:
            if self.used >= self.cap:
                raise JSFetchError(f'js-fetch budget exhausted ({self.used}/{self.cap})')
            if self.mem_fn() < MIN_MEM_AVAILABLE:
                raise JSFetchError('insufficient MemAvailable (< 1.5 GiB)')
            if self.runner is None:
                raise JSFetchError('js-fetch VM runner not configured (Phase 2 Lightpanda image required)')
            self.used += 1
            manifest = build_manifest(self.run_id, self.used, self.base, self.network, disks=self.disks)
            req = {'url': safe_url, 'timeout_s': 25, 'max_bytes': MAX_BYTES, 'wait_ms': 8000}
            if mock_html is not None:
                req['_mock_html'] = mock_html
            raw = self.runner(manifest, req, WALL_TIMEOUT_S)
            return validate_response(raw)
        finally:
            self._lock.release()
