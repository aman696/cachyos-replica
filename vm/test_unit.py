"""Host-only tests for cachy: manifest validation, explicit import selection, export stream parser, safe export writes."""
import base64, hashlib, importlib.util, io, json, os, subprocess as sp, sys, tempfile, time
from pathlib import Path
here = Path(__file__).resolve().parent
tmp = Path(tempfile.mkdtemp(prefix='cachy-unit-', dir=os.environ.get('TMPDIR', '/tmp')))
os.environ['CACHY_HOME'] = str(tmp / 'home')
s = importlib.util.spec_from_file_location('cachy', here / 'cachy.py'); s.loader.exec_module(importlib.util.module_from_spec(s))   # puts vm/ on sys.path
from launcher import commands, exports, imports, session, settings
from launcher.gated_relay import make_gated_relay
from launcher.manifest import load_manifest
from launcher.supervisor import Supervisor
ok_all = True
def check(name, cond, detail=''):
    global ok_all
    ok_all &= bool(cond); print(('PASS ' if cond else 'FAIL ') + name + (f'  [{detail}]' if detail and not cond else ''))

def manifest(text):
    p = tmp / 'm.toml'; p.write_text(text); return p
def refused(text):
    try: load_manifest(manifest(text)); return None
    except settings.CachyError as e: return str(e)

good = 'name = "demo"\nbase = "base-20261216"\ncpus = 2\nmemory = "1024M"\nstorage = "1G"\n'
cfg = load_manifest(manifest(good))
check('valid manifest accepted with defaults', cfg['os_overlay'] == '1024M' and cfg['model'] is False and cfg['network'] == 'none' and cfg['import_to'] == '/workspace/import')
check('network = "internet" accepted', load_manifest(manifest(good + 'network = "internet"\n'))['network'] == 'internet')
check('network = "tor" accepted', load_manifest(manifest(good + 'network = "tor"\n'))['network'] == 'tor')
for label, text, want in [
    ('unknown key', good + 'gpu = true\n', 'unknown key'),
    ('layers (removed feature)', good + 'layers = ["rust@0123456789abcdef"]\n', "unknown key(s) ['layers']"),
    ('empty layers list', good + 'layers = []\n', "unknown key(s) ['layers']"),
    ('bad name', good.replace('"demo"', '"Demo!"'), 'name'),
    ('untrusted base', good.replace('base-20261216"', 'ubuntu"'), 'base'),
    ('pi image used as base', good.replace('base-20261216"', 'pi-0.73.1"'), 'base'),
    ('untrusted extra disk', good + 'disks = ["evil"]\n', 'disks'),
    ('cpus 0', good.replace('cpus = 2', 'cpus = 0'), 'cpus'),
    ('cpus = all host cores', good.replace('cpus = 2', f'cpus = {os.cpu_count()}'), 'cpus'),
    ('memory over half of host RAM', good.replace('"1024M"', '"512G"'), 'memory'),
    ('memory 64M', good.replace('"1024M"', '"64M"'), 'memory'),
    ('storage 100G', good.replace('"1G"', '"100G"'), 'storage'),
    ('size without unit', good.replace('"1G"', '"1000"'), 'storage'),
    ('model without pi disk', good + 'model = true\n', 'pi-'),
    ('import.to outside workspace', good + '[import]\nto = "/etc"\n', 'import.to'),
    ('import.to with ..', good + '[import]\nto = "/workspace/../etc"\n', 'import.to'),
    ('env sets LD_PRELOAD', good + '[env]\nLD_PRELOAD = "/x.so"\n', 'env'),
    ('env lowercase key', good + '[env]\nfoo = "1"\n', 'env'),
    ('setup not a list', good + 'setup = "rm -rf /"\n', 'setup'),
    ('network = lan', good + 'network = "lan"\n', 'network'),
    ('network = true', good + 'network = true\n', 'network'),
    ('serve = 80', good + 'serve = 80\n', 'serve'),
    ('services without network', good + 'services = ["searxng"]\n', 'services'),
    ('services bad name', good + 'network = "tor"\nservices = ["../x"]\n', 'services'),
    ('env sets https_proxy', good + '[env]\nHTTPS_PROXY = "http://evil:1"\n', 'proxy'),
]:
    r = refused(text); check(f'manifest refused: {label}', r and want in r, r)

