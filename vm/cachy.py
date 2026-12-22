#!/usr/bin/env python3
"""cachy: disposable CachyOS KVM sessions for agents.
OS changes vanish at every stop; the workspace disk, explicitly imported files and conversation history persist.
No shared folders, no network card, no GPU. Model access (optional) only through the restricted relay to a verified offline engine.
network = "internet" (opt-in) gives an HTTP(S) proxy whose only exit is a host filter that dials through Cloudflare WARP
(network = "tor": through the local Tor service instead, .onion allowed, own circuits per session):
public sites on ports 80/443 only, never the LAN or the host, no connection at all unless WARP is verified (net/netproxy.py).

  cachy create MANIFEST.toml        cachy start NAME [--attach]     cachy stop NAME [--force]
  cachy resume NAME                 cachy shell NAME                cachy exec NAME -- CMD...
  cachy checkpoint NAME [-m LABEL]  cachy rollback NAME ID [--history]
  cachy import NAME PATH... [--to DIR]   cachy export NAME PATH... --out DIR [--force]
  cachy list    cachy status NAME [--measure SECONDS]    cachy history NAME [--transcript]    cachy destroy NAME [--yes]
"""
import argparse, sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))   # python -I leaves the script's folder out
from launcher import commands, reports
from launcher.settings import CachyError
from launcher.supervisor import supervise

VERSION = '1.0.0'
COMMANDS = {
    'create': commands.cmd_create, 'start': commands.cmd_start, 'stop': commands.cmd_stop, 'resume': commands.cmd_resume,
    'shell': commands.cmd_shell, 'exec': commands.cmd_exec, 'checkpoint': commands.cmd_checkpoint, 'rollback': commands.cmd_rollback,
    'import': commands.cmd_import, 'export': commands.cmd_export, 'destroy': commands.cmd_destroy,
    'list': reports.cmd_list, 'status': reports.cmd_status, 'history': reports.cmd_history,
}

def main(argv=None):
    p = argparse.ArgumentParser(prog='cachy', description=__doc__.split('\n')[1])
    p.add_argument('--version', action='version', version=f'cachy {VERSION}')
    sub = p.add_subparsers(dest='cmd', required=True)
    x = sub.add_parser('create', help='create a session from a manifest'); x.add_argument('manifest'); x.add_argument('--name')
    x = sub.add_parser('start', help='boot a session'); x.add_argument('name'); x.add_argument('--attach', action='store_true')
    x = sub.add_parser('stop', help='stop cleanly (saves history)'); x.add_argument('name'); x.add_argument('--force', action='store_true')
    x = sub.add_parser('resume', help='start if needed and open the terminal'); x.add_argument('name')
    x = sub.add_parser('shell', help='interactive terminal (Ctrl-] detaches)'); x.add_argument('name')
    x = sub.add_parser('exec', help='run a command in /workspace'); x.add_argument('name'); x.add_argument('--timeout', type=int, default=600); x.add_argument('command', nargs=argparse.REMAINDER)
    x = sub.add_parser('checkpoint', help='save workspace and history'); x.add_argument('name'); x.add_argument('-m')
    x = sub.add_parser('rollback', help='restore a checkpoint (stopped sessions)'); x.add_argument('name'); x.add_argument('id'); x.add_argument('--history', action='store_true')
    x = sub.add_parser('import', help='stage explicitly chosen host files'); x.add_argument('name'); x.add_argument('paths', nargs='+'); x.add_argument('--to')
    x = sub.add_parser('export', help='copy chosen workspace files out'); x.add_argument('name'); x.add_argument('paths', nargs='+'); x.add_argument('--out', required=True); x.add_argument('--force', action='store_true')
    sub.add_parser('list', help='list sessions')
    x = sub.add_parser('status', help='state, storage, idle cost'); x.add_argument('name'); x.add_argument('--measure', type=float); x.add_argument('--json', action='store_true')
    x = sub.add_parser('history', help='conversation history (host copy)'); x.add_argument('name'); x.add_argument('--transcript', action='store_true')
    x = sub.add_parser('destroy', help='delete a session'); x.add_argument('name'); x.add_argument('--yes', action='store_true'); x.add_argument('--force', action='store_true')
    x = sub.add_parser('_supervise'); x.add_argument('name'); x.add_argument('--helper', action='store_true')
    a = p.parse_args(argv)
    if a.cmd == '_supervise': return supervise(a.name, a.helper)
    try:
        return COMMANDS[a.cmd](a) or 0
    except CachyError as e:
        print(f'cachy: {e}', file=sys.stderr); return 2

if __name__ == '__main__':
    sys.exit(main())
