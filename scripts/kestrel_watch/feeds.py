"""Turns RSS, Atom and search results into items: ID, title, text, link and date."""
import datetime, email.utils, hashlib, http.client, json, urllib.parse
import xml.etree.ElementTree as ET
import xml.parsers.expat

from .fetching import FEED_CAP
from .untrusted import Problem, check_url, strip_html

SEARXNG = ('127.0.0.1', 8890)
FEED_ITEMS = 500          # items read from one feed
TITLE_CAP, TEXT_CAP = 200, 600


def item(ident, title, text, link, date, base=None):
    try:
        link = check_url(urllib.parse.urljoin(base, link.strip()) if base else link)
    except (Problem, ValueError):
        link = ''
    title, text = strip_html(title, TITLE_CAP), strip_html(text, TEXT_CAP)
    ident = (ident or link or title + text).strip()
    return {'id': hashlib.sha256(ident.encode('utf-8', 'replace')).hexdigest()[:24], 'title': title or '(no title)', 'text': text,
            'link': link, 'date': day(date)}


def day(s):
    """YYYY-MM-DD, or '' if the date cannot be read."""
    s = (s or '').strip()[:60]
    for parse in (datetime.datetime.fromisoformat, email.utils.parsedate_to_datetime):
        try:
            return parse(s).strftime('%Y-%m-%d')
        except (ValueError, TypeError, IndexError, OverflowError):
            pass
    return ''


def parse_feed(body, base):
    def refuse(*_):
        raise Problem('refused: the feed has a DOCTYPE or entity declaration')
    try:
        p = xml.parsers.expat.ParserCreate()   # sees it in every encoding, before ElementTree reads anything
        p.StartDoctypeDeclHandler = p.EntityDeclHandler = refuse
        p.Parse(body, True)
        root = ET.fromstring(body)
    except (ET.ParseError, xml.parsers.expat.ExpatError, ValueError, LookupError) as e:
        raise Problem(f'not a readable feed: {e}') from None
    name = lambda e: e.tag.rsplit('}', 1)[-1].lower() if isinstance(e.tag, str) else ''
    if name(root) not in ('rss', 'feed', 'rdf'):
        raise Problem('not an RSS or Atom feed')
    items = []
    for e in root.iter():
        if name(e) not in ('item', 'entry'):
            continue
        got, link = {}, ''
        for c in e:
            n = name(c)
            if n == 'link' and c.get('href'):
                if c.get('rel', 'alternate') == 'alternate':
                    link = link or c.get('href')
            elif n not in got:
                got[n] = ''.join(c.itertext())
        get = lambda *keys: next((got[k] for k in keys if got.get(k, '').strip()), '')
        items.append(item(get('guid', 'id'), get('title'), get('description', 'summary', 'encoded', 'content'),
                          link or get('link'), get('pubdate', 'published', 'date', 'updated'), base))
        if len(items) >= FEED_ITEMS:
            break
    return items


def search(query, time_range):
    path = '/search?' + urllib.parse.urlencode({'q': query, 'format': 'json', 'time_range': time_range})
    c = http.client.HTTPConnection(*SEARXNG, timeout=40)   # loopback, no proxy settings, no redirects
    try:
        c.request('GET', path, headers={'Accept': 'application/json'})
        r = c.getresponse()
        body = r.read(FEED_CAP)
        if r.status != 200:
            raise Problem(f'the search engine answered HTTP {r.status}')
        d = json.loads(body)
        found = [x for x in d['results'] if isinstance(x, dict)][:FEED_ITEMS]
    except (OSError, http.client.HTTPException) as e:
        raise Problem(f'search failed: {e}') from None
    except (ValueError, KeyError, TypeError, RecursionError):
        raise Problem('the search engine sent an unreadable answer') from None
    if not found and d.get('unresponsive_engines'):
        raise Problem('no results; some search sites did not answer')
    s = lambda x, k: x[k] if isinstance(x.get(k), str) else ''
    items = [item(s(x, 'url'), s(x, 'title'), s(x, 'content'), s(x, 'url'), s(x, 'publishedDate')) for x in found]
    return [i for i in items if i['link']]
