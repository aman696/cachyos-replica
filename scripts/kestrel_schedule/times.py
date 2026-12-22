"""When a task is due. tui/src/schedule/times.rs has the same rules; scripts/fixtures/schedule_cases.json checks both.

All times are whole Unix seconds. Tasks are planned in local time, so a "daily 09:00" stays at nine when the clocks change."""
import datetime

HOUR = 3600
RETRY_AFTER = 900      # seconds to wait after a try that did not work
TRIES = 3              # tries for one planned time; then the task waits for the next one


def _at(day, hour, minute):
    """Local time to Unix seconds. A time that comes twice (end of summer time) is the first of the two; one that does not
    exist (02:30 at its start) is an hour later. Not time.mktime: for these its answer depends on earlier calls."""
    t = datetime.datetime(day.year, day.month, day.day, hour, minute)
    try:
        return int(t.timestamp())
    except (ValueError, OverflowError):      # the last days of the year 9999; no change of the clocks there
        return int((t - datetime.timedelta(days=7)).timestamp()) + 7 * 24 * HOUR


def _around(when, now):
    """The planned times of a daily or weekly task near now, oldest first: always some before and some after it."""
    today = datetime.datetime.fromtimestamp(now).date()
    hour, minute = when[-2:]
    if when[0] == 'daily':
        days = (-2, -1, 0, 1, 2)
    else:
        first = when[1] - today.weekday()
        days = (first - 14, first - 7, first, first + 7, first + 14)
    return [_at(today + datetime.timedelta(days=d), hour, minute) for d in days]


def _once(when):
    return _at(datetime.date(*when[1:4]), *when[4:])


def last_slot(when, now):
    """The latest planned time <= now; None for a "once" that is still to come."""
    if when[0] == 'interval':
        step = when[1] * HOUR
        return now // step * step
    if when[0] == 'once':
        slot = _once(when)
        return slot if slot <= now else None
    return max(s for s in _around(when, now) if s <= now)


def next_slot(when, now):
    """The first planned time > now; None for a "once" that is over."""
    if when[0] == 'interval':
        return last_slot(when, now) + when[1] * HOUR
    if when[0] == 'once':
        slot = _once(when)
        return slot if slot > now else None
    return min(s for s in _around(when, now) if s > now)


def due_slot(task, entry, now):
    """The planned time to run now, or None. However many times were missed, it is one run."""
    if task.get('paused'):
        return None
    entry = entry or {}
    slot = last_slot(task['when'], now)
    if slot is None:
        return None
    last_run = entry.get('last_run')
    if last_run is not None and last_run > now + 24 * HOUR:
        last_run = None    # the clock was wrong then; else the task would be silent until that day
    if task['when'][0] == 'once':
        # its time may well be before kestrel first saw it: the user asked for this one run
        if last_run is not None and last_run >= slot:
            return None
    else:
        since = task.get('created')
        if since is None:
            since = entry.get('first_seen')
        known = [t for t in (last_run, since) if t is not None]
        # a task nobody has seen before has missed nothing yet; note_new_tasks writes down when it was first seen
        if not known or slot <= max(known):
            return None
    if entry.get('last_slot') == slot:
        if entry.get('attempts_for_slot', 0) >= TRIES:
            return None
        tried = entry.get('last_attempt')
        # a try "in the future" was before the clock was set back: ignore it
        if tried is not None and entry.get('status') in ('failed', 'deferred') and 0 <= now - tried < RETRY_AFTER:
            return None
    return slot


def due_tasks(tasks, state, now):
    """[(task, slot)], the longest overdue first."""
    due = [(t, due_slot(t, state.get(t['name']), now)) for t in tasks]
    return sorted((d for d in due if d[1] is not None), key=lambda d: d[1])
