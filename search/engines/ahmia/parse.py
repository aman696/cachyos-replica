"""Ahmia: the search form carries a one-time hidden field (name and value change); results are <li class="result">
with a redirect link whose redirect_url parameter is the onion URL, a <p> description and a <cite> address."""
from urllib.parse import parse_qs, urlsplit
from minidom import parse as html

def prepare(fetch, cfg):
    form = html(fetch(cfg['home_url'])).find('form', id='searchForm')
    if form is None: return {}
    return {i.get('name'): i.get('value') for i in form.find_all('input', type='hidden') if i.get('name')}

def parse(page, cfg):
    out = []
    for li in html(page).find_all('li', cls='result'):
        a = li.find('a')
        if a is None: continue
        href = a.get('href')
        url = parse_qs(urlsplit(href).query).get('redirect_url', [href])[0]
        p = li.find('p'); desc = p.text() if p else ''
        if desc == 'No description provided': desc = ''
        seen = li.find('span', cls='lastSeen')
        out.append({'title': a.text(), 'url': url, 'snippet': (desc + (f' (last seen {seen.text()} ago)' if seen else '')).strip()})
    return out
