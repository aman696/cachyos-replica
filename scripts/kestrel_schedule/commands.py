"""The commands: tick (for the timer), run, list, inbox and --init."""
import os, signal, sys, time

from kestrel_watch.config import data_dir
from kestrel_watch.untrusted import Problem, clean

from .config import EXAMPLE, load_config
from .state import Lock, load_state, note_new_tasks, unread
from .times import due_tasks, next_slot

OK, FAILED, BAD_CONFIG, NO_WARP = 0, 1, 2, 3
DEFAULTS = {'min_battery': 35, 'catch_up_on_start': True}   # without a schedules.toml, for --with-watch
# The service may take 2 hours (TimeoutStartSec); a task needs up to 16 minutes and kestrel-watch usually less than 30.
TICK_SECS, TASK_SECS, WATCH_SECS = 6900, 1000, 1800


def say(text):
    print(f'kestrel-schedule: {clean(text, 1000)}', file=sys.stderr, flush=True)


def show(text):
    print(clean(text, 600))


def local(t):
    return time.strftime('%Y-%m-%d %H:%M', time.localtime(t))


def entry_of(state, name):
    """What state.json knows about a task; {} if nothing."""
    return state.get(name) or {}


def init(folder):
    folder.mkdir(parents=True, exist_ok=True, mode=0o700)
    file = folder / 'schedules.toml'
    try:
        with os.fdopen(os.open(file, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), 'w', encoding='utf-8') as f:
            f.write(EXAMPLE)
    except FileExistsError:
        show(f'{file} is already there; nothing was changed.')
        return OK
    show(f'Wrote {file}. Open it and remove the "#" in front of the tasks you want.')
    return OK


def tasks_of(folder):
    file = folder / 'schedules.toml'
    if not os.path.lexists(file):
        raise Problem(f'there is no {file}; make one with: kestrel-schedule --init')
    return load_config(file)


def tick(args, folder):
    """Everything that is due, one after the other. Without anything due it ends before any check of ports or battery."""
    file, begin = folder / 'schedules.toml', time.monotonic()
    if not os.path.lexists(file) and not args.with_watch:
        return OK
    if os.path.lexists(file):
        load_config(file)   # a mistake is reported even while another run holds the lock
    left = lambda: TICK_SECS - (time.monotonic() - begin)
    with Lock(folder) as lock:
        if not lock.held:
            say('another run is still going; nothing done')
            return OK
        tried, result = set(), OK
        while True:   # read again for every task: the user may have changed something during the last one
            settings, tasks = load_config(file) if os.path.lexists(file) else (DEFAULTS, [])
            now, state = int(time.time()), load_state(folder)
            note_new_tasks(folder, tasks, state, now)
            due = [(t, slot) for t, slot in due_tasks(tasks, state, now) if t['name'] not in tried]
            if not due:
                break
            if left() < TASK_SECS:
                say('no time left for the other tasks; the next run does them')
                return result
            from . import run as runner   # only now: a tick with nothing to do must be fast
            if why := runner.blocked(settings, args, bool(tried)):
                say(f'{why}; {len(due)} due task(s) wait for the next run')
                return result
            task, slot = due[0]
            tried.add(task['name'])
            if runner.run_task(folder, task, slot, entry_of(state, task['name'])) == 'failed':
                result = FAILED
        if args.with_watch:
            from . import run as runner
            if left() >= WATCH_SECS and runner.watch_due(folder):
                if why := runner.blocked(settings, args, bool(tried)):
                    say(f'kestrel-watch: {why}; tried again later')
                elif not runner.run_watch(folder, left()):
                    result = FAILED
        return result


def slot_for(task, state, now):
    """The time a run by hand stands for: the due or missed one, also while it waits after a failure; else now."""
    state = {**state, task['name']: {**entry_of(state, task['name']), 'last_slot': None}} if entry_of(state, task['name']) else state
    due = due_tasks([{**task, 'paused': False}], state, now)
    return due[0][1] if due else now


