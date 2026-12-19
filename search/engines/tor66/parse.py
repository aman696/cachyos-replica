"""Tor66: each result is <b><a href="http://….onion/">title</a></b>, followed by the title again, an info link and the
address. Links to Tor66 itself (menus, info pages) are skipped."""
from minidom import parse as html

SELF = 'tor66sewebgixwhcqfnp5inzp5x5uohhdy3kvtnyfxc2e5mxiuh34iid.onion'

def parse(page, cfg):
    out = []
    for b in html(page).find_all('b'):
        for a in b.find_all('a'):
            href = a.get('href') or ''
            if '.onion' in href and SELF not in href and href.startswith('http'):
                out.append({'title': a.text(), 'url': href, 'snippet': '', 'label': ''})
    return out
