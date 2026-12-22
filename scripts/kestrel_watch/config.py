"""The data folder and watches.toml: the example, reading it and checking every entry."""
import os, re, tomllib
from pathlib import Path

from .untrusted import Problem, check_url, clean

TIME_RANGES = ('day', 'week', 'month', 'year')


EXAMPLE = '''\
# What kestrel-watch looks at. Remove the "#" in front of the lines you want.

[settings]
# first = 3           # the first run of a watch reports only its newest 3 items
# max_items = 30      # items summarised per run; more are listed without a summary
# notify = false      # true: show a desktop notification when there is a new digest

# [[feed]]            # RSS or Atom
# name = "Arch Linux news"
# url = "https://archlinux.org/feeds/news/"

# [[github]]          # new releases
# repo = "searxng/searxng"

# [[search]]          # new results of a web search
# query = "CachyOS kernel"
# time_range = "week" # day, week, month or year
'''


def data_dir():
    """The folder kestrel uses (main.rs), or KESTREL_DATA."""
    if os.environ.get('KESTREL_DATA'):
        return Path(os.environ['KESTREL_DATA'])
    return Path(os.environ.get('XDG_DATA_HOME') or Path.home() / '.local/share') / 'kestrel'


def number(d, key, default, low, high):
    v = d.get(key, default)
    if type(v) is not int or not low <= v <= high:
        raise Problem(f'"{key}" must be a number from {low} to {high}')
    return v


def load_config(file):
    """(settings, watches). A watch with a mistake has 'error' and does not stop the others."""
    try:
        cfg = tomllib.loads(file.read_text('utf-8'))
    except FileNotFoundError:
        raise Problem(f'there is no {file}; make one with: kestrel-watch --init') from None
    except (OSError, ValueError) as e:
        raise Problem(f'{file}: {e}') from None
    st = cfg.get('settings', {})
    if not isinstance(st, dict):
        raise Problem('[settings] must be a table')
    settings = {'first': number(st, 'first', 3, 0, 50), 'max_items': number(st, 'max_items', 30, 1, 90), 'notify': st.get('notify') is True}
    watches = []
    for unknown in cfg.keys() - {'settings', 'feed', 'github', 'search'}:
        raise Problem(f'{file}: unknown entry "{unknown}"; use [[feed]], [[github]] or [[search]]')
    for kind, field in (('feed', 'url'), ('github', 'repo'), ('search', 'query')):
        entries = cfg.get(kind, [])
        if not isinstance(entries, list) or not all(isinstance(e, dict) for e in entries):
            raise Problem(f'{file}: write [[{kind}]] with two brackets')
        for e in entries:
            target = e.get(field) if isinstance(e.get(field), str) else ''
            w = {'kind': kind, 'target': target.strip(), 'name': clean(e.get('name') or target or f'{kind} without {field}', 80), 'first': settings['first']}
            try:
                w['first'] = number(e, 'first', settings['first'], 0, 50)
                if not w['target']:
                    raise Problem(f'"{field}" is missing')
                if kind == 'feed':
                    w['url'] = check_url(w['target'])
                elif kind == 'github':
                    if not re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9-]*/[A-Za-z0-9._-]+', w['target']) or w['target'].endswith(('/.', '/..')):
                        raise Problem('"repo" must look like OWNER/REPO')
                    w['url'] = f'https://github.com/{w["target"]}/releases.atom'
                else:
                    w['time_range'] = e.get('time_range', 'week')
                    if w['time_range'] not in TIME_RANGES:
                        raise Problem('"time_range" must be day, week, month or year')
            except Problem as p:
                w['error'] = str(p)
            w['key'] = ' '.join(x for x in (kind, w['target'], w.get('time_range')) if x)
            if all(w['key'] != x['key'] for x in watches):
                watches.append(w)
    return settings, watches
