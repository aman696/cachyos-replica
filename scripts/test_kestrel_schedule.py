"""Tests for the commands and the runner of scripts/kestrel-schedule: no network, no model, no real battery. kestrel, kestrel-watch and
notify-send are small fakes in a temporary folder that write down how they were called; WARP and Qwen are loopback sockets of this test."""
import contextlib, fcntl, io, json, os, signal, socket, subprocess, sys, tempfile, time
from pathlib import Path

sys.dont_write_bytecode = True
here = Path(__file__).resolve().parent
sys.path.insert(0, str(here))
from kestrel_schedule import commands, config, run as runner, state as states
from kestrel_watch import busy, fetching
box = tempfile.TemporaryDirectory(prefix='kestrel-schedule-test-', dir=os.environ.get('TMPDIR', '/tmp'))
tmp = Path(box.name)
ok_all = True
def check(name, cond, detail=''):
    global ok_all
    ok_all &= bool(cond); print(('PASS ' if cond else 'FAIL ') + name + (f'  [{detail}]' if detail != '' and not cond else ''))

# ------------------------------------------------------------------ fakes
def script(name, body):
    f = tmp / name; f.write_text(f'#!{sys.executable} -I\nimport json, os, sys, time\nT = {str(tmp)!r}\n'
        f'open(T + "/{name}.calls", "a").write(json.dumps([sys.argv[1:], os.getcwd(), sys.stdin.read()]) + "\\n")\n' + body); f.chmod(0o755); return str(f)
def calls(name):
    f = tmp / f'{name}.calls'; return [json.loads(x) for x in f.read_text().splitlines()] if f.exists() else []
runner.KESTREL = script('kestrel', '''
m = open(T + "/kestrel.mode").read()
if m == "fail": sys.stderr.write("kestrel: model not usable \\x1b[31m(x)\\nkestrel: stopping Qwen server we started...\\n"); sys.exit(1)
if m == "hang":
    import signal
    def bye(*_): open(T + "/kestrel.stopped", "w").close(); sys.exit(143)
    signal.signal(signal.SIGTERM, bye); open(T + "/kestrel.ready", "w").close(); time.sleep(60)
if m == "edit": f = os.environ["KESTREL_DATA"] + "/schedules.toml"; s = open(f).read(); open(f, "w").write(s[:s.rindex("[[task]]")])
print({"empty": "  ", "no": "NO_UPDATE"}.get(m, "Evil news $(reboot) from the web"))
''')
runner.WATCH, runner.NOTIFY = script('watch', 'sys.exit(int(open(T + "/watch.code").read()))\n'), script('notify', '')
(tmp / 'watch.code').write_text('0')
busy.POWER, busy.PROC, runner.PAUSE = tmp / 'power', tmp / 'proc', 0.01
busy.PROC.mkdir()
def supply(name, **files):
    (busy.POWER / name).mkdir(parents=True, exist_ok=True)
    for k, v in files.items(): (busy.POWER / name / k).write_text(v + '\n')
def power(mains, percent='30'): supply('AC', type='Mains', online=mains); supply('BAT1', type='Battery', capacity=percent)
def listener():
    s = socket.socket(); s.bind(('127.0.0.1', 0)); s.listen(50); return s
def closed_port():
    s = listener(); a = s.getsockname(); s.close(); return a
warp = listener(); WARP = fetching.WARP = warp.getsockname(); FREE = busy.ENGINE = closed_port()
def kestrel(mode): (tmp / 'kestrel.mode').write_text(mode)
kestrel('ok')
n_data = 0
def fresh(*tasks, settings=''):
    global n_data
    n_data += 1; d = tmp / f'data{n_data}'; d.mkdir(); (d / 'schedules.toml').write_text(settings + ''.join(tasks)); os.environ['KESTREL_DATA'] = str(d); return d
def task(name, *lines, schedule='interval 168h', created=1000):
    return '\n'.join(['[[task]]', f'name = "{name}"', f'schedule = "{schedule}"', f'prompt = "Look at {name}."', *([f'created = {created}'] if created else []), *lines]) + '\n\n'
def run(*args):
    """(exit code, everything printed)"""
    o = io.StringIO()
    with contextlib.redirect_stdout(o), contextlib.redirect_stderr(o):
        try: code = commands.main(list(args))
        except SystemExit as e: code = e.code
    return code, o.getvalue()
