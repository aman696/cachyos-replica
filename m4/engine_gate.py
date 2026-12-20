"""M4.3: fail-closed check that the host Strata engine started by us runs with host MCP off.
verify(launcher_pid) -> (ok, details). Anything unexpected or unreadable counts as a failure."""
import os, re
from pathlib import Path

FORBIDDEN_ARGS = ('--mcp-config', '--mcp', '--web', '--tools-config', '--allow-remote')
FORBIDDEN_LLAMA_ARGS = (
    '--mcp', '--mcp-config', '--mcp-servers-config', '--mcp-servers-json',
    '--tools', '--tools-config', '--tools-runtime', '--allow-unauthenticated-tools',
    '-ag', '--agent', '--ui-agent',
    '--webui', '--ui', '--webui-mcp-proxy', '--ui-mcp-proxy', '--ui-mcp-proxy-allow-private-urls',
    '--media-path', '--path', '--api-key-file', '--allow-remote', '--web',
)
FORBIDDEN_LLAMA_ENV = re.compile(r'^(LLAMA_ARG_(TOOLS|AGENT|MCP|UI_MCP_PROXY|UI_AGENT|ALLOW_UNAUTHENTICATED_TOOLS|MEDIA_PATH|STATIC_PATH)|.*MCP.*)', re.I)
LOOPBACK = {'0100007F', '00000000000000000000000001000000'}   # 127.0.0.1, ::1 as in /proc/net/tcp{,6}

def _children(proc):
    kids = {}
    for st in proc.glob('[0-9]*/stat'):
        try:
            f = st.read_text().rsplit(')', 1)[1].split()
            kids.setdefault(int(f[1]), []).append(int(st.parent.name))
        except (OSError, IndexError, ValueError):
            continue
    return kids

def descendants(root, proc):
    kids, out, todo = _children(proc), [], [root]
    while todo:
        x = todo.pop(); out.append(x); todo += kids.get(x, [])
    return out

def _cmd(proc, pid):
    return (proc / str(pid) / 'cmdline').read_bytes().split(b'\0')

def _listening(proc, pids):
    """[(pid, hex_addr, port)] for LISTEN sockets owned by pids."""
    inodes = {}
    for pid in pids:
        fd = proc / str(pid) / 'fd'
        try:
            for l in fd.iterdir():
                try:
                    m = re.fullmatch(r'socket:\[(\d+)\]', os.readlink(l))
                    if m: inodes[m.group(1)] = pid
                except OSError:
                    continue
        except OSError:
            continue
    out = []
    for pid in pids[:1] or []:
        for tab in ('tcp', 'tcp6'):
            p = proc / str(pid) / 'net' / tab
            if not p.exists(): continue
            for line in p.read_text().splitlines()[1:]:
                f = line.split()
                if len(f) < 10: continue
                if f[3] == '0A' and f[9] in inodes:
                    addr, port = f[1].split(':')
                    out.append((inodes[f[9]], addr, int(port, 16)))
    return out

def verify(launcher_pid, proc_root='/proc', port=8095):
    proc = Path(proc_root)
    d = {'launcher_pid': launcher_pid, 'servers': [], 'problems': []}
    try:
        pids = descendants(launcher_pid, proc)
        if len(pids) < 2: d['problems'].append('launcher has no child processes')
        cmds = {}
        for pid in pids:
            try: cmds[pid] = [a.decode('utf-8', 'replace') for a in _cmd(proc, pid) if a]
            except OSError: d['problems'].append(f'cannot read cmdline of {pid}')
        servers = {p: c for p, c in cmds.items() if any(a.endswith('serve/server.py') for a in c)}
        d['servers'] = [' '.join(c)[:400] for c in servers.values()]
        if len(servers) != 1: d['problems'].append(f'expected exactly 1 Strata server process, found {len(servers)}')
        for pid, c in servers.items():
            if '--offline' not in c: d['problems'].append('server lacks --offline')
            bad = [a for a in c if a.split('=')[0] in FORBIDDEN_ARGS]
            if bad: d['problems'].append(f'server has forbidden args {bad}')
            if '--host' not in c or c[c.index('--host') + 1] != '127.0.0.1': d['problems'].append('server not bound to --host 127.0.0.1')
            try:
                env = (proc / str(pid) / 'environ').read_bytes().split(b'\0')
                mcp_env = [e.split(b'=')[0].decode('utf-8', 'replace') for e in env if re.match(rb'[^=]*MCP', e.split(b'=')[0], re.I)]
                if mcp_env: d['problems'].append(f'server environment has MCP variables {mcp_env}')
            except OSError: d['problems'].append('cannot read server environment')
        mcp_procs = [p for p, c in cmds.items() if any(re.search(r'mcp', a, re.I) for a in c)]
        if mcp_procs: d['problems'].append(f'MCP-like processes in the engine tree: {mcp_procs}')
        socks = _listening(proc, list(servers) + [p for p in pids if p not in servers])
        d['listening'] = [f'{p} {a}:{port_}' for p, a, port_ in socks]
        if not any(port_ == port for _, _, port_ in socks): d['problems'].append(f'no engine socket listening on port {port}')
        wide = [x for x in socks if x[1] not in LOOPBACK]
        if wide: d['problems'].append(f'engine listens beyond loopback: {wide}')
    except Exception as e:                       # fail closed
        d['problems'].append(f'verification error: {type(e).__name__}: {e}')
    return not d['problems'], d

