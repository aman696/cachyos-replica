"""state.json: which items every watch has seen already."""
import datetime, json, os

from .untrusted import say

SEEN_CAP = 2000           # item IDs kept per watch; must be larger than FEED_ITEMS
WATCHES_KEPT = 200        # watches kept in state.json after they were taken out of watches.toml


def write_file(file, text):
    """Whole or not at all; only the user can read it."""
    tmp = file.with_name(file.name + '.tmp')
    tmp.unlink(missing_ok=True)
    with os.fdopen(os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), 'w', encoding='utf-8') as f:
        f.write(text)
        f.flush()
        os.fsync(f.fileno())
    os.replace(tmp, file)


def load_state(file, keep_bad=False):
    """{watch key: {'seen': [IDs, oldest first], 'last': time}}"""
    try:
        w = json.loads(file.read_text('utf-8'))['watches']
        if all(isinstance(v['seen'], list) and isinstance(v['last'], str) for v in w.values()):
            return w
    except FileNotFoundError:
        return {}
    except (ValueError, KeyError, TypeError, AttributeError, RecursionError):
        pass
    say(f'{file} is damaged; every watch starts again as on its first run')
    if not keep_bad:
        os.replace(file, file.with_name(file.name + '.bad'))
    return {}


def save_state(file, state, read, active):
    now = datetime.datetime.now(datetime.timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ')
    for r in read:
        ids = list(dict.fromkeys(i['id'] for i in r['items']))
        old = state.get(r['watch']['key'], {}).get('seen', [])
        # what the feed shows now goes last, so that it is never what gets dropped
        state[r['watch']['key']] = {'seen': ([x for x in old if x not in set(ids)] + ids)[-SEEN_CAP:], 'last': now}
    gone = sorted((k for k in state if k not in active), key=lambda k: state[k]['last'], reverse=True)
    for k in gone[WATCHES_KEPT:]:
        del state[k]
    write_file(file, json.dumps({'version': 1, 'watches': state}, indent=1) + '\n')