def entry(d, name): return commands.entry_of(states.load_state(d), name)
def runs(d): return sorted((d / 'schedules/runs').glob('*.md'))
def count(): return len(calls('kestrel')), len(calls('notify')), len(calls('watch'))
def untouched(label, d, code_wanted, words, *args):
    b = count(); before = (d / 'schedules/state.json').read_text() if (d / 'schedules/state.json').exists() else ''
    code, out = run(*args); after = (d / 'schedules/state.json').read_text() if (d / 'schedules/state.json').exists() else ''
    check(label, code == code_wanted and words in out and b == count() and before == after, (code, out, before, after))
def age(d, name, seconds):
    s = states.load_state(d); commands.entry_of(s, name)['last_attempt'] -= seconds; states.save_state(d, s)

# ------------------------------------------------------------------ battery
check('battery: nothing there is fine', busy.battery_percent() is None and busy.power_blocked(100, False) == '')
power('1'); check('battery: mains power always runs', busy.battery_percent() is None and busy.power_blocked(100, False) == '')
power('0', '30'); check('battery: 30% is below 35%', busy.battery_percent() == 30 and '30%' in busy.power_blocked(35, False) and busy.on_battery())
check('battery: --on-battery overrides', busy.power_blocked(35, True) == '')
supply('BAT0', type='Battery', capacity='40'); check('battery: the fullest one counts', busy.battery_percent() == 40 and busy.power_blocked(40, False) == '')
supply('BAT0', capacity='n/a'); supply('BAT1', capacity=''); check('battery: unknown charge does not run', busy.power_blocked(35, False) and not busy.power_blocked(0, False))
for f in ('BAT0', 'BAT1'): supply(f, scope='Device', capacity='90')
supply('AC', online='0'); check('battery: a mouse is not a battery of the computer', busy.battery_percent() is None)
supply('BAT0', capacity='99'); supply('BAT1', scope='System', capacity='20'); check('battery: the charge of a mouse is ignored', busy.battery_percent() == 20)
power('1')

# ------------------------------------------------------------------ a normal run, exact arguments
d = fresh(task('news')); code, out = run('tick'); k = calls('kestrel')
check('tick runs the due task', code == 0 and len(k) == 1 and len(runs(d)) == 1 and 'Evil news' in runs(d)[0].read_text() and entry(d, 'news')['status'] == 'ok', out)
check('kestrel gets exactly the allowed arguments', k[0][0][:-1] == ['--plain', '--chat', '--tools', 'web', '--profile', 'short', '--low-ram', '--'] and 'Look at news.' in k[0][0][-1], k)
check('kestrel runs in / without input', k[0][1:] == ['/', ''], k)
n = calls('notify')
check('notification has the task name and no web text', len(n) == 1 and n[0][0][-3] == '--' and n[0][0][-1] == 'news' and 'Evil' not in str(n), n)
check('the answer is not printed', 'Evil' not in out and runs(d)[0].name in out, out)
real_ports, real_power = runner.port_up, runner.blocked
def never(*_): raise AssertionError('checked')
runner.port_up = runner.blocked = busy.port_up = never
untouched('nothing due: no port or battery check', d, 0, '', 'tick')
runner.port_up, runner.blocked, busy.port_up = real_ports, real_power, real_ports
code, out = run('inbox'); check('inbox shows the unread run', code == 0 and 'news' in out and runs(d)[0].name in out, out)
kestrel('no'); code, out = run('run', 'news'); k = calls('kestrel')[-1][0][-1]
check('NO_UPDATE: no file, no notification', code == 0 and len(runs(d)) == 1 and len(calls('notify')) == 1 and entry(d, 'news')['status'] == 'no_update' and 'nothing new' in out, out)
check('the prompt has the last result', 'BEGIN LAST RESULT' in k and 'Evil news' in k and 'NO_UPDATE' in k, k)
kestrel('ok')

d = fresh(task('plain', 'tools = "none"', 'low_ram = false', 'profile = "deep"', 'notify = "never"'), task('files', 'tools = "readonly"', f'cwd = "{tmp}"', 'notify = "always"'))
b = count(); fetching.WARP = closed_port(); code, out = run('tick'); k = calls('kestrel')[b[0]:]
check('WARP down: a task without web runs, the others are deferred', code == 0 and len(k) == 1 and k[0][0][:-1] == ['--plain', '--chat', '--tools', 'none', '--profile', 'deep', '--'] and 'WARP' in out, (k, out))
e = entry(d, 'files'); check('deferred: last_run stays, the attempt is counted', (e['status'], e['last_run'], e['attempts_for_slot']) == ('deferred', None, 1), e)
check('notify = never: file but no notification', len(runs(d)) == 1 and len(calls('notify')) == b[1])
untouched('deferred: not tried again within 15 minutes', d, 0, '', 'tick')
fetching.WARP = WARP; age(d, 'files', 901); code, out = run('tick'); k = calls('kestrel')[-1]
check('deferred: runs once WARP is back; readonly uses its folder', code == 0 and k[0][3] == 'readonly' and k[1] == str(tmp) and len(calls('notify')) == b[1] + 1, (k, out))
d = fresh(task('files', 'tools = "readonly"', f'cwd = "{tmp}/gone"')); code, out = run('tick')
check('a folder that is gone is a failure with the reason', code == 1 and 'not there' in out and entry(d, 'files')['status'] == 'failed', out)

