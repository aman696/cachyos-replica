"""Host-only tests of engine_gate.verify on fake /proc trees and on a real non-engine process (fail closed)."""
import importlib.util, os, subprocess as sp, sys, tempfile
from pathlib import Path
s = importlib.util.spec_from_file_location('engine_gate', Path(__file__).resolve().parent / 'engine_gate.py'); G = importlib.util.module_from_spec(s); s.loader.exec_module(G)
SRV = ['/x/python3.12', '-I', '-B', '/x/serve/server.py', '--engine', 'strata', '--config', 'c.json', '--host', '127.0.0.1', '--port', '8095', '--offline', '--no-api-key']
LAUNCH = ['python3', '-I', '-B', '/x/scripts/qwen4_linux.py', '--ctx', '131072']
def tree(tmp, procs):
    """procs: pid -> (ppid, argv, env, [(hexaddr, port)])"""
    root = Path(tmp); ino = 1000; rows = []
    for pid, (ppid, argv, env, socks) in procs.items():
        d = root / str(pid); (d / 'fd').mkdir(parents=True); (d / 'net').mkdir()
        (d / 'stat').write_text(f'{pid} (x) S {ppid} 0 0\n'); (d / 'cmdline').write_bytes(b'\0'.join(a.encode() for a in argv) + b'\0')
        (d / 'environ').write_bytes(b'\0'.join(f'{k}={v}'.encode() for k, v in env.items()))
        for i, (addr, port) in enumerate(socks):
            ino += 1; os.symlink(f'socket:[{ino}]', d / 'fd' / str(10 + i))
            rows.append(f'   0: {addr}:{port:04X} 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 {ino} 1')
    for pid in procs:
        (root / str(pid) / 'net' / 'tcp').write_text('  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n' + '\n'.join(r for r in rows if len(r.split()[1]) == 13) + '\n')
        (root / str(pid) / 'net' / 'tcp6').write_text('  sl  local_address\n' + '\n'.join(r for r in rows if len(r.split()[1]) > 13) + '\n')
    return root
good = {100: (1, LAUNCH, {'PATH': '/usr/bin'}, []), 101: (100, SRV, {'STRATA_NO_PATH': '1'}, [('0100007F', 8095)])}
def var(**ch):
    p = {k: (v[0], list(v[1]), dict(v[2]), list(v[3])) for k, v in good.items()}
    for k, f in ch.items(): f(p)
    return p
cases = [
 ('correct engine (offline, loopback)', good, True),
 ('--offline missing', var(a=lambda p: p[101][1].remove('--offline')), False),
 ('--mcp-config present', var(a=lambda p: p[101][1].extend(['--mcp-config', '/x/mcp-web.json'])), False),
 ('--web=1 present', var(a=lambda p: p[101][1].append('--web=1')), False),
 ('bound to 0.0.0.0', var(a=lambda p: p[101][1].__setitem__(p[101][1].index('127.0.0.1'), '0.0.0.0')), False),
 ('socket listening on all addresses', var(a=lambda p: p[101][3].__setitem__(0, ('00000000', 8095))), False),
 ('extra socket on LAN address', var(a=lambda p: p[101][3].append(('0101A8C0', 9000))), False),
 ('nothing listening on 8095', var(a=lambda p: p[101][3].clear()), False),
 ('MCP helper process in tree', var(a=lambda p: p.__setitem__(102, (101, ['node', '/x/mcp-fetch-server.js'], {}, []))), False),
 ('MCP variable in server env', var(a=lambda p: p[101][2].update(STRATA_MCP_CONFIG='/x')), False),
 ('two server processes', var(a=lambda p: p.__setitem__(103, (100, SRV, {}, []))), False),
 ('no server process', var(a=lambda p: p.pop(101)), False),
 ('cmdline unreadable', 'unreadable', False),
]
ok_all = True
for name, procs, want in cases:
    with tempfile.TemporaryDirectory(dir=os.environ.get('TMPDIR')) as t:
        if procs == 'unreadable':
            root = tree(t, good); (root / '101' / 'cmdline').unlink(); (root / '101' / 'cmdline').mkdir()
        else: root = tree(t, procs)
        ok, d = G.verify(100, root)
    good_ = ok == want; ok_all &= good_
    print(('PASS ' if good_ else 'FAIL ') + f'{name:<38} -> {"accepted" if ok else "ABORT: " + "; ".join(d["problems"])[:90]}')
