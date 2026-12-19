"""OnionLand: each result is <div class="result-block"> with div.title, div.link (the real address) and div.desc.
Ads have data-category="sponsored-text" on their link (and "Ad" before the address): skipped."""
from minidom import parse as html

def parse(page, cfg):
    out = []
    for blk in html(page).find_all('div', cls='result-block'):
        a = blk.find('a')
        if a is None or a.get('data-category') != 'text-result': continue
        link, title, desc = blk.find('div', cls='link'), blk.find('div', cls='title'), blk.find('div', cls='desc')
        url = ' '.join(link.text().split()) if link else ''
        if url.startswith('Ad '): continue
        out.append({'title': title.text() if title else '', 'url': url, 'snippet': desc.text() if desc else '', 'label': ''})
    return out
