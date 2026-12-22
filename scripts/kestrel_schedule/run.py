"""Runs one task: the last checks, the kestrel call, saving the answer and the notification. Also starts kestrel-watch once a day."""
import subprocess, time
from pathlib import Path

from kestrel_watch import config as watch_config, fetching
from kestrel_watch.busy import engine_in_use, power_blocked
from kestrel_watch.fetching import port_up
from kestrel_watch.state import write_file
from kestrel_watch.untrusted import Problem, clean

from .commands import say
from .state import build_prompt, record_run

ROOT = Path(__file__).resolve().parent.parent.parent
KESTREL, WATCH = str(ROOT / 'bin/kestrel'), str(ROOT / 'scripts/kestrel-watch')
NOTIFY = 'notify-send'
KESTREL_SECS = 900
STOP_SECS = 60            # kestrel needs time to stop the Qwen it started
PAUSE = 2
TOOLS, PROFILES = ('none', 'web', 'readonly'), ('plain', 'short', 'deep')
WATCH_DAY = 'schedules/last_watch'   # the local day of the last kestrel-watch run


def blocked(settings, args, after_a_call):
    """Why nothing can run now, or ''."""
    for left in range(10 if after_a_call else 0, -1, -1):   # the Qwen of the last call may still be stopping
        if why := power_blocked(settings['min_battery'], args.on_battery):
            return why
        if getattr(args, 'force', False) or not engine_in_use():
            return ''
        if left:
            time.sleep(PAUSE)
    return 'Qwen is already in use'


def call(cmd, cwd, secs, stop_secs, **pipes):
    """(exit code, output, errors). The program is always stopped again: on a timeout, and when this one is told to stop."""
    try:
        p = subprocess.Popen(cmd, stdin=subprocess.DEVNULL, cwd=cwd, **pipes)
    except (OSError, ValueError) as e:
        raise Problem(f'cannot run {Path(cmd[0]).name}: {getattr(e, "strerror", None) or e}') from None
    try:
        out, err = p.communicate(timeout=secs)
    except BaseException as e:
        p.terminate()
        try:
            p.communicate(timeout=stop_secs)
        except subprocess.TimeoutExpired:
            p.kill()
            p.wait()
        if isinstance(e, subprocess.TimeoutExpired):
            raise Problem(f'{Path(cmd[0]).name} took too long') from None
        raise
    return p.returncode, (out or b'').decode('utf-8', 'replace'), (err or b'').decode('utf-8', 'replace')


def command(task, prompt):
    """The only way kestrel is called here. The values were checked when schedules.toml was read; a mistake there must not give more rights."""
    if task['tools'] not in TOOLS or task['profile'] not in PROFILES:
        raise Problem(f'{task["name"]}: tools or profile is not allowed')
    return [KESTREL, '--plain', '--chat', '--tools', task['tools'], '--profile', task['profile'],
            *(['--low-ram'] if task['low_ram'] else []), '--', prompt]


def ask_kestrel(task, prompt):
    cwd = task.get('cwd') if task['tools'] == 'readonly' else None
    if cwd and not Path(cwd).is_dir():
        raise Problem(f'the folder {cwd} is not there')
    code, out, err = call(command(task, prompt), cwd or '/', KESTREL_SECS, STOP_SECS, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    if code:
        why = [x for x in err.splitlines() if x.startswith('kestrel: ') and 'stopping' not in x.lower()]
        raise Problem(clean(why[-1], 300) if why else f'kestrel ended with code {code}')
    if not clean(out, 10):   # also when there are only invisible characters
        raise Problem('the answer was empty')
    return out


def notify(name):
    """Only the name of the task: the answer comes from the web."""
    try:
        subprocess.run([NOTIFY, '--app-name=kestrel', '--', 'Kestrel: scheduled task finished', name], stdin=subprocess.DEVNULL,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=10)
    except (OSError, subprocess.TimeoutExpired):
        say('the desktop notification could not be shown')


def run_task(folder, task, slot, entry):
    """'done', 'failed' or 'deferred'. Call it with the lock."""
    name, start = task['name'], int(time.time())
    if task['tools'] != 'none' and not port_up(fetching.WARP):
        why = f'WARP is not running (no proxy on {fetching.WARP[0]}:{fetching.WARP[1]})'
        record_run(folder, task, slot, 'deferred', why, start)
        say(f'{name}: {why}; tried again later')
        return 'deferred'
    try:
        answer = ask_kestrel(task, build_prompt(folder, task, entry, start))
    except Problem as e:
        record_run(folder, task, slot, 'failed', str(e), int(time.time()))   # the waiting time begins now
        say(f'{name}: {e}')
        return 'failed'
    except (SystemExit, KeyboardInterrupt):   # told to stop: counts as a try, so that a task that never ends in time is not repeated for ever
        record_run(folder, task, slot, 'failed', 'stopped before it was finished', int(time.time()))
        raise
    # the time of the start: a slot that came while the task ran is still due
    file = record_run(folder, task, slot, 'answer', answer, start)
    if not file:
        print(clean(f'{name}: nothing new', 200), flush=True)
        return 'done'
    print(clean(f'{name}: result in {folder / "schedules/runs" / Path(file).name}', 1000), flush=True)
    if task['notify'] != 'never':
        notify(name)
    return 'done'


def watch_due(folder):
    """True if kestrel-watch has something to watch and did not run today."""
    try:
        if (folder / WATCH_DAY).read_text('utf-8').strip() == time.strftime('%Y-%m-%d'):
            return False
    except (OSError, ValueError):
        pass
    file = folder / 'watches.toml'
    return file.exists() and any('error' not in w for w in watch_config.load_config(file)[1])


def run_watch(folder, secs):
    """True if it went well. The day is written first: also a run that fails is not repeated today."""
    if not port_up(fetching.WARP):
        say('kestrel-watch: WARP is not running; tried again later')
        return True
    mark = folder / WATCH_DAY
    write_file(mark, time.strftime('%Y-%m-%d') + '\n')
    try:
        # the battery was checked against min_battery already; kestrel-watch alone would refuse every battery
        code, _, _ = call([WATCH, '--on-battery', '--skip-code'], '/', secs, STOP_SECS + 15)
    except Problem as e:
        say(str(e))
        return False
    if code in (3, 4):     # it did nothing: WARP went down, or Qwen was in use
        mark.unlink(missing_ok=True)
        say('kestrel-watch did nothing; tried again later')
        return True
    if code:
        say(f'kestrel-watch ended with code {code}')
    return code == 0