p = sp.Popen(['sleep', '30'])
try: ok, d = G.verify(p.pid)
finally: p.kill(); p.wait()
good_ = not ok; ok_all &= good_
print(('PASS ' if good_ else 'FAIL ') + f'{"real process that is not an engine":<38} -> {"accepted" if ok else "ABORT: " + "; ".join(d["problems"])[:90]}')
# --- llama-server opt-in verifier tests (audit 2026-12-20) ---
LLAMA = ['/opt/llama/llama-server', '-m', 'm.gguf', '--host', '127.0.0.1', '--port', '8095', '--no-webui', '--no-webui-mcp-proxy']
llama_cases = [
    ('llama good (loopback, no-ui, no-mcp)', list(LLAMA), {'PATH': '/usr/bin'}, [('0100007F', 8095)], True),
    ('llama missing --no-webui', [x for x in LLAMA if x != '--no-webui'], {}, [('0100007F', 8095)], False),
    ('llama missing --no-webui-mcp-proxy', [x for x in LLAMA if x != '--no-webui-mcp-proxy'], {}, [('0100007F', 8095)], False),
    ('llama --tools all', LLAMA + ['--tools', 'all'], {}, [('0100007F', 8095)], False),
    ('llama --tools-runtime ssh:x', LLAMA + ['--tools-runtime', 'ssh:x'], {}, [('0100007F', 8095)], False),
    ('llama --allow-unauthenticated-tools', LLAMA + ['--allow-unauthenticated-tools'], {}, [('0100007F', 8095)], False),
    ('llama -ag', LLAMA + ['-ag'], {}, [('0100007F', 8095)], False),
    ('llama --agent', LLAMA + ['--agent'], {}, [('0100007F', 8095)], False),
    ('llama --mcp-servers-config x', LLAMA + ['--mcp-servers-config', '/x.json'], {}, [('0100007F', 8095)], False),
    ('llama --mcp-servers-json {}', LLAMA + ['--mcp-servers-json', '{}'], {}, [('0100007F', 8095)], False),
    ('llama --webui-mcp-proxy', LLAMA + ['--webui-mcp-proxy'], {}, [('0100007F', 8095)], False),
    ('llama --ui-mcp-proxy-allow-private-urls', LLAMA + ['--ui-mcp-proxy-allow-private-urls'], {}, [('0100007F', 8095)], False),
    ('llama --media-path /etc', LLAMA + ['--media-path', '/etc'], {}, [('0100007F', 8095)], False),
    ('llama --path /', LLAMA + ['--path', '/'], {}, [('0100007F', 8095)], False),
    ('llama --host 0.0.0.0', [x if x != '127.0.0.1' else '0.0.0.0' for x in LLAMA], {}, [('00000000', 8095)], False),
    ('llama LLAMA_ARG_TOOLS env', list(LLAMA), {'LLAMA_ARG_TOOLS': 'all'}, [('0100007F', 8095)], False),
    ('llama LLAMA_ARG_STATIC_PATH env', list(LLAMA), {'LLAMA_ARG_STATIC_PATH': '/etc'}, [('0100007F', 8095)], False),
]
for name, argv, env, socks, want in llama_cases:
    with tempfile.TemporaryDirectory(dir=os.environ.get('TMPDIR')) as t:
        root = tree(t, {200: (1, argv, env, socks)})
        ok, d = G.verify_llama_server(200, root)
    g_ = ok == want; ok_all &= g_
    print(('PASS ' if g_ else 'FAIL ') + f'{name:<40} -> {"accepted" if ok else "ABORT: " + "; ".join(d["problems"])[:80]}')
print('GATE UNIT:', 'PASS' if ok_all else 'FAIL'); sys.exit(0 if ok_all else 1)
