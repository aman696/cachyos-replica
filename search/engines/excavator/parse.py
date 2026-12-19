"""Excavator: each result is a <div class="mx-auto"> with h6.text-truncate > a (title, click-through link /out/...),
the shortened address as text ("http://abcd........wxyz.onion/") and p.text-truncate (page excerpt). Ad blocks have no
h6 result title and are skipped. The real address is only known after following the link (the scout does that)."""
import re
from minidom import parse as html

SHOWN = re.compile(r'https?://[a-z2-7]{4,}\.{3,}[a-z2-7]{4,}\.onion/?')

def parse(page, cfg):
    out = []
    for blk in html(page).find_all('div', cls='mx-auto'):
        h6 = blk.find('h6', cls='text-truncate')
        a = h6.find('a') if h6 else None
        if a is None or '/out/' not in (a.get('href') or ''): continue
        p = blk.find('p', cls='text-truncate')
        m = SHOWN.search(blk.text())
        snippet = ((m.group(0) + ' ') if m else '') + (p.text()[:600] if p else '')
        out.append({'title': a.text(), 'url': a.get('href'), 'snippet': snippet, 'label': ''})
    return out
