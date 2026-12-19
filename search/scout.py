"""Scout: the research agent with no execution power. Runs inside a throwaway cachy VM (network = "internet" or "tor").

The PROGRAM drives every step; Qwen (through cachy's relay, plain chat, no tools) only answers small JSON questions:
which queries to run, which results to read, what a page says (with exact quotes), what is still missing, and the
final report. Nothing Qwen writes is ever executed. The only actions are the program's own:
  search(kind, query)  -> engine plug-ins (search/engines/*) of that kind usable on this network
  fetch(url)           -> GET through the guest proxy, text types only, size caps, no JavaScript, no cookies
  note(claim, quote)   -> kept only if the quote occurs verbatim in the fetched page text
Outputs in OUT (exported by the host, then checked by gate.py): dossier.jsonl, searches.jsonl, pages.jsonl, report.md, run.json

Usage (in the guest): python3 scout.py JOB.json OUTDIR
"""
import hashlib, http.cookiejar, json, os, re, sqlite3, ssl, sys, time, urllib.error, urllib.request
from pathlib import Path
from urllib.parse import urlsplit

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import engines as E          # noqa: E402
import minidom               # noqa: E402

MODEL = 'qwen4-35b-a3b-ud-iq3_xxs'
RELAY = os.environ.get('SCOUT_RELAY', 'http://127.0.0.1:8095/v1/chat/completions')
UA = 'Mozilla/5.0 (Windows NT 10.0; rv:128.0) Gecko/20100101 Firefox/128.0'     # Tor Browser's generic UA family
TEXT_TYPES = ('text/html', 'application/xhtml+xml', 'text/plain', 'application/json')
PROFILES = {
    'plain': dict(rounds=1, queries={'web': 1, 'onion': 0}, pages=2, mbytes=20, minutes=15),
    'short': dict(rounds=1, queries={'web': 1, 'onion': 1}, pages=4, mbytes=50, minutes=25),
    'deep':  dict(rounds=4, queries={'web': 12, 'onion': 8}, pages=60, mbytes=200, minutes=45),
}
CA_FILES = ('/etc/ssl/certs/ca-certificates.crt', '/etc/ca-certificates/extracted/tls-ca-bundle.pem', '/etc/ssl/cert.pem')
FALLBACKS = 3               # extra results tried per kind and round when pages fail
MIN_TEXT = 200              # a page with less readable text than this counts as a failed fetch
PAGE_CHARS = 12000           # page text shown to Qwen per summary call
PAGE_CAP = 2 * 2**20         # bytes downloaded per page
# Fixed, not configurable: pages or queries matching child-abuse indicators are dropped unread and the site blocked.
ABUSE = re.compile(r'\b(child\s*porn\w*|c\.?p\.?\s*links?|pthc|jail\s*bait|preteen\s*(sex|nude|porn)|under\s*age\s*(sex|nude|porn)|'
                   r'lolita\s*(sex|nude|porn|bbs)|toddler\s*(sex|porn)|kid(s|die)?\s*porn|csam\s*(links?|shop|market|videos?))\b', re.I)


class BudgetSpent(Exception): pass


def load_blocklist(path):
    """Aman's own patterns (blocklist.txt): one regex per line, optional [category] prefix. Invalid lines stop the run."""
    rules = []
    p = Path(path)
    if not p.exists(): return rules
    for n, line in enumerate(p.read_text().splitlines(), 1):
        line = line.strip()
        if not line or line.startswith('#'): continue
        cat = 'custom'
        m = re.match(r'\[([a-z0-9_-]{1,32})\]\s*(.+)', line)
        if m: cat, line = m.group(1), m.group(2)
        try: rules.append((cat, re.compile(line, re.I)))
        except re.error as e: raise ValueError(f'{p.name} line {n}: not a valid regular expression ({e})')
    return rules


BLOCKLIST = load_blocklist(HERE / 'blocklist.txt')