# ------------------------------------------------------------------ due, missed and once
now = int(time.time())
d = fresh(task('daily', schedule='daily 00:00', created=now - 5 * 86400)); b = count(); run('tick'); run('tick')
check('4 missed days are one run', count()[0] == b[0] + 1 and len(runs(d)) == 1)
d = fresh(task('new', created=None)); untouched_calls = count(); code, out = run('tick')
check('a task written by hand waits for its next time', code == 0 and count() == untouched_calls and entry(d, 'new').get('first_seen'), out)
d = fresh(task('one', schedule='once 2020-01-01 10:00')); b = count(); code, out = run('tick'); run('tick')
check('once: runs one time and is paused then', code == 0 and count()[0] == b[0] + 1 and config.load_config(d / 'schedules.toml')[1][0]['paused'] is True, out)
d = fresh(task('a'), task('b')); b = count(); kestrel('edit'); code, out = run('tick'); kestrel('ok')
check('a task deleted during the run before it is not run', code == 0 and count()[0] == b[0] + 1, out)

# ------------------------------------------------------------------ failures
d = fresh(task('bad'), task('good', 'tools = "none"')); kestrel('fail'); b = count(); code, out = run('tick')
check('a failed task does not stop the next one', code == 1 and count()[0] == b[0] + 2 and 'not usable' in out and '\x1b' not in out and not runs(d), out)
e = entry(d, 'bad'); check('failed: last_run stays', (e['status'], e['last_run'], e['attempts_for_slot']) == ('failed', None, 1), e)
untouched('failed: not tried again within 15 minutes', d, 0, '', 'tick')
for _ in range(2): age(d, 'bad', 901); run('tick')
age(d, 'bad', 901); check('three tries are counted', entry(d, 'bad')['attempts_for_slot'] == 3, entry(d, 'bad'))
untouched('failed: at most three tries', d, 0, '', 'tick')
kestrel('ok'); code, out = run('run', 'bad'); check('run NAME works after three tries', code == 0 and entry(d, 'bad')['status'] == 'ok' and entry(d, 'bad')['attempts_for_slot'] == 0, out)
kestrel('empty'); d = fresh(task('bad')); code, out = run('tick'); check('an empty answer is a failure', code == 1 and entry(d, 'bad')['status'] == 'failed', out)
kestrel('hang'); keep, runner.KESTREL_SECS = runner.KESTREL_SECS, 0.3; d = fresh(task('slow')); code, out = run('tick'); runner.KESTREL_SECS = keep
left = subprocess.run(['pgrep', '-f', str(tmp / 'kestrel')], capture_output=True, text=True).stdout
check('a timeout stops kestrel and is a failure', code == 1 and 'too long' in out and not left and entry(d, 'slow')['status'] == 'failed', (out, left))
kestrel('ok'); keep, runner.KESTREL = runner.KESTREL, str(tmp / 'none'); d = fresh(task('a')); code, out = run('tick'); runner.KESTREL = keep
check('kestrel is missing: said clearly', code == 1 and 'cannot run' in out, out)