# session state saved by versions that had the layers feature
def saved(name, **extra):
    d = settings.HOME / name; d.mkdir(parents=True)
    (d / 'session.json').write_text(json.dumps(dict(cfg, name=name, **extra))); return session.Session(name)
session.RUNTIME = commands.RUNTIME = tmp / 'run'; spawned = []
real_popen, real_wait = sp.Popen, commands.wait_state
sp.Popen = lambda argv, **kw: spawned.append(argv[-1]); commands.wait_state = lambda *a: {'state': 'running'}
old = saved('old-empty', layers=[])
check('saved config with an empty layers list loads and starts', Supervisor('old-empty', False).cfg['layers'] == [] and commands.start(old) == {'state': 'running'} and spawned == ['old-empty'], spawned)
used = saved('old-used', layers=['rust@0123456789abcdef'])
try: commands.start(used); why = ''
except settings.CachyError as e: why = str(e)
check('saved config that used layers is refused, not started without them', 'layer' in why and spawned == ['old-empty'], why)
commands.wait_state = real_wait
def failing_start(name, write_state):
    sess = saved(name); state = commands.RUNTIME / name / 'state.json'
    code = f"import json, os; open({str(state)!r}, 'w').write(json.dumps(dict(state='failed', error='bad image hash', supervisor_pid=os.getpid())))" if write_state else ''
    sp.Popen = lambda argv, **kw: real_popen([sys.executable, '-I', '-c', code])
    t0 = time.monotonic()
    try: commands.start(sess); return '', 0
    except settings.CachyError as e: return str(e), time.monotonic() - t0
why, took = failing_start('bad-image', True)
check('a failed start is reported at once, with the reason', 'bad image hash' in why and took < 10, (why, took))
why, took = failing_start('dies', False)
check('a supervisor that dies without a word is noticed too', 'ended early' in why and took < 10, (why, took))
sp.Popen = real_popen
check('relay and engine gate load from vm/relay', make_gated_relay().__name__ == 'GatedRelay')

# environment overrides
env = {'CACHY_HOME': '/x/home', 'CACHY_IMAGES': '/x/images', 'CACHY_TRUST': '/x/trust.json'}
code = f"import importlib.util as u; s = u.spec_from_file_location('c', {str(here / 'cachy.py')!r}); c = u.module_from_spec(s); s.loader.exec_module(c); from launcher import settings as c; print(c.HOME, c.VM_ROOT, c.TRUST)"
def paths(**e): return sp.run([sys.executable, '-I', '-B', '-c', code], env={'HOME': '/h', **e}, capture_output=True, text=True).stdout.split()
check('CACHY_HOME, CACHY_IMAGES and CACHY_TRUST override the default folders', paths(**env) == list(env.values()), paths(**env))
check('default folders unchanged', paths() == ['/mnt/shared/AI/vm/cachy-sessions', '/mnt/shared/AI/vm/cachy-m3', '/h/cachyos-replica/trust/base-images.json'], paths())

# explicit imports
src = tmp / 'src'; (src / 'proj' / 'sub').mkdir(parents=True)
(src / 'proj' / 'a.c').write_text('int main(){return 0;}\n'); (src / 'proj' / 'sub' / 'b.txt').write_text('b\n')
(src / 'proj' / '.env').write_text('TOKEN=secret\n'); os.symlink('/etc/passwd', src / 'proj' / 'link'); os.symlink(src / 'proj', src / 'dirlink')
(src / 'proj' / 'server.key').write_text('k'); (src / 'one.txt').write_text('1\n')
fake_ssh = tmp / 'fakehome' / '.ssh'; fake_ssh.mkdir(parents=True); (fake_ssh / 'config').write_text('x')
plan, ref, total = imports.plan_import([str(src / 'proj'), str(src / 'one.txt'), str(src / 'dirlink'), str(fake_ssh / 'config'),
                                  str(src / 'missing'), '/proc/self/environ', str(Path.home() / '.pi' / 'agent' / 'auth.json')])