def blocked(text):
    """The category that blocks this text, or None. The fixed child-abuse list always applies first."""
    if ABUSE.search(text): return 'child-abuse'
    for cat, rx in BLOCKLIST:
        if rx.search(text): return cat
    return None


class NoDowngrade(urllib.request.HTTPRedirectHandler):
    """Follow redirects, but never from https to plain http on the clear web (an exit relay could rewrite it)."""
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        old, new = urlsplit(req.full_url), urlsplit(newurl)
        if old.scheme == 'https' and new.scheme == 'http' and not (new.hostname or '').endswith('.onion'):
            raise urllib.error.HTTPError(newurl, code, 'redirect from https to http refused', headers, fp)
        return super().redirect_request(req, fp, code, msg, headers, newurl)


STOP = {'which', 'what', 'that', 'this', 'with', 'from', 'they', 'them', 'have', 'does', 'other', 'someone', 'check', 'there', 'their', 'about', 'into', 'how', 'can', 'and', 'the', 'reach', 'safely', 'countries', 'readers'}


PUNCT = str.maketrans({'\u2018': "'", '\u2019': "'", '\u201a': "'", '\u201b': "'", '\u2032': "'", '\u00b4': "'", '`': "'",
                       '\u201c': '"', '\u201d': '"', '\u201e': '"', '\u2033': '"', '\u00ab': '"', '\u00bb': '"',
                       '\u2010': '-', '\u2011': '-', '\u2012': '-', '\u2013': '-', '\u2014': '-', '\u2212': '-',
                       '\u00a0': ' ', '\u202f': ' ', '\u2009': ' ', '\u200b': '', '\u00ad': '', '\u2026': '...'})


def norm(s):
    """Text compared for verbatim quotes: case, whitespace and typographic quotes/dashes/spaces do not count."""
    return ' '.join(s.translate(PUNCT).split()).lower()


