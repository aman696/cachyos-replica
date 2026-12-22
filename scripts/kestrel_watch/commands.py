"""The commands: a normal or dry run, --list and --init. Reads the watches and calls the other parts in order."""
import argparse, fcntl, os, signal, subprocess, sys
from pathlib import Path

from . import feeds, fetching
from .busy import not_now
from .config import EXAMPLE, data_dir, load_config
from .digest import append_digest, digest
from .feeds import parse_feed, search
from .fetching import fetch, port_up
from .state import load_state, save_state
from .summary import summarise
from .untrusted import Problem, clean, say

SEARXNG_HOST = str(Path(__file__).resolve().parent.parent.parent / 'bin/searxng-host')
NOTIFY = 'notify-send'
OK, FAILED, BAD_CONFIG, NO_WARP, SKIPPED = 0, 1, 2, 3, 4   # SKIPPED only with --skip-code, for kestrel-schedule


def read_watches(watches, state):
    """(read, failed). Starts the search engine if a search needs it, and stops only what it started."""
    read, failed, links, started = [], [], set(), False
    try:
        for w in watches:
            try:
                if w.get('error'):
                    raise Problem(w['error'])
                if w['kind'] == 'search':
                    if not port_up(feeds.SEARXNG):
                        started = True   # also when the start fails half-way
                        quiet = subprocess.DEVNULL
                        try:
                            subprocess.run([SEARXNG_HOST, 'start'], stdin=quiet, stdout=quiet, stderr=quiet, timeout=60)
                        except (OSError, subprocess.TimeoutExpired):
                            pass
                        if not port_up(feeds.SEARXNG):
                            raise Problem('the search engine did not start')
                    items = search(w['target'], w['time_range'])
                else:
                    items = parse_feed(*fetch(w['url']))
            except Problem as e:
                failed.append((w['name'], str(e)))
                say(f'{w["name"]}: {e}')
                continue
            first = w['key'] not in state
            if first and not items:
                continue   # nothing to compare the next run with
            seen = set(() if first else state[w['key']]['seen'])
            new = []
            for i in items:
                if i['id'] not in seen:
                    seen.add(i['id'])
                    new.append(i)
            if new and all(i['date'] for i in new):
                new.sort(key=lambda i: i['date'], reverse=True)
            skipped = max(0, len(new) - w['first']) if first else 0
            new = new[:w['first']] if first else new
            new = [i for i in new if not i['link'] or i['link'] not in links]   # already reported by another watch
            links.update(i['link'] for i in new)
            for i in new:
                i['source'] = w['name']
            read.append({'watch': w, 'items': items, 'new': new, 'skipped': skipped})
    finally:
        if started:
            try:
                subprocess.run([SEARXNG_HOST, 'stop'], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=60)
            except (OSError, subprocess.TimeoutExpired):
                say('the search engine could not be stopped; try: bin/searxng-host stop')
    return read, failed


def init(folder):
    folder.mkdir(parents=True, exist_ok=True, mode=0o700)
    file = folder / 'watches.toml'
    try:
        with os.fdopen(os.open(file, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), 'w', encoding='utf-8') as f:
            f.write(EXAMPLE)
    except FileExistsError:
        print(f'{file} is already there; nothing was changed.')
        return OK
    print(f'Wrote {file}. Open it and remove the "#" in front of what you want to watch.')
    return OK


def show_list(watches, state):
    for w in watches:
        s = state.get(w['key'])
        about = w.get('error') and 'MISTAKE: ' + w['error'] or (f'last read {s["last"]}, {len(s["seen"])} items known' if s else 'not read yet')
        print(clean(f'{w["kind"]:7} {w["name"]}  ({w["target"]})  {about}', 400))
    return OK


def run(args, folder):
    settings, watches = load_config(folder / 'watches.toml')
    state_file = folder / 'watches/state.json'
    if args.list:
        return show_list(watches, load_state(state_file, keep_bad=True))
    if not watches:
        say(f'nothing to watch yet; add something to {folder / "watches.toml"}')
        return OK
    model = not (args.dry_run or args.no_summary)
    lock = None
    if not args.dry_run:
        for d in ('watches', 'digests'):
            (folder / d).mkdir(parents=True, exist_ok=True, mode=0o700)
        lock = open(folder / 'watches/lock', 'w')
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            say('another run is still going; nothing done')
            return SKIPPED if args.skip_code else OK
    if model and (why := not_now(args)):
        say(f'{why}; nothing done, the next run catches up (or use --no-summary for a plain list)')
        return SKIPPED if args.skip_code else OK
    if not port_up(fetching.WARP):
        say(f'WARP is not running (no proxy on {fetching.WARP[0]}:{fetching.WARP[1]}); nothing is fetched without it')
        return NO_WARP
    state = load_state(state_file, keep_bad=args.dry_run)
    read, failed = read_watches(watches, state)
    new = [i for r in read for i in r['new']]
    result = FAILED if failed and not read else OK
    if args.dry_run:
        for i in new:
            print(f'[{i["source"]}] {i["title"]}' + (f'\n    {i["link"]}' if i['link'] else ''))
        print(f'{len(new)} new items. Dry run: no summary, nothing was saved.')
        return result
    if new:
        note = ''
        if model:
            # reading the feeds took a while
            if why := not_now(args):
                say(f'{why}; nothing done, the next run catches up')
                return SKIPPED if args.skip_code else OK
            some, rest = new[:settings['max_items']], new[settings['max_items']:]
            why = summarise(some, args)
            if why:
                note, result = f'Summary failed ({why}). Items without a summary are listed with title and link only.', FAILED
                say(note)
            elif rest:
                note = f'{len(rest)} items are listed without a summary: too many for one run.'
        file = append_digest(folder / 'digests', digest(read, failed, note))
        print(f'{len(new)} new items in {file}')
    else:
        print('Nothing new.')
    save_state(state_file, state, read, {w['key'] for w in watches})   # only now: the digest is written
    if new and (args.notify or settings['notify']):
        try:
            subprocess.run([NOTIFY, '--app-name=kestrel', 'Kestrel digest', f'{len(new)} new items'], stdin=subprocess.DEVNULL,
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=10)
        except (OSError, subprocess.TimeoutExpired):
            say('the desktop notification could not be shown')
    return result


def main(argv=None):
    p = argparse.ArgumentParser(prog='kestrel-watch', description='Digest of what is new in your feeds, GitHub releases and searches.')
    one = p.add_mutually_exclusive_group()
    one.add_argument('--init', action='store_true', help='write an example watches.toml if there is none')
    one.add_argument('--list', action='store_true', help='show what is watched')
    one.add_argument('--dry-run', action='store_true', help='show new items only: no Qwen, nothing saved')
    p.add_argument('--no-summary', action='store_true', help='list titles and links without Qwen (also works on battery)')
    p.add_argument('--on-battery', action='store_true', help='run on battery power too')
    p.add_argument('--skip-code', action='store_true', help=argparse.SUPPRESS)
    p.add_argument('--notify', action='store_true', help='show a desktop notification when there is something new')
    args = p.parse_args(argv)
    for s in (signal.SIGTERM, signal.SIGHUP): signal.signal(s, lambda n, _: sys.exit(128 + n))   # so that what was started is stopped again
    folder = data_dir()
    try:
        return init(folder) if args.init else run(args, folder)
    except Problem as e:
        say(str(e))
        return BAD_CONFIG
    except OSError as e:
        say(f'{e}')
        return FAILED
    except KeyboardInterrupt:
        return 130