def listener_pid(port, proc_root='/proc'):
    """pid of the (same-user) process listening on 127.0.0.1/::1:port, or None. Fails closed on doubt."""
    proc = Path(proc_root); inodes = set()
    for tab in ('tcp', 'tcp6'):
        p = proc / 'self' / 'net' / tab
        if not p.exists(): continue
        for line in p.read_text().splitlines()[1:]:
            f = line.split()
            if len(f) >= 10 and f[3] == '0A' and int(f[1].split(':')[1], 16) == port: inodes.add(f[9])
    if not inodes: return None
    owners = set()
    for fd in proc.glob('[0-9]*/fd/*'):
        try: t = os.readlink(fd)
        except OSError: continue
        m = re.fullmatch(r'socket:\[(\d+)\]', t)
        if m and m.group(1) in inodes: owners.add(int(fd.parent.parent.name))
    return min(owners) if owners else None

def verify_llama_server(pid, proc_root='/proc', port=8095):
    """Opt-in verification for local llama-server (CACHY_ALLOW_LLAMA_SERVER=1): loopback-only, UI & MCP proxy off, no tools/agent/media/path."""
    proc = Path(proc_root)
    d = {'llama_pid': pid, 'problems': []}
    try:
        c = [a.decode('utf-8', 'replace') for a in _cmd(proc, pid) if a]
        if not c or Path(c[0]).name != 'llama-server':
            d['problems'].append('process is not llama-server')
        if '--no-webui' not in c and '--no-ui' not in c:
            d['problems'].append('llama-server lacks --no-webui / --no-ui')
        if '--no-webui-mcp-proxy' not in c and '--no-ui-mcp-proxy' not in c:
            d['problems'].append('llama-server lacks --no-webui-mcp-proxy / --no-ui-mcp-proxy')
        if '--host' not in c or c.index('--host') + 1 >= len(c) or c[c.index('--host') + 1] != '127.0.0.1':
            d['problems'].append('llama-server not bound to --host 127.0.0.1')
        bad = [a for a in c if a.split('=')[0] in FORBIDDEN_LLAMA_ARGS or a.split('=')[0].startswith('--mcp')]
        if bad:
            d['problems'].append(f'llama-server has forbidden args {bad}')
        try:
            env = (proc / str(pid) / 'environ').read_bytes().split(b'\0')
            bad_env = [e.split(b'=')[0].decode('utf-8', 'replace') for e in env if e and FORBIDDEN_LLAMA_ENV.match(e.split(b'=')[0].decode('utf-8', 'replace'))]
            if bad_env:
                d['problems'].append(f'llama-server environment has forbidden variables {bad_env}')
        except OSError:
            d['problems'].append('cannot read llama-server environment')
        socks = _listening(proc, [pid])
        if not any(port_ == port for _, _, port_ in socks):
            d['problems'].append(f'no llama-server socket listening on port {port}')
        wide = [x for x in socks if x[1] not in LOOPBACK]
        if wide:
            d['problems'].append(f'llama-server listens beyond loopback: {wide}')
    except Exception as e:
        d['problems'].append(f'verification error: {type(e).__name__}: {e}')
    return not d['problems'], d

_UNSET = object()

def verify_port(port=8095, proc_root='/proc', pid=_UNSET):
    """Find whoever serves the port (or reuse pre-fetched `pid`, including None, to avoid double /proc FD scan);
    it must be a Strata server.py started by a launcher, passing verify()
    (or, only when CACHY_ALLOW_LLAMA_SERVER=1, a loopback-only --no-webui llama-server)."""
    proc = Path(proc_root)
    if pid is _UNSET:
        pid = listener_pid(port, proc_root)
    if pid is None: return False, {'problems': [f'nothing (owned by this user) listens on port {port}']}
    if os.environ.get('CACHY_ALLOW_LLAMA_SERVER') == '1':
        try: c0 = [a.decode('utf-8', 'replace') for a in _cmd(proc, pid) if a]
        except OSError: c0 = []
        if c0 and Path(c0[0]).name == 'llama-server':
            return verify_llama_server(pid, proc_root, port)
    cur = pid
    for _ in range(4):                               # the listener may be an engine child of server.py
        try: c = [a.decode('utf-8', 'replace') for a in _cmd(proc, cur) if a]
        except OSError: return False, {'problems': [f'cannot read process {cur}']}
        if any(a.endswith('serve/server.py') for a in c):
            try:
                ppid = int((proc / str(cur) / 'stat').read_text().rsplit(')', 1)[1].split()[1])
            except (OSError, IndexError, ValueError):
                return False, {'problems': [f'cannot read stat of {cur}']}
            return verify(ppid, proc_root, port)
        try:
            cur = int((proc / str(cur) / 'stat').read_text().rsplit(')', 1)[1].split()[1])
        except (OSError, IndexError, ValueError):
            break
        if cur <= 1: break
    return False, {'problems': [f'process {pid} on port {port} is not a Strata server']}
