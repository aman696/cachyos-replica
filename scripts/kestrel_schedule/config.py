"""schedules.toml: the example, reading it with every check, and setting "paused" without touching anything else.

Only the simple part of TOML that tui/src/schedule/config.rs reads is allowed here too (no multi-line strings, lists or
quoted keys). So the two never disagree about a file, and a line that starts with [[task]] always is a new task."""
import os
import re

DAYS = ('mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun')
TOOLS = ('none', 'web', 'readonly')      # never more: nobody watches these runs
PROFILES = ('plain', 'short', 'deep')
NOTIFY = ('always', 'on_change', 'never')
MAX_TASKS, MAX_PROMPT = 50, 4000
WHEN_HELP = '"daily HH:MM", "weekly mon HH:MM" (mon tue wed thu fri sat sun), "interval Nh" (1 to 168) or "once YYYY-MM-DD HH:MM"'

KEYS = {
    'settings': ('min_battery', 'catch_up_on_start'),
    'task': ('name', 'schedule', 'prompt', 'tools', 'profile', 'low_ram', 'notify', 'paused', 'cwd', 'created'),
}
HEADER = re.compile(r'[ \t]*(?:\[[ \t]*(settings)[ \t]*\]|\[\[[ \t]*(task)[ \t]*\]\])[ \t]*(?:#.*)?')
VALUE = r'''"(?:[^"\\]|\\["\\nt]|\\u[0-9a-fA-F]{4})*"|'[^']*'|[+-]?(?:0|[1-9][0-9]*(?:_[0-9]+)*)|true|false'''
LINE = re.compile(rf'([ \t]*([A-Za-z0-9_-]+)[ \t]*=[ \t]*)({VALUE})([ \t]*(?:#.*)?)')

EXAMPLE = '''\
# Tasks that kestrel does by itself at set times. Remove the "#" in front of the lines you want.
# They can only read: no commands, no changes to files. Results: scripts/kestrel-schedule inbox, or /schedule in kestrel.

[settings]
# min_battery = 35            # on battery, run only with at least this many percent; plugged in, always
# catch_up_on_start = true    # do missed tasks when kestrel is opened

# [[task]]
# name = "strata-updates"     # a-z, 0-9, _ and -, at most 40
# schedule = "daily 09:00"    # or: weekly mon 09:00 | interval 6h | once 2027-01-31 18:00
# prompt = "Check the Strata and Qwen4 releases on GitHub and summarize what changed."
# tools = "web"               # none | web | readonly (web, and reading files)
# profile = "short"           # plain | short | deep
# low_ram = true              # use less memory
# notify = "on_change"        # always | on_change (only when there is something new) | never
# paused = false

# [[task]]
# name = "open-todos"
# schedule = "weekly mon 08:30"
# prompt = "List the TODO comments in this folder, the most important first."
# tools = "readonly"
# cwd = "/path/to/a/project"  # where reading starts, not a fence; only with tools = "readonly"
'''


def problem_type():
    """Imported late: it pulls in the HTML parser, and a run with nothing to do must be quick. (Python looks at what
    stands behind `except` only when there is an error.)"""
    from kestrel_watch.untrusted import Problem
    return Problem


def problem(text):
    """A message for the user."""
    return problem_type()(text)


def parse_when(text):
    """("daily", h, m), ("weekly", day, h, m) with 0 = Monday, ("interval", hours) or ("once", year, month, day, h, m)."""
    clock = r'([01][0-9]|2[0-3]):([0-5][0-9])'
    text = text if isinstance(text, str) else ''
    if m := re.fullmatch('daily ' + clock, text):
        return ('daily', int(m[1]), int(m[2]))
    if m := re.fullmatch(f'weekly ({"|".join(DAYS)}) {clock}', text):
        return ('weekly', DAYS.index(m[1]), int(m[2]), int(m[3]))
    if (m := re.fullmatch('interval ([1-9][0-9]{0,2})h', text)) and int(m[1]) <= 168:
        return ('interval', int(m[1]))
    if m := re.fullmatch('once ([0-9]{4})-([0-9]{2})-([0-9]{2}) ' + clock, text):
        import datetime
        when = tuple(int(x) for x in m.groups())
        try:
            datetime.date(*when[:3])
        except ValueError:
            raise problem(f'"schedule": there is no day {m[1]}-{m[2]}-{m[3]}') from None
        if when[0] >= 1970:
            return ('once', *when)
    raise problem(f'"schedule" must be {WHEN_HELP}')


def _lines(file, text):
    """[(section, key, match)] for every line; empty lines and comments have no key. Checks the form of the file."""
    out, section, lines = [], None, text.split('\n')
    for n, line in enumerate(lines, 1):
        if n < len(lines):
            line = line.removesuffix('\r')
        if any(c < ' ' and c != '\t' or c == '\x7f' for c in line):
            raise problem(f'{file}, line {n}: there is a control character')
        if not line.strip(' \t') or line.lstrip(' \t').startswith('#'):
            out.append((section, None, None))
        elif m := HEADER.fullmatch(line):
            section = m[1] or m[2]
            out.append((section, section, None))
        elif not (m := LINE.fullmatch(line)):
            raise problem(f'{file}, line {n}: expected [settings], [[task]] or key = value, where the value is "text" on one line, a number, true or false')
        elif section is None:
            raise problem(f'{file}, line {n}: "{m[2]}" must stand below [settings] or [[task]]')
        elif m[2] not in KEYS[section]:
            raise problem(f'{file}, line {n}: unknown entry "{m[2]}"; known are: {", ".join(KEYS[section])}')
        else:
            out.append((section, m[2], m))
    return out


