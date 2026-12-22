"""When not to run: on battery power, or while someone uses Qwen."""
from pathlib import Path

from .fetching import port_up

ENGINE = ('127.0.0.1', 8095)
POWER, PROC = Path('/sys/class/power_supply'), Path('/proc')


def on_battery():
    def read(d, f):
        try:
            return (d / f).read_text().strip()
        except OSError:
            return ''
    try:
        supplies = list(POWER.iterdir())
    except OSError:
        return False
    if any(read(d, 'type') != 'Battery' and read(d, 'online') == '1' for d in supplies):
        return False
    return any(read(d, 'type') == 'Battery' and read(d, 'scope') != 'Device' for d in supplies)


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
