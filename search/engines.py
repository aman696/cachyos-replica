"""Search engine plug-ins.

Each engine is a folder search/engines/<name>/ with:
  engine.toml   name, description, kind ("web" | "onion"), network ("service" | "warp" | "tor"), search_url with {q},
                optional home_url, max_results, skip_labels, mark_labels, enabled, filtered (does the engine itself filter abuse content),
                session_cookies (keep this engine's own cookies for one run, e.g. session-bound result links)
  parse.py      def parse(page_text, cfg) -> list of {title, url, snippet[, label]}
                optional def prepare(fetch, cfg) -> dict of extra query parameters (e.g. Ahmia's one-time form token)

Adding a new engine = adding a folder; nothing else changes. The scout calls Engine.search(fetch, query); results are
validated here (http/https URLs only, length caps, known labels) whatever the plug-in returns.
"""
import importlib.util, re, tomllib
from pathlib import Path
from urllib.parse import quote_plus, urlencode, urlsplit

KEYS = {'name', 'description', 'kind', 'network', 'search_url', 'home_url', 'max_results', 'skip_labels', 'mark_labels', 'enabled', 'filtered', 'session_cookies'}
KINDS = {'web', 'onion'}
NETWORKS = {'service', 'warp', 'tor'}
LABELS = {'', 'verified', 'warning', 'unverified', 'risky'}
NAME_RE = re.compile(r'[a-z][a-z0-9_-]{0,23}')


class EngineError(Exception): pass


class Engine:
    def __init__(self, folder):
        folder = Path(folder)
        try: cfg = tomllib.loads((folder / 'engine.toml').read_text())
        except (OSError, tomllib.TOMLDecodeError) as e: raise EngineError(f'{folder.name}: engine.toml: {e}')
        extra = set(cfg) - KEYS
        if extra: raise EngineError(f'{folder.name}: unknown key(s) {sorted(extra)}')
        if not NAME_RE.fullmatch(str(cfg.get('name', ''))) or cfg['name'] != folder.name: raise EngineError(f'{folder.name}: name must match the folder')
        if cfg.get('kind') not in KINDS: raise EngineError(f'{folder.name}: kind must be web or onion')
        if cfg.get('network') not in NETWORKS: raise EngineError(f'{folder.name}: network must be service, warp or tor')
        u = str(cfg.get('search_url', ''))
        if '{q}' not in u or urlsplit(u.replace('{q}', 'x')).scheme not in ('http', 'https'): raise EngineError(f'{folder.name}: search_url needs http(s) and {{q}}')
        cfg.setdefault('max_results', 10); cfg.setdefault('skip_labels', []); cfg.setdefault('mark_labels', []); cfg.setdefault('enabled', True); cfg.setdefault('filtered', False); cfg.setdefault('session_cookies', False)
        if not isinstance(cfg['session_cookies'], bool): raise EngineError(f'{folder.name}: session_cookies must be true or false')
        if not isinstance(cfg['filtered'], bool): raise EngineError(f'{folder.name}: filtered must be true or false')
        for k in ('skip_labels', 'mark_labels'):
            if not set(cfg[k]) <= LABELS: raise EngineError(f'{folder.name}: {k} must use labels {sorted(LABELS - {""})}')
        if not isinstance(cfg['max_results'], int) or not 1 <= cfg['max_results'] <= 50: raise EngineError(f'{folder.name}: max_results 1..50')
        spec = importlib.util.spec_from_file_location(f'engine_{cfg["name"]}', folder / 'parse.py')
        mod = importlib.util.module_from_spec(spec)
        try: spec.loader.exec_module(mod)
        except Exception as e: raise EngineError(f'{folder.name}: parse.py: {e.__class__.__name__}: {e}')
        if not callable(getattr(mod, 'parse', None)): raise EngineError(f'{folder.name}: parse.py has no parse()')
        self.name, self.cfg, self.mod, self.kind = cfg['name'], cfg, mod, cfg['kind']

    def usable(self, network):
        """network = the scout's mode: 'warp' or 'tor'. Services are reachable in both; tor engines only in tor mode."""
        n = self.cfg['network']
        return self.cfg['enabled'] and (n == 'service' or n == network or (n == 'warp' and network == 'tor'))

    def search(self, fetch, query):
        extra = {}
        if callable(getattr(self.mod, 'prepare', None)): extra = dict(self.mod.prepare(fetch, self.cfg) or {})
        url = self.cfg['search_url'].replace('{q}', quote_plus(query))
        if extra: url += ('&' if '?' in url else '?') + urlencode(extra)
        raw = self.mod.parse(fetch(url), self.cfg) or []
        out, seen = [], set()
        for r in raw:
            if not isinstance(r, dict): continue
            u = str(r.get('url', '')).strip()
            sp = urlsplit(u)
            if sp.scheme not in ('http', 'https') or not sp.hostname or len(u) > 2000 or u in seen: continue
            label = str(r.get('label', '') or '')
            if label not in LABELS: label = 'unverified'
            if label in self.cfg['skip_labels']: continue
            seen.add(u)
            out.append({'engine': self.name, 'kind': self.kind, 'url': u, 'title': ' '.join(str(r.get('title', '')).split())[:300],
                        'snippet': ' '.join(str(r.get('snippet', '')).split())[:1000], 'label': label,
                        'marked': label in self.cfg['mark_labels']})
            if len(out) >= self.cfg['max_results']: break
        return out


def load(folder):
    engines, errors = {}, {}
    for d in sorted(Path(folder).iterdir()):
        if d.is_dir() and (d / 'engine.toml').exists():
            try: e = Engine(d); engines[e.name] = e
            except EngineError as x: errors[d.name] = str(x)
    return engines, errors