# ------------------------------------------------------------------ when not to run
power('0', '30'); d = fresh(task('a'))
untouched('30% battery: nothing done, nothing written', d, 0, '30%', 'tick')
untouched('30% battery: run says why not', d, 1, '--on-battery', 'run', 'a')
code, out = run('tick', '--on-battery'); check('--on-battery runs at 30%', code == 0 and len(runs(d)) == 1, out)
power('0', '40'); d = fresh(task('a')); code, out = run('tick'); check('40% battery runs', code == 0 and len(runs(d)) == 1, out)
d = fresh(task('a'), settings='[settings]\nmin_battery = 50\n\n'); untouched('min_battery is used', d, 0, '50%', 'tick')
power('1', '5'); code, out = run('tick'); check('mains power runs at 5%', code == 0 and len(runs(d)) == 1, out)
d = fresh(task('a'), task('b')); b = count(); keep = runner.run_task
def drain(*a): end = keep(*a); power('0', '30'); return end
runner.run_task = drain; code, out = run('tick'); runner.run_task = keep; power('1')
check('the battery is checked again between tasks', count()[0] == b[0] + 1 and not entry(d, 'b').get('last_attempt') and '30%' in out, out)
eng = listener(); busy.ENGINE = eng.getsockname(); d = fresh(task('a'))
untouched('Qwen in use: nothing done, nothing written', d, 0, 'already in use', 'tick')
untouched('Qwen in use: run says why not', d, 1, '--force', 'run', 'a')
code, out = run('run', 'a', '--force'); check('run --force runs although Qwen is in use', code == 0 and len(runs(d)) == 1, out)
busy.ENGINE = FREE; eng.close(); d = fresh(task('a'), task('b')); keep, times = busy.engine_in_use, iter([False, True, True, False]); b = count()
runner.engine_in_use = lambda: next(times); code, out = run('tick'); check('waits for the Qwen of the last call to stop', code == 0 and count()[0] == b[0] + 2, out)
d = fresh(task('a'), task('b')); times = iter([False] + [True] * 20); b = count(); code, out = run('tick')
check('someone took Qwen between two tasks: the rest waits', code == 0 and count()[0] == b[0] + 1 and 'already in use' in out and not entry(d, 'b').get('last_attempt'), out); runner.engine_in_use = keep
d = fresh(task('a', 'paused = true')); untouched('paused: not run by tick', d, 0, '', 'tick'); untouched('paused: run says why not', d, 1, 'paused', 'run', 'a')
code, out = run('run', 'a', '--force'); check('run --force runs a paused task', code == 0 and len(runs(d)) == 1, out)
d = fresh(task('a')); (d / 'schedules').mkdir(); lock = open(d / 'schedules/lock', 'w'); fcntl.flock(lock, fcntl.LOCK_EX)
untouched('two runs at once: the second does nothing', d, 0, 'another run', 'tick'); untouched('locked: run says so', d, 1, 'another run', 'run', 'a', '--force'); lock.close()

# ------------------------------------------------------------------ configuration
for word in ('full', 'bash', 'web,bash', ''):
    d = fresh(task('good'), task('x', f'tools = "{word}"')); untouched(f'tools = "{word}": refused, nothing runs', d, 2, 'tools', 'tick'); untouched(f'tools = "{word}": run refused', d, 2, 'tools', 'run', 'x', '--force')
try: runner.command({'name': 'x', 'tools': 'full', 'profile': 'short', 'low_ram': True}, 'p'); bad = True
except runner.Problem: bad = False
check('the runner checks tools itself too', not bad)
d = fresh('[[task'); untouched('broken schedules.toml: message and exit 2', d, 2, 'kestrel-schedule:', 'tick')
d = fresh(); (d / 'schedules.toml').unlink(); check('no schedules.toml: tick is quiet', run('tick') == (0, '') and not list(d.iterdir()))
code, out = run('list'); check('no schedules.toml: list says how to make one', code == 2 and '--init' in out, out)
code, out = run('--init'); check('--init writes the example', code == 0 and (d / 'schedules.toml').read_text() == config.EXAMPLE and (d / 'schedules.toml').stat().st_mode & 0o777 == 0o600, out)
check('the example runs nothing', run('tick')[0] == 0 and run('list')[0] == 0)
(d / 'schedules.toml').write_text('# mine'); run('--init'); check('--init never overwrites', (d / 'schedules.toml').read_text() == '# mine')
code, out = run('run', 'nobody\x1b[2J'); check('unknown task: exit 2, cleaned', code == 2 and 'no task' in out and '\x1b' not in out, out)
d = fresh(task('a'), task('b', 'paused = true'), task('c', schedule='once 2999-01-01 10:00')); code, out = run('list'); lines = out.splitlines()
check('list shows due, paused and next', code == 0 and 'due now' in lines[0] and 'not run yet' in lines[0] and 'paused' in lines[1] and '2999-01-01 10:00' in lines[2], out)
run('tick'); out = run('list')[1].splitlines()[0]; check('list shows the last run', f'last run {time.strftime("%Y-")}' in out and 'next ' in out, out)
d = fresh(task('a')); check('inbox can be empty', run('inbox') == (0, 'Nothing unread.\n'))
check('--help', run('--help')[0] == 0 and 'tick' in run('--help')[1] and run('--init', 'tick')[0] == 2)