rels = sorted(r for _, r in plan); why = {Path(p).name: w for p, w in ref}
check('directory import keeps only safe regular files', rels == ['one.txt', 'proj/a.c', 'proj/sub/b.txt'], rels)
check('.env inside a chosen directory refused', '.env' in why and 'credentials' in why['.env'])
check('*.key refused', 'server.key' in why)
check('symlink inside directory refused', 'link' in why)
check('symlink given directly refused', 'dirlink' in why and 'symlink' in why['dirlink'])
check('~/.ssh path refused', 'config' in why and 'credentials' in why['config'])
check('missing path reported', 'missing' in why)
check('/proc refused', 'environ' in why)
check('Pi auth.json refused (never read)', 'auth.json' in why, why.get('auth.json'))
sd = tmp / 'sess'; sd.mkdir()
staged, ref2 = imports.stage_import(sd, [str(src / 'proj' / 'a.c')], '/workspace/code')
mf = (sd / 'imports' / 'pending' / 'manifest.tsv').read_text()
check('staged import lands under the chosen folder with its hash', mf == f'{hashlib.sha256(b"int main(){return 0;}\n").hexdigest()}\tcode/a.c\n', mf)
staged, ref2 = imports.stage_import(sd, [str(src / 'proj' / 'a.c')], '/workspace/code')
check('the same file is not staged twice', not staged and ref2 and 'already staged' in ref2[0][1])

# export stream parser
def stream(nonce, rid, files, refused=(), header=None, tamper=None):
    out = io.BytesIO(); w = out.write
    w((header or f'XFER v1 session={nonce} id={rid} kind=ws\n').encode())
    for name, data in files:
        h = hashlib.sha256(data).hexdigest()
        w(f'FILE {name} {len(data)} {h}\n'.encode()); b = base64.b64encode(data if tamper != name else data[::-1] + b'x')
        for i in range(0, len(b), 76): w(b[i:i + 76] + b'\n')
        w(b'ENDFILE\n')
    for n, r in refused: w(f'REFUSED {base64.b64encode(n.encode()).decode()} {r}\n'.encode())
    w(f'END {len(files)} {len(refused)}\n'.encode()); out.seek(0); return out
def parse(st, rid=5, nonce='abcd'):
    p = exports.XferParser(nonce, tmp / f'stage{os.urandom(3).hex()}'); p.feed_forever(st); return p.done.get(rid) or p.done.get(None)
r = parse(stream('abcd', 5, [('src/a.c', b'x' * 1000), ('b.txt', b'')], [('../etc/passwd', 'path_outside')]))
check('valid export stream parsed', r and not r.get('error') and set(r['files']) == {'src/a.c', 'b.txt'} and r['refused'] == [('../etc/passwd', 'path outside')], r)
for label, st in [
    ('wrong session nonce', stream('ffff', 5, [('a', b'1')])),
    ('path with ..', stream('abcd', 5, [('../x', b'1')])),
    ('absolute path', stream('abcd', 5, [('/etc/x', b'1')])),
    ('hash mismatch', stream('abcd', 5, [('a', b'hello')], tamper='a')),
    ('kind not allowed', stream('abcd', 5, [('a', b'1')], header='XFER v1 session=abcd id=5 kind=root\n')),
    ('duplicate file', stream('abcd', 5, [('a', b'1'), ('a', b'2')])),
]:
    r = parse(st); check(f'export stream refused: {label}', r and r.get('error'), r)
big = io.BytesIO(f'XFER v1 session=abcd id=5 kind=ws\nFILE big {exports.EXPORT_MAX_FILE + 1} {"0" * 64}\n'.encode())
r = parse(big); check('export stream refused: declared size over cap', r and r.get('error') and 'cap' in r['error'], r)