def _number(d, key, default, low, high):
    v = d.get(key, default)
    if type(v) is not int or not low <= v <= high:      # True is an int too
        raise problem(f'"{key}" must be a number from {low} to {high}')
    return v


def _flag(d, key, default):
    v = d.get(key, default)
    if type(v) is not bool:
        raise problem(f'"{key}" must be true or false')
    return v


def _choice(d, key, default, allowed):
    v = d.get(key, default)
    if v not in allowed:
        raise problem(f'"{key}" must be {", ".join(allowed[:-1])} or {allowed[-1]}')
    return v


def _has_control(s):
    return any(c < ' ' and c not in '\n\t' or '\x7f' <= c <= '\x9f' for c in s)


def _task(d):
    name, prompt, cwd = d.get('name'), d.get('prompt'), d.get('cwd')
    if not isinstance(name, str) or not re.fullmatch('[a-z0-9_-]{1,40}', name):
        raise problem('"name" must be 1 to 40 of the characters a-z, 0-9, _ and -')
    when = parse_when(d.get('schedule'))
    if not isinstance(prompt, str) or not prompt.strip() or len(prompt) > MAX_PROMPT:
        raise problem(f'"prompt" must be a text of 1 to {MAX_PROMPT} characters')
    if _has_control(prompt):
        raise problem('"prompt" has control characters')
    tools = _choice(d, 'tools', 'web', TOOLS)
    if cwd is not None:
        if tools != 'readonly':
            raise problem('"cwd" is only for tools = "readonly"')
        if not isinstance(cwd, str) or not cwd.startswith('/') or _has_control(cwd) or '\n' in cwd or '\t' in cwd:
            raise problem('"cwd" must be a full path that starts with /')
    return {
        'name': name, 'schedule': d['schedule'], 'when': when, 'prompt': prompt, 'tools': tools,
        'profile': _choice(d, 'profile', 'short', PROFILES), 'low_ram': _flag(d, 'low_ram', True),
        'notify': _choice(d, 'notify', 'on_change', NOTIFY), 'paused': _flag(d, 'paused', False), 'cwd': cwd,
        'created': _number(d, 'created', None, 0, 2**63 - 1) if 'created' in d else None,
    }


def _parse(file, text):
    import tomllib
    _lines(file, text)
    try:
        cfg = tomllib.loads(text)
    except ValueError as e:
        raise problem(f'{file}: {e}') from None
    st, entries, tasks = cfg.get('settings', {}), cfg.get('task', []), []
    try:
        settings = {'min_battery': _number(st, 'min_battery', 35, 0, 100), 'catch_up_on_start': _flag(st, 'catch_up_on_start', True)}
    except problem_type() as p:
        raise problem(f'{file}: [settings]: {p}') from None
    if len(entries) > MAX_TASKS:
        raise problem(f'{file}: more than {MAX_TASKS} tasks')
    for n, d in enumerate(entries, 1):
        try:
            task = _task(d)
            if any(t['name'] == task['name'] for t in tasks):
                raise problem('there is another task with this name')
        except problem_type() as p:
            name = d.get('name')
            raise problem(f'{file}: task {n}' + (f' "{name}"' if isinstance(name, str) else '') + f': {p}') from None
        tasks.append(task)
    return settings, tasks


def _read(file):
    """'' if there is no file. A link that leads nowhere is an error: "no tasks" would hide it."""
    if not os.path.lexists(file):
        return ''
    if os.path.exists(file) and not os.path.isfile(file):
        raise problem(f'{file} is not a file')      # opening a pipe would wait forever
    try:
        with open(file, 'rb') as f:
            return f.read().decode('utf-8')      # bytes: line ends stay as they are
    except (OSError, ValueError) as e:
        raise problem(f'{file}: {e}') from None


def load_config(file):
    """(settings, tasks). One mistake stops everything: a half-read file could run something the user did not mean.
    No file is the same as an empty one, as in kestrel itself."""
    return _parse(file, _read(file))


def set_paused(file, name, paused):
    """Changes one value, or adds one line. Everything else, comments too, stays byte for byte."""
    from .state import write_file
    for _ in range(5):
        text = _read(file)
        new = _with_paused(file, text, name, paused)
        if new == text:
            return
        _parse(file, new)
        if _read(file) == text:      # else the user's editor or kestrel saved it just now: start again from the new text
            write_file(os.path.realpath(file), new)      # it may be a link into a folder of settings: keep the link
            return
    raise problem(f'{file} keeps changing; try again')


def _with_paused(file, text, name, paused):
    tasks = _parse(file, text)[1]
    number = next((i for i, t in enumerate(tasks) if t['name'] == name), None)
    if number is None:
        raise problem(f'there is no task "{name}"')
    parsed, lines, value = _lines(file, text), text.split('\n'), 'true' if paused else 'false'
    heads = [i for i, (_, key, m) in enumerate(parsed) if key and not m]
    start = [i for i in heads if parsed[i][0] == 'task'][number]
    end = next((i for i in heads if i > start), len(lines))
    entries = {parsed[i][1]: i for i in range(start + 1, end) if parsed[i][1]}
    if 'paused' in entries:
        i = entries['paused']
        m = parsed[i][2]
        lines[i] = m[1] + value + lines[i][m.end(3):]
    elif paused:
        last = max(entries.values())
        lines.insert(last + 1, 'paused = true' + ('\r' if lines[start].endswith('\r') else ''))
        if last + 2 == len(lines):      # the file had no line end after its last entry
            if lines[start].endswith('\r'):
                lines[last] += '\r'
            lines.append('')
    return '\n'.join(lines)