def run_one(args, folder):
    from . import run as runner
    tasks_of(folder)
    with Lock(folder) as lock:
        if not lock.held:
            say('another run is still going; nothing done')
            return FAILED
        settings, tasks = tasks_of(folder)
        task = next((t for t in tasks if t['name'] == args.name), None)
        if not task:
            raise Problem(f'there is no task "{args.name}"; see: kestrel-schedule list')
        if task['paused'] and not args.force:
            say(f'{task["name"]} is paused; run it anyway with --force')
            return FAILED
        if why := runner.blocked(settings, args, False):
            say(f'{why}; nothing done. ' + ('Run it anyway with --force' if 'Qwen' in why else 'Run it anyway with --on-battery'))
            return FAILED
        now, state = int(time.time()), load_state(folder)
        note_new_tasks(folder, tasks, state, now)
        end = runner.run_task(folder, task, slot_for(task, state, now), entry_of(state, task['name']))
        return {'done': OK, 'deferred': NO_WARP}.get(end, FAILED)


def show_list(folder):
    _, tasks = tasks_of(folder)
    state, now = load_state(folder), int(time.time())
    due = {t['name'] for t, _ in due_tasks(tasks, state, now)}
    for t in tasks:
        e = entry_of(state, t['name'])
        last = f'last run {local(e["last_run"])}' if e.get('last_run') is not None else 'not run yet'
        if e.get('status') in ('failed', 'deferred', 'yielded'):
            last += f' (last try: {e["status"]})'
        coming = next_slot(t['when'], now)
        ahead = 'paused' if t['paused'] else 'due now' if t['name'] in due else f'next {local(coming)}' if coming is not None else 'no more runs'
        show(f'{t["name"]}  ({t["schedule"]}, tools {t["tools"]})  {last}, {ahead}')
    if not tasks:
        show(f'No tasks yet; add one to {folder / "schedules.toml"}')
    return OK


def show_inbox(folder):
    runs = unread(folder)
    for r in runs:
        show(f'{local(r["time"])}  {r["name"]}  {folder / "schedules/runs" / r["file"]}')
    if not runs:
        show('Nothing unread.')
    return OK


def stop(number, _):
    for s in (signal.SIGTERM, signal.SIGHUP):   # a second signal must not break off the stopping of kestrel
        signal.signal(s, signal.SIG_IGN)
    sys.exit(128 + number)


def read_args(argv):
    import argparse   # takes 10 ms to load, half the time of a tick without work
    p = argparse.ArgumentParser(prog='kestrel-schedule', description='Runs your scheduled Qwen tasks (schedules.toml) when they are due or were missed.')
    p.add_argument('--init', action='store_true', help='write an example schedules.toml if there is none')
    sub = p.add_subparsers(dest='command', metavar='COMMAND')
    t = sub.add_parser('tick', help='run everything that is due; for the timer')
    t.add_argument('--with-watch', action='store_true', help='also run kestrel-watch, at most once a day, if it has something to watch')
    r = sub.add_parser('run', help='run one task now')
    r.add_argument('name', metavar='NAME')
    r.add_argument('--force', action='store_true', help='also when the task is paused or Qwen is in use')
    for x in (t, r):
        x.add_argument('--on-battery', action='store_true', help='run whatever the battery level is')
    sub.add_parser('list', help='show the tasks, their last run and the next one')
    sub.add_parser('inbox', help='show the results that were not read yet')
    args = p.parse_args(argv)
    if args.init and args.command:
        p.error('--init goes without a command')
    if not args.init and not args.command:
        p.print_help()
    return args


def tick_args(argv):
    """The options of a plain `tick`, as the timer calls it; None: something else, for argparse."""
    if argv[:1] != ['tick'] or not set(argv[1:]) <= {'--with-watch', '--on-battery'}:
        return None
    from types import SimpleNamespace
    return SimpleNamespace(init=False, command='tick', with_watch='--with-watch' in argv, on_battery='--on-battery' in argv)


def main(argv=None):
    argv = sys.argv[1:] if argv is None else argv
    args = tick_args(argv) or read_args(argv)
    for s in (signal.SIGTERM, signal.SIGHUP):
        signal.signal(s, stop)   # so that what was started is stopped again
    folder = data_dir()
    try:
        if args.init:
            return init(folder)
        if args.command == 'tick':
            return tick(args, folder)
        if args.command == 'run':
            return run_one(args, folder)
        if args.command == 'list':
            return show_list(folder)
        if args.command == 'inbox':
            return show_inbox(folder)
        return OK
    except Problem as e:
        say(str(e))
        return BAD_CONFIG
    except OSError as e:
        say(str(e))
        return FAILED
    except KeyboardInterrupt:
        return 130
