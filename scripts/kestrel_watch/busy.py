"""When not to run: on battery power, or while someone uses Qwen."""
from pathlib import Path

from .fetching import port_up

ENGINE = ('127.0.0.1', 8095)
POWER, PROC = Path('/sys/class/power_supply'), Path('/proc')


def _read(d, f):
    try:
        return (d / f).read_text().strip()
    except OSError:
        return ''


def _supplies():
    try:
        return list(POWER.iterdir())
    except OSError:
        return []


def _batteries(supplies):
    """Batteries of this computer; scope "Device" is a mouse or a headset."""
    return [d for d in supplies if _read(d, 'type') == 'Battery' and _read(d, 'scope') != 'Device']


def on_battery():
    supplies = _supplies()
    if any(_read(d, 'type') != 'Battery' and _read(d, 'online') == '1' for d in supplies):
        return False
    return bool(_batteries(supplies))


def battery_percent():
    """Charge of the fullest battery, or None on mains power or without a battery. 0 when the charge cannot be read: then better not run."""
    if not on_battery():
        return None
    levels = [_read(d, 'capacity') for d in _batteries(_supplies())]
    return max((min(int(x), 100) for x in levels if x.isascii() and x.isdigit()), default=0)


def power_blocked(min_battery, force_battery):
    """Why the power supply is not good enough for a run, or ''."""
    level = None if force_battery else battery_percent()
    if level is None or level >= min_battery:
        return ''
    return f'on battery power with {level}% left (at least {min_battery}% is needed)'


def engine_in_use():
    """Someone uses Qwen, or it is starting. One more reader would slow it down and push that chat out of its cache."""
    if port_up(ENGINE):
        return True
    for p in PROC.glob('[0-9]*'):
        try:
            if (p / 'comm').read_text().strip() == 'kestrel' or b'/qwen4_linux.py\0' in (p / 'cmdline').read_bytes():
                return True
        except OSError:
            pass
    return False


def not_now(args):
    if on_battery() and not args.on_battery:
        return 'on battery power'
    if engine_in_use():
        return 'Qwen is already in use'
    return ''
