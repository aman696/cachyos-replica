"""Folders cachy uses (some can be set with CACHY_* variables), the name rules every part shares, and the error shown to the user."""
import os, re
from pathlib import Path

HERE = Path(__file__).resolve().parent.parent      # vm/
TOP = HERE.parent
HOME = Path(os.environ.get('CACHY_HOME', '/mnt/shared/AI/vm/cachy-sessions'))
VM_ROOT = Path(os.environ.get('CACHY_IMAGES', '/mnt/shared/AI/vm/cachy-m3'))
TRUST = Path(os.environ.get('CACHY_TRUST', Path.home() / 'cachyos-replica' / 'trust' / 'base-images.json'))   # btrfs /home, read-only
RUNTIME = Path(os.environ.get('XDG_RUNTIME_DIR', f'/run/user/{os.getuid()}')) / 'cachy'
CACHE = Path(os.environ.get('XDG_CACHE_HOME', Path.home() / '.cache')) / 'cachy'
KERNEL = Path('/boot/vmlinuz-linux-cachyos')
NAME_RE = re.compile(r'[a-z0-9][a-z0-9-]{0,23}')
FILE_NAME = re.compile(r'[A-Za-z0-9._+@-]+(/[A-Za-z0-9._+@-]+)*')

class CachyError(Exception): pass