for n, ok in [(exports.EXPORT_MAX_FILES, True), (exports.EXPORT_MAX_FILES + 1, False)]:
    r = parse(stream('abcd', 5, [(f'd/{i}', b'') for i in range(n)]))
    check(f'export stream with {n} empty files: {"kept" if ok else "refused"}', r and (not r.get('error') and len(r['files']) == n if ok else 'more than 2048 files' in r['error']), str(r)[:200])
for n, ok in [(exports.EXPORT_MAX_REFUSED, True), (exports.EXPORT_MAX_REFUSED + 1, False)]:
    r = parse(stream('abcd', 5, [], [('x', 'symlink')] * n))
    check(f'export stream with {n} refusals: {"kept" if ok else "refused"}', r and (not r.get('error') and len(r['refused']) == n if ok else 'more than 512 refused' in r['error']), str(r)[:200])
many = tmp / 'many'; many.mkdir()
for i in range(2600): (many / f'f{i:04}').touch()
sp.run([sys.executable, '-I', '-B', str(here / 'xfer.py'), str(tmp / 'port'), 'abcd', '5', 'ws', str(many), '*'], check=True)
r = parse(io.BytesIO((tmp / 'port').read_bytes()))
check('a folder over the caps still gives an export the host accepts', r and not r.get('error') and len(r['files']) == 2000 and len(r['refused']) == 501 and r['refused'][-1] == ('(100 more)', 'not listed'), str(r)[-200:])

# writing exports to the user's folder
sdir = tmp / 'xsrc'; (sdir / 'd').mkdir(parents=True); (sdir / 'd' / 'f.txt').write_text('new'); (sdir / 'g.txt').write_text('g')
out = tmp / 'out'; out.mkdir(); os.symlink('/tmp', out / 'd'); (out / 'g.txt').write_text('old')
w, rf = exports.write_exports(sdir, ['d/f.txt', 'g.txt'], out, force=False)
check('export never writes through a symlinked folder', any(n == 'd/f.txt' and 'symlink' in why for n, why in rf), rf)
check('export does not overwrite without --force', (out / 'g.txt').read_text() == 'old' and any(n == 'g.txt' for n, _ in rf))
w, rf = exports.write_exports(sdir, ['g.txt'], out, force=True)
check('export overwrites with --force', (out / 'g.txt').read_text() == 'g')
os.symlink('/etc/hostname', out / 'h.txt'); (sdir / 'h.txt').write_text('h')
w, rf = exports.write_exports(sdir, ['h.txt'], out, force=True)
check('export does not follow a symlink at the destination', rf and Path('/etc/hostname').read_text() != 'h', rf)

# history store
hd = tmp / 'hs'; hd.mkdir()
session.store_history(hd, {'s1.jsonl': b'{"a":1}\n{"b":2}\n', 'bad name.jsonl': b'{}\n'})
check('history stored; unsafe names skipped', sorted(p.name for p in (hd / 'history').iterdir()) == ['s1.jsonl'])
try: session.store_history(hd, {'s2.jsonl': b'not json\n'}); stored = True
except ValueError: stored = False
check('history that is not JSON lines is refused and the old copy kept', not stored and (hd / 'history' / 's1.jsonl').exists())
check('qemu_matches_session matches exact -append token', commands.qemu_matches_session(['/usr/bin/qemu-system-x86_64', '-append', 'console=ttyS0 cachy.name=web cachy.overlay=1g'], 'web'))
check('qemu_matches_session rejects prefix web vs web-2', not commands.qemu_matches_session(['/usr/bin/qemu-system-x86_64', '-append', 'console=ttyS0 cachy.name=web-2 cachy.overlay=1g'], 'web'))
check('qemu_matches_session rejects non-qemu process', not commands.qemu_matches_session(['/usr/bin/python3', '-append', 'cachy.name=web'], 'web'))
print('CACHY UNIT:', 'PASS' if ok_all else 'FAIL'); sys.exit(0 if ok_all else 1)
