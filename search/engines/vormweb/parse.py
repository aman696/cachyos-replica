"""VormWeb: each result is <div class="query-box"> with a badge image (verified-/warning-/risky-badge), a link
a#urllink (title, URL) and a description in <li><i>."""
from minidom import parse as html

BADGES = {'verified-badge': 'verified', 'warning-badge': 'warning', 'risky-badge': 'risky'}

def parse(page, cfg):
    out = []
    for box in html(page).find_all('div', cls='query-box'):
        a = box.find('a', id='urllink')
        if a is None: continue
        label = 'unverified'
        for img in box.find_all('img'):
            src = img.get('src')
            for k, v in BADGES.items():
                if k in src: label = v
        i = box.find('i')
        out.append({'title': a.text(), 'url': a.get('href'), 'snippet': i.text() if i else '', 'label': label})
    return out
