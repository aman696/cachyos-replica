"""Guest-side recognisers: turn build/test error output into names of missing things.
Runs in the discovery guest. Only names matching strict patterns leave the guest; log text never does.
Usage: recognize.py STDERR STDOUT MISSING_CMDS_LOG  -> JSON on stdout"""
import json, re, sys
NAME = re.compile(r'^[A-Za-z0-9@][A-Za-z0-9._+/@-]{0,127}$')
NODE_ABS = re.compile(r'^/usr/lib/node_modules/[A-Za-z0-9@._-]+(/[A-Za-z0-9@._-]+)?$')
PATTERNS = [
    ('commands', re.compile(r'(?:^|: )(?:line \d+: )?([A-Za-z0-9._+-]+): command not found')),
    ('commands', re.compile(r'^make(?:\[\d+\])?: ([A-Za-z0-9._+-]+): No such file or directory', re.M)),
    ('commands', re.compile(r"/usr/bin/env: ['‘]([A-Za-z0-9._+-]+)['’]: No such file or directory")),
    ('headers', re.compile(r'fatal error: ([A-Za-z0-9._+/-]+\.h(?:h|pp|xx)?): No such file or directory')),
    ('libraries', re.compile(r'cannot find -l([A-Za-z0-9._+-]+)')),
    ('sonames', re.compile(r'(?:error while loading shared libraries|OSError|ImportError|Error): ([A-Za-z0-9._+-]+\.so[0-9.]*): cannot open shared object file')),
    ('python_modules', re.compile(r"ModuleNotFoundError: No module named '([A-Za-z0-9_.]+)'")),
    ('node_modules', re.compile(r"Error: Cannot find module '((?:@[A-Za-z0-9._-]+/)?[A-Za-z0-9._-]+|/usr/lib/node_modules/[A-Za-z0-9@._/-]+)'")),
    ('pkgconfig', re.compile(r"Package '?([A-Za-z0-9._+-]+)'?,? (?:was )?not found")),
]
out = {k: set() for k, _ in PATTERNS}
text = ''
for p in sys.argv[1:3]:
    try: text += open(p, errors='replace').read()[-4 * 2**20:] + '\n'
    except OSError: pass
for kind, rx in PATTERNS:
    for m in rx.finditer(text):
        n = m.group(1)
        if kind == 'python_modules': n = n.split('.')[0]
        if (NAME.match(n) or (kind == 'node_modules' and NODE_ABS.match(n))) and '..' not in n.split('/'): out[kind].add(n)
try:
    for line in open(sys.argv[3]):
        n = line.strip()
        if NAME.match(n) and '/' not in n: out['commands'].add(n)
except OSError: pass
print(json.dumps({k: sorted(v)[:200] for k, v in out.items()}, sort_keys=True))