class Scout:
    PROFILES = PROFILES

    def __init__(self, job, out, chat=None, fetcher=None, engines=None, clock=time.monotonic):
        self.job, self.out, self.clock = job, Path(out), clock
        self.out.mkdir(parents=True, exist_ok=True)
        p = dict(self.PROFILES[job.get('profile', 'short')]); p.update(job.get('budget', {}))
        self.budget = p
        self.network = job.get('network', 'tor')
        self.chat = chat or self._relay_chat
        self.fetch_raw = fetcher or self._http_get
        if engines is None:
            engines, errs = E.load(HERE / 'engines'); self.engine_errors = errs
        else: self.engine_errors = {}
        allow = set(job.get('engines') or engines)
        self.engines = {n: e for n, e in engines.items() if n in allow and e.usable(self.network)}
        # No cookies, except for engines that opt in (session_cookies = true) and only on their own host, for this run only.
        hosts = sorted({urlsplit(e.cfg['search_url'].replace('{q}', 'x')).hostname for e in self.engines.values() if e.cfg.get('session_cookies')})
        self.cookies = http.cookiejar.CookieJar(http.cookiejar.DefaultCookiePolicy(allowed_domains=hosts or ['cookies.invalid']))
        self.t0 = clock(); self.bytes = 0; self.tokens = {'prompt': 0, 'completion': 0}; self.calls = 0
        self.used = {'web': 0, 'onion': 0}; self.pages = {}; self.notes = []; self.searches = []
        self.blocked_hosts = set(); self.events = []; self.rejected_quotes = 0; self.unsupported = 0; self.blocked_counts = {}
        self.db = sqlite3.connect(':memory:')        # local page index (FTS5 when available); vanishes with the VM
        try: self.db.execute('CREATE VIRTUAL TABLE pages USING fts5(url, title, body)'); self.fts = True
        except sqlite3.OperationalError: self.db.execute('CREATE TABLE pages (url, title, body)'); self.fts = False
        self.transcript = open(self.out / 'transcript.jsonl', 'w')

    # ---------------------------------------------------------------- budget and logging
    def check_time(self):
        if self.clock() - self.t0 > self.budget['minutes'] * 60: raise BudgetSpent('time budget')

    def event(self, kind, **kw):
        self.events.append(dict(t=round(self.clock() - self.t0, 1), kind=kind, **kw))

    # ---------------------------------------------------------------- the three actions
    def _http_get(self, url, timeout):
        ca = next((f for f in CA_FILES if os.path.isfile(f) and os.path.getsize(f) > 0), None)
        ctx = ssl.create_default_context(cafile=ca)                              # normal certificate checks, explicit bundle
        opener = urllib.request.build_opener(urllib.request.ProxyHandler(), urllib.request.HTTPSHandler(context=ctx), NoDowngrade(),
                                             urllib.request.HTTPCookieProcessor(self.cookies))
        req = urllib.request.Request(url, headers={'User-Agent': UA, 'Accept-Language': 'en-US,en;q=0.5',
                                                   'Accept': 'text/html,application/xhtml+xml,text/plain;q=0.9,application/json;q=0.8'})
        with opener.open(req, timeout=timeout) as r:
            ctype = (r.headers.get('Content-Type') or '').split(';')[0].strip().lower()
            if ctype and ctype not in TEXT_TYPES: raise ValueError(f'content type {ctype} not allowed (text only)')
            data = r.read(PAGE_CAP + 1)
            if len(data) > PAGE_CAP: data = data[:PAGE_CAP]
            cs = r.headers.get_content_charset() or 'utf-8'
            return data.decode(cs, 'replace'), ctype, len(data), r.geturl()

    def fetch(self, url):
        sp = urlsplit(url)
        if sp.scheme not in ('http', 'https') or not sp.hostname: raise ValueError('only http(s) URLs')
        if sp.hostname in self.blocked_hosts: raise ValueError('site blocked')
        if self.bytes > self.budget['mbytes'] * 2**20: raise BudgetSpent('download budget')
        self.check_time()
        timeout = 90 if (self.network == 'tor') else 30
        got = self.fetch_raw(url, timeout)
        text, ctype, n = got[:3]
        self.last_final = got[3] if len(got) > 3 and got[3] else url     # after redirects (e.g. an engine's click-through link)
        self.bytes += n
        return text

    def search(self, kind, query):
        cat = blocked(query)
        if cat: self.event('query_blocked', category=cat); self.blocked_counts[cat] = self.blocked_counts.get(cat, 0) + 1; return []
        merged, seen = [], set()
        for e in self.engines.values():
            if e.kind != kind: continue
            t = self.clock()
            try: res = e.search(self.fetch, query); err = None
            except BudgetSpent: raise
            except Exception as x: res, err = [], f'{x.__class__.__name__}: {str(x)[:200]}'
            kept = []
            for r in res:
                cat = blocked(r['title'] + ' ' + r['snippet'] + ' ' + r['url'])
                if cat: self.blocked_counts[cat] = self.blocked_counts.get(cat, 0) + 1
                else: kept.append(r)
            res = kept
            self.searches.append(dict(round=self.round, kind=kind, engine=e.name, query=query, n=len(res), error=err,
                                      seconds=round(self.clock() - t, 1), results=res))
            for r in res:
                if r['url'] not in seen: seen.add(r['url']); merged.append(r)
        return merged

    def add_note(self, claim, quote, page):
        q = ' '.join(str(quote).split())
        if len(q) < 12 or norm(q) not in page['norm']:
            self.rejected_quotes += 1; return None
        n = dict(id=len(self.notes) + 1, claim=' '.join(str(claim).split())[:2000], quote=q[:4000], url=page['url'],
                 title=page['title'][:300], page_sha256=page['sha256'], fetched=page['fetched'], kind=page['kind'],
                 label=page['label'], net=self.network, round=self.round, verified=True)
        self.notes.append(n); return n

    # ---------------------------------------------------------------- Qwen
    def _relay_chat(self, messages, max_tokens):
        body = json.dumps({'model': MODEL, 'messages': messages, 'max_tokens': max_tokens, 'temperature': 0.3,
                           'chat_template_kwargs': {'enable_thinking': False}}).encode()
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))      # the relay is local, never proxied
        req = urllib.request.Request(RELAY, data=body, headers={'Content-Type': 'application/json'})
        with opener.open(req, timeout=900) as r: j = json.loads(r.read())
        u = j.get('usage') or {}
        return j['choices'][0]['message'].get('content') or '', u.get('prompt_tokens', 0), u.get('completion_tokens', 0)

    def ask(self, task, prompt, max_tokens=1500):
        """One JSON answer from Qwen. Retries once with the parse error; returns {} if it still fails."""
        sysmsg = ('You are the research scout of a privacy and journalism tool. You cannot browse or run anything yourself; '
                  'a program does that and shows you the results. Answer with ONE JSON object only, no prose, no code fences.')
        msgs = [{'role': 'system', 'content': sysmsg}, {'role': 'user', 'content': prompt}]
        for attempt in (1, 2):
            self.check_time()
            text, pt, ct = self.chat(msgs, max_tokens)
            self.calls += 1; self.tokens['prompt'] += pt; self.tokens['completion'] += ct
            self.transcript.write(json.dumps({'task': task, 'attempt': attempt, 'prompt': prompt[:20000], 'answer': text[:20000]}) + '\n')
            m = re.search(r'\{.*\}', text, re.S)
            try:
                obj = json.loads(m.group(0)) if m else None
                if isinstance(obj, dict): return obj
            except ValueError: pass
            msgs += [{'role': 'assistant', 'content': text[:4000]}, {'role': 'user', 'content': 'That was not one valid JSON object. Reply again with only the JSON object.'}]
        self.event('bad_json', task=task); return {}

    # ---------------------------------------------------------------- steps
    def plan(self, question):
        b = self.budget; left = {k: b['queries'][k] - self.used[k] for k in ('web', 'onion')}
        kinds = [k for k in ('web', 'onion') if left[k] > 0 and any(e.kind == k for e in self.engines.values())]
        if not kinds: return []
        lim = ', '.join(f'{min(left[k], 4)} "{k}" quer{"y" if min(left[k], 4) == 1 else "ies"}' for k in kinds)
        example = json.dumps({'queries': [{'kind': k, 'q': 'short keyword query'} for k in kinds]})
        prompt = (f'Research question:\n{question}\n\nWrite exactly {lim}. "web" queries go to normal web search engines; '
                  f'"onion" queries go to Tor onion-site search engines (Ahmia, VormWeb), which match keywords in page titles, '
                  f'so use 1-3 plain keywords there.\nReturn only: {example}')
        got = self._take_queries(self.ask('plan', prompt, 600).get('queries'), kinds)
        if not got:
            got = self._take_queries(self.ask('plan-retry', prompt + '\nThe "queries" list is required and must not be empty.', 600).get('queries'), kinds)
        if not got:                                         # last resort: keywords from the question, logged
            words = [w for w in re.findall(r'[A-Za-z][A-Za-z0-9-]{3,}', question) if w.lower() not in STOP][:6]
            got = self._take_queries([{'kind': k, 'q': ' '.join(words[:6 if k == 'web' else 2])} for k in kinds], kinds)
            self.event('fallback_queries', queries=got)
        return got

    def _take_queries(self, qs, kinds):
        out = []
        for q in qs or []:
            if not isinstance(q, dict): continue
            k, text = q.get('kind'), ' '.join(str(q.get('q', '')).split())[:200]
            if k in kinds and text and self.used[k] < self.budget['queries'][k] and per_round_ok(out, k):
                self.used[k] += 1; out.append((k, text))
        return out

    def choose(self, question, cands, k):
        room = self.budget['pages'] - len(self.pages)
        if room <= 0 or not cands: return []
        shown = cands[:20]
        lines = '\n'.join(f'[{i}] ({c["kind"]}, {c["engine"]}{", " + c["label"] if c["label"] else ""}) {c["title"]} — {c["url"]}\n    {c["snippet"][:240]}'
                          for i, c in enumerate(shown))
        k = min(room, k)
        r = self.ask('choose', f'Research question:\n{question}\n\nSearch results:\n{lines}\n\nPick up to {k} results most likely to '
                               f'contain solid, specific information. Prefer primary sources. Avoid results marked "warning" unless '
                               f'nothing else fits.\nReturn {{"read": [result numbers]}}')
        ids = [i for i in r.get('read', []) if isinstance(i, int) and 0 <= i < len(shown)]
        if not ids: ids = list(range(min(k, len(shown))))           # fallback: engine order
        return [shown[i] for i in dict.fromkeys(ids)][:k]

    def load(self, cand):
        """Fetch and parse one page (onion https -> http retry). Returns (page, text, doc) or None; logs why it failed."""
        url = cand['url']
        tries = [url]
        sp = urlsplit(url); onion = (sp.hostname or '').endswith('.onion')
        if sp.scheme == 'https' and onion:
            tries.append('http://' + url[len('https://'):])      # many onion sites serve plain http only (Tor already encrypts)
        if sp.scheme == 'http' and not onion and self.network == 'tor':
            # clear-web http over Tor can be read and rewritten by the exit relay: use https; plain http only as a logged fallback
            tries = ['https://' + url[len('http://'):], url]
        raw = None
        for u in tries:
            try:
                got = self.fetch(u)
                fin = urlsplit(self.last_final)
                if self.last_final != u and fin.scheme in ('http', 'https') and fin.hostname:
                    if fin.hostname in self.blocked_hosts: raise ValueError('redirect to a blocked site')
                    self.event('redirected', url=u[:200], to=self.last_final[:200]); u = self.last_final
                raw = got; url = u
                if u.startswith('http://') and not onion and self.network == 'tor': self.event('insecure_http', url=u)
                break
            except BudgetSpent: raise
            except Exception as x: self.event('fetch_failed', url=u, why=f'{x.__class__.__name__}: {str(x)[:200]}')
        if raw is None: return None
        doc = minidom.parse(raw) if '<' in raw[:2000] else None
        title = (doc.find('title').text() if doc and doc.find('title') else cand['title'])[:300]
        text = doc.find('body').text('\n') if doc and doc.find('body') else (doc.text('\n') if doc else raw)
        cat = blocked(title + ' ' + text[:20000])
        if cat:
            self.blocked_counts[cat] = self.blocked_counts.get(cat, 0) + 1
            self.blocked_hosts.add(urlsplit(url).hostname); self.event('page_blocked', host=urlsplit(url).hostname, category=cat); return None
        if len(' '.join(text.split())) < MIN_TEXT:
            self.event('fetch_failed', url=url, why='almost no text (JavaScript-only or error page)'); return None
        sha = hashlib.sha256(raw.encode('utf-8', 'replace')).hexdigest()
        page = dict(url=url, title=title, sha256=sha, fetched=time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime()), kind=cand['kind'],
                    label=cand['label'], engine=cand['engine'], chars=len(text), norm=norm(text))
        self.pages[url] = page
        self.db.execute('INSERT INTO pages VALUES (?, ?, ?)', (url, title, text))
        return page, text, doc

    def read(self, question, cand):
        got = self.load(cand)
        if not got: return False
        page, text, _ = got; url, title = page['url'], page['title']
        r = self.ask('summarize', f'Research question:\n{question}\n\nPage: {title}\nURL: {url}\n---\n{text[:PAGE_CHARS]}\n---\n'
                                  f'Summarise what this page says that is relevant, and give up to 5 notes. Each note is a short claim '
                                  f'plus an EXACT quote copied word for word from the page text above (no paraphrase).\n'
                                  f'Return {{"relevant": true|false, "summary": "...", "notes": [{{"claim": "...", "quote": "..."}}]}}', 2000)
        page['summary'] = ' '.join(str(r.get('summary', '')).split())[:2000]
        cand_notes = []
        for n in (r.get('notes') or [])[:5]:
            if not isinstance(n, dict): continue
            claim, quote = ' '.join(str(n.get('claim', '')).split()), ' '.join(str(n.get('quote', '')).split())
            if len(quote) < 12 or norm(quote) not in page['norm']: self.rejected_quotes += 1      # not verbatim
            elif claim: cand_notes.append((claim, quote))
        ok = self.support(cand_notes) if cand_notes else set()
        for i, (claim, quote) in enumerate(cand_notes):
            if ok is None or i in ok: self.add_note(claim, quote, page)
            else: self.unsupported += 1
        return True

    def support(self, cand_notes):
        """Second opinion: does each (verbatim) quote by itself state its claim? Returns the indices kept, or None to keep all."""
        lines = '\n'.join(f'[{i}] CLAIM: {c}\n    QUOTE: {q}' for i, (c, q) in enumerate(cand_notes))
        r = self.ask('support', f'Check each claim against its quote.\n{lines}\n\nA claim is supported only if the quote by itself '
                                f'states it. Mark it unsupported if the claim adds names, numbers, dates, places or conclusions '
                                f'that are not in the quote, or if the quote is in another language and does not say the same thing.\n'
                                f'Return {{"supported": [claim numbers], "unsupported": [claim numbers]}}', 400)
        sup = r.get('supported')
        if not isinstance(sup, list): self.event('support_check_failed'); return None
        return {i for i in sup if isinstance(i, int) and not isinstance(i, bool)}

    def gaps(self, question):
        notes = '\n'.join(f'[n{n["id"]}] {n["claim"]}' for n in self.notes[-60:]) or '(none yet)'
        left = {k: self.budget['queries'][k] - self.used[k] for k in ('web', 'onion')}
        kinds = [k for k in ('web', 'onion') if left[k] > 0 and any(e.kind == k for e in self.engines.values())]
        if not kinds: return []
        r = self.ask('gaps', f'Research question:\n{question}\n\nNotes so far:\n{notes}\n\nWhat is still missing or contradictory? '
                             f'If the question is answered well, set done. Otherwise write new queries (kinds: {", ".join(kinds)}).\n'
                             f'Return {{"done": true|false, "gaps": ["..."], "queries": [{{"kind": "...", "q": "..."}}]}}')
        if r.get('done') is True: return []
        return self._take_queries(r.get('queries'), kinds)

    def report(self, question):
        if not self.notes: return '# Report\n\nNo verified notes were collected.\n'
        notes = '\n'.join(f'[n{n["id"]}] ({n["kind"]}{", " + n["label"] if n["label"] else ""}) {n["claim"]} — {n["url"]}' for n in self.notes)
        r = self.ask('report', f'Research question:\n{question}\n\nVerified notes:\n{notes}\n\nWrite a concise report in Markdown that '
                               f'answers the question using ONLY these notes. Cite every sentence with note ids like [n3]. Say clearly what '
                               f'is uncertain or missing.\nReturn {{"report": "markdown text"}}', 3000)
        text = str(r.get('report', '')).strip() or 'The model did not produce a report.'
        valid = {f'n{n["id"]}' for n in self.notes}
        text = re.sub(r'\[(n\d+)\]', lambda m: m.group(0) if m.group(1) in valid else '[unverified]', text)
        return f'# {question}\n\n{text}\n'

    # ---------------------------------------------------------------- the loop
    def run(self):
        q = self.job['question']; status = 'complete'
        self.round = 1
        try:
            queries = self.plan(q)
            while queries:
                cands = []
                for kind, text in queries:
                    cands += [c for c in self.search(kind, text) if c['url'] not in self.pages]
                cands = rank(q, dedupe(cands))
                kinds = [k for k in ('web', 'onion') if any(c['kind'] == k for c in cands)]
                room = self.budget['pages'] - len(self.pages)
                share = max(1, min(room, self.budget['pages'] // max(1, self.budget['rounds'])) // max(1, len(kinds)))
                for k in kinds:                     # each kind gets its share, so onion results are read too
                    kc = [c for c in cands if c['kind'] == k]
                    picks = self.choose(q, kc, share)
                    got = tries = 0
                    for c in picks + [c for c in kc if c not in picks]:   # Qwen's picks first, then the next ranked results
                        if got >= share or tries >= share + FALLBACKS or len(self.pages) >= self.budget['pages']: break
                        if c['url'] in self.pages or urlsplit(c['url']).hostname in self.blocked_hosts: continue
                        tries += 1
                        if self.read(q, c): got += 1
                if self.round >= self.budget['rounds']: break
                self.round += 1
                queries = self.gaps(q)
        except BudgetSpent as b:
            status = f'stopped: {b}'
        try: rep = self.report(q)
        except BudgetSpent: rep = f'# {q}\n\nTime budget ran out before the report.\n'
        self.write(rep, status)
        return status

    def write(self, rep, status):
        def jl(name, rows):
            with open(self.out / name, 'w') as f:
                for r in rows: f.write(json.dumps(r, ensure_ascii=False) + '\n')
        jl('dossier.jsonl', self.notes)
        jl('searches.jsonl', self.searches)
        jl('pages.jsonl', [{k: v for k, v in p.items() if k != 'norm'} for p in self.pages.values()])
        (self.out / 'report.md').write_text(rep)
        run = dict(question=self.job['question'], profile=self.job.get('profile', 'short'), network=self.network, status=status,
                   budget=self.budget, rounds=self.round, used_queries=self.used, pages=len(self.pages), notes=len(self.notes),
                   rejected_quotes=self.rejected_quotes, unsupported_notes=self.unsupported, mbytes=round(self.bytes / 2**20, 2), model_calls=self.calls,
                   tokens=self.tokens, seconds=round(self.clock() - self.t0, 1), engines=sorted(self.engines),
                   engine_errors=self.engine_errors, events=self.events, blocked_hosts=sorted(self.blocked_hosts),
                   blocked_by_category=self.blocked_counts, blocklist_rules=len(BLOCKLIST))
        (self.out / 'run.json').write_text(json.dumps(run, indent=1))
        self.transcript.close()


def per_round_ok(out, k): return sum(1 for kk, _ in out if kk == k) < 4


def dedupe(cands):
    seen, out = set(), []
    for c in cands:
        key = c['url'].rstrip('/').lower()
        if key not in seen: seen.add(key); out.append(c)
    return out


def rank(question, cands):
    """Cheap first pass before Qwen chooses: word overlap with the question, verified labels up, 'warning' labels down."""
    words = {w for w in re.findall(r'\w{3,}', question.lower())}
    def score(c):
        t = set(re.findall(r'\w{3,}', (c['title'] + ' ' + c['snippet']).lower()))
        return len(words & t) + (2 if c['label'] == 'verified' else 0) - (2 if c['marked'] else 0)
    return sorted(cands, key=score, reverse=True)


if __name__ == '__main__':
    job = json.loads(Path(sys.argv[1]).read_text())
    if job.get('driver', 'script') == 'agent':
        import agent_scout
        status = agent_scout.AgentScout(job, sys.argv[2]).run()
    else:
        status = Scout(job, sys.argv[2]).run()
    print('SCOUT', status)