# ------------------------------------------------------------------ --with-watch
FEED = '[[feed]]\nname = "N"\nurl = "https://news.example/rss"\n'
d = fresh(task('a')); (d / 'watches.toml').write_text(FEED); b = count(); run('tick'); check('kestrel-watch only runs with --with-watch', count()[2] == b[2])
code, out = run('tick', '--with-watch'); run('tick', '--with-watch')
check('kestrel-watch runs at most once a day', code == 0 and count()[2] == b[2] + 1 and calls('watch')[-1][0] == ['--on-battery', '--skip-code'], (out, calls('watch')))
(d / runner.WATCH_DAY).write_text('2020-01-01\n'); (tmp / 'watch.code').write_text('1'); code, out = run('tick', '--with-watch'); run('tick', '--with-watch')
check('kestrel-watch fails: said, not repeated today', code == 1 and count()[2] == b[2] + 2 and 'code 1' in out, out); (tmp / 'watch.code').write_text('0')
for skipped in '3', '4':
    (d / runner.WATCH_DAY).write_text('2020-01-01\n'); (tmp / 'watch.code').write_text(skipped); code, out = run('tick', '--with-watch')
    check(f'kestrel-watch did nothing (code {skipped}): not marked as done', code == 0 and not (d / runner.WATCH_DAY).exists(), out)
(tmp / 'watch.code').write_text('0'); (d / runner.WATCH_DAY).write_text('2020-01-01\n'); power('0', '30'); untouched('kestrel-watch waits for the battery', d, 0, '30%', 'tick', '--with-watch'); power('1')
fetching.WARP = closed_port(); untouched('kestrel-watch waits for WARP', d, 0, 'WARP', 'tick', '--with-watch'); fetching.WARP = WARP
check('a watch run that waited is not marked as done', (d / runner.WATCH_DAY).read_text() == '2020-01-01\n')
(d / 'schedules.toml').unlink(); b = count(); code, out = run('tick', '--with-watch'); check('--with-watch works without schedules.toml', code == 0 and count()[2] == b[2] + 1, out)
d = fresh(task('a', 'paused = true')); (d / 'watches.toml').write_text('# ' + FEED.replace('\n', '\n# ')); untouched('no active watch: kestrel-watch is not started', d, 0, '', 'tick', '--with-watch')

# ------------------------------------------------------------------ as a program, and signals
d = fresh(task('a', 'paused = true')); r = subprocess.run([str(here / 'kestrel-schedule'), 'tick'], capture_output=True, text=True, env={**os.environ, 'KESTREL_DATA': str(d)})
check('runs as a program', (r.returncode, r.stdout, r.stderr) == (0, '', ''), r)
kestrel('hang')
for sig in (signal.SIGTERM, signal.SIGHUP):
    for f in ('ready', 'stopped'): (tmp / f'kestrel.{f}').unlink(missing_ok=True)
    d = fresh(task('a'), task('b')); b = count(); pid = os.fork()
    if pid == 0:
        code = 99
        with open(os.devnull, 'w') as null:
            os.dup2(null.fileno(), 2)
            try: code = commands.main(['tick'])
            except SystemExit as e: code = e.code
            finally: os._exit(code)
    t0 = time.time()
    while not (tmp / 'kestrel.ready').exists() and time.time() - t0 < 10: time.sleep(0.02)
    os.kill(pid, sig); code = os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1])
    left = subprocess.run(['pgrep', '-f', str(tmp / 'kestrel')], capture_output=True, text=True).stdout
    check(f'{sig.name}: kestrel is stopped, waited for, and nothing else starts', code == 128 + sig and (tmp / 'kestrel.stopped').exists() and not left and count()[0] == b[0] + 1, (code, left))
    e = entry(d, 'a'); check(f'{sig.name}: the task is tried again later', (e['last_run'], e['status'], e['attempts_for_slot']) == (None, 'failed', 1), e)

k = [c[0] for c in calls('kestrel')]
check('kestrel never got other rights', len(k) > 20 and all(
    a[:3] == ['--plain', '--chat', '--tools'] and a[3] in ('none', 'web', 'readonly') and a[4] == '--profile' and a[5] in ('plain', 'short', 'deep')
    and a[6:-2] in ([], ['--low-ram']) and a[-2] == '--' for a in k), k)
box.cleanup()
print('KESTREL SCHEDULE:', 'PASS' if ok_all else 'FAIL')
sys.exit(0 if ok_all else 1)
