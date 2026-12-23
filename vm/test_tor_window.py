"""Host-only tests for the Tor window: no KVM, no image, no Tor. The checks of cachy-tor, its clean-up, the guest's SOCKS5 front,
the launcher's sealed profile, the RFB test client and the image builder's archive handling."""
import importlib.util, io, json, os, socket, struct, sys, tarfile, tempfile, threading, zlib
from pathlib import Path
here = Path(__file__).resolve().parent
tmp = Path(tempfile.mkdtemp(prefix='torwin-unit-', dir=os.environ.get('TMPDIR', '/tmp')))
os.environ['XDG_RUNTIME_DIR'] = str(tmp / 'run'); (tmp / 'run').mkdir()
os.environ.setdefault('CACHY_TRUST', str(here.parent / 'trust' / 'base-images.example.json'))
def load(name, path):
    s = importlib.util.spec_from_file_location(name, here / path); m = importlib.util.module_from_spec(s); s.loader.exec_module(m); return m
T, G, R, B = load('cachy_tor', 'cachy_tor.py'), load('torwin', 'torwin/guest.py'), load('rfb', 'torwin/rfb.py'), load('build', 'images/build_tor_image.py')
from launcher import initramfs, manifest, settings, supervisor
ok_all = True
def check(name, cond, detail=''):
    global ok_all
    ok_all &= bool(cond); print(('PASS ' if cond else 'FAIL ') + name + (f'  [{detail}]' if detail and not cond else ''))
def raises(exc, f, *a):
    try: f(*a); return None
    except exc as e: return str(e) or exc.__name__

# ------------------------------------------------------------------ addresses, sizes, memory
ONION = 'http://2gzyxa5ihm7nsggfxnu52rck2vv4rvmdlkiu3zzui5du4xyclen53wid.onion/'
for u in (ONION, 'https://check.torproject.org/', 'http://example.org:80/a?b=%20c&d=$(x)#y', 'HTTPS://check.torproject.org:443', 'https://' + 'a.org/'.ljust(2040, 'x')):
    check(f'address allowed: {u[:50]}', T.check_url(u) == u and G.valid_url(u) == (not u.startswith('HTTPS')))
for u in ('', None, 5, 'ftp://a.org/', 'file:///etc/passwd', 'about:config', 'javascript:alert(1)', 'http:a.org', '//a.org', 'http://user@a.org/', 'http://a:b@a.org/', 'http://a.org:8080/',
          'http://a.org:99999/', 'http://a.org/\n-new-window', 'http://a.org/ b', 'http://a.org/\x7f', 'http://a\\@b.org/', 'http://ä.org/', 'https://' + 'a.org/'.ljust(2041, 'x'),
          'http://127.0.0.1/', 'http://192.168.1.1/', 'http://router.lan/', 'http://[::1]/', 'http://short.onion/', 'http:///x', '-profile', ' http://a.org/'):
    check(f'address refused: {str(u)[:40]!r}', raises(settings.CachyError, T.check_url, u))
check('size is read, limited and even', [T.parse_size(x) for x in ('1280x800', '101x9999', '801x601')] == [(1280, 800), (640, 1600), (800, 600)])
check('bad sizes refused', all(raises(T.argparse.ArgumentTypeError, T.parse_size, x) for x in ('1280', '0x0', '1280x800;id', '-1x5')))
need = T.MEMORY_MB + T.OVERHEAD_MB + T.SPARE_MB
check('start refused when 1.5 GiB would not stay free', T.memory_problem(need) is None and 'memory' in T.memory_problem(need - 1) and T.SPARE_MB == 1536)
check('MemAvailable is read', T.mem_available_mb('MemTotal: 9 kB\nMemAvailable:   2048000 kB\n') == 2000)

# ------------------------------------------------------------------ whose processes and folders are cleaned up
N1, N2 = 'torwin-0123abcd', 'torwin-ffffffff'
q = ['/usr/bin/qemu-system-x86_64', '-append', f'console=ttyS0 cachy.name={N1} x=1']
check('our VM and our supervisor are recognised', T.owner(q) == N1 and T.owner(['systemd-run', '--user'] + q) == N1 and T.owner(['python3', '-I', '/x/vm/cachy.py', '_supervise', N2, '']) == N2)
for argv in (['/usr/bin/qemu-system-x86_64', '-append', 'cachy.name=scout-1'], ['/usr/bin/qemu-system-x86_64', '-append', f'cachy.name={N1}-x'], ['/usr/bin/qemu-system-x86_64', f'cachy.name={N1}'],
             ['python3', '/x/cachy.py', '_supervise', 'searxng'], ['python3', '/x/other.py', '_supervise', N1], ['vim', f'cachy.name={N1}'], ['python3', '/x/cachy.py', '_supervise'], []):
    check(f'left alone: {" ".join(argv)[-40:]}', T.owner(argv) is None)
runtime, sessions = tmp / 'run' / 'cachy', Path(os.environ['CACHY_HOME'])
for d in (runtime / N1, runtime / 'searxng', runtime / 'torwin-notes', sessions / N2, sessions / f'.{N1}.creating', sessions / 'mine'): d.mkdir(parents=True); (d / 'f').touch()
T.processes = lambda: []
check('sessions of this program are only in memory', sessions == tmp / 'run' / 'cachy-tor' / 'sessions')
check('leftovers of a crash are removed', T.clean_leftovers() == {N1, N2})
check('and nothing else', sorted(str(p.relative_to(tmp / 'run')) for p in (tmp / 'run').rglob('f')) == ['cachy-tor/sessions/mine/f', 'cachy/searxng/f', 'cachy/torwin-notes/f'])
check('other names are never cleaned', raises(ValueError, T.clean, 'searxng') and raises(ValueError, T.clean, '../x'))

# ------------------------------------------------------------------ the protocol, with a stand-in for the VM
class Out(io.StringIO):
    def lines(self): return [json.loads(x) for x in self.getvalue().splitlines()]
def new_run(**kw):
    out = Out(); r = T.Run(T.SimpleNamespace(pictures=False, scripts=False, size=(1280, 800)), out); told = []; r.tell = lambda **c: told.append(c); return r, out, told
r, out, told = new_run()
check('name per run', T.NAME_RE.fullmatch(r.name) and new_run()[0].name != r.name)
r.show(); check('first browser: no address, switches off', told == [{'op': 'start', 'url': None, 'pictures': False, 'scripts': False}], told)
check('nothing to do when nothing changed', r.show() is False and len(told) == 1)
r.command({'open': ONION}); r.show(); check('an address is a new tab', told[-1] == {'op': 'open', 'url': ONION})
r.command({'open': ONION}); check('the same address again opens again', r.show() and told[-1] == {'op': 'open', 'url': ONION} and len(told) == 3)
r.command({'pictures': True}); r.command({'scripts': True}); r.show(); check('switches: one new browser with the same address', told[3:] == [{'op': 'start', 'url': ONION, 'pictures': True, 'scripts': True}], told[3:])
for c in (None, [], 'x', {}, {'open': ONION, 'stop': True}, {'pictures': 1}, {'pictures': 'true'}, {'exec': 'id'}, {'open': 'file:///etc/passwd'}, {'open': ['x']}):
    check(f'bad command is only an error: {str(c)[:30]}', r.command(c) is False)
check('and changes nothing', r.show() is False and [x['state'] for x in out.lines()] == ['error'] * 10 and r.url == ONION)
check('stop stops', r.command({'stop': True}) is True)
sent = []; real = T.Run(T.SimpleNamespace(pictures=False, scripts=False, size=(1280, 800)), Out()); real.sess.request = lambda op, **kw: sent.append(kw['cmd']) or {'rc': 0, 'output': '{"ok": true}\n'}
real.tell(op='open', url='http://a.org/$(touch${IFS}x)\';id;"`id`')
check('an address never reaches a shell as text', T.re.fullmatch(r'python3 -I -B /cachy/torwin\.py send [A-Za-z0-9+/=]+', sent[0]), sent)
real.sess.request = lambda op, **kw: {'rc': 0, 'output': '["x"]'}
check('a strange answer of the guest is an error', raises(settings.CachyError, real.tell))

# ------------------------------------------------------------------ the launcher's sealed profile
def m(text): (tmp / 'm.toml').write_text(text); return manifest.load_manifest(tmp / 'm.toml')
cfg = m(real.manifest())
check('the manifest is a Tor session without model, imports and disks', (cfg['network'], cfg['model'], cfg['import_files'], cfg['disks'], cfg['serve'], cfg['tool_profile']) == ('tor', False, [], [], 5900, 'tor-window'))
for a, b in (('network = "tor"', 'network = "internet"'), ('network = "tor"', 'network = "none"'), ('model = false', 'services = ["searxng"]'), ('model = false', 'disks = ["bge-m3-int8"]')):
    check(f'sealed profile refuses {b.splitlines()[0]}', 'tor-window' in (raises(settings.CachyError, m, real.manifest().replace(a, b)) or ''))
check('sealed profile refuses imports', 'tor-window' in (raises(settings.CachyError, m, real.manifest() + '[import]\nfiles = ["/etc/hostname"]\n') or ''))
def sup(name, **kw):
    d = settings.HOME / name; d.mkdir(parents=True); (d / 'session.json').write_text(json.dumps(dict(cfg, name=name, **kw))); s = supervisor.Supervisor(name, False); s.run.mkdir(parents=True); return s
s = sup('sealed')
check('sealed: exports and history are refused', all('no exports' in (raises(settings.CachyError, f, {'paths': ['x'], 'out': '/x'}) or '') for f in (s.op_export, s.op_history)))
killed = []; s._kill = lambda: killed.append(1); check('sealed: stop throws the VM away', s.op_stop({}) == {'clean': False, 'reason': 'throwaway session, nothing to save'} and killed)
(s.run / 'console.log').write_text('x'); s._record_run(0); check('sealed: no logs are kept', not s.run.exists() and not (s.sess.dir / 'logs').exists())
s = sup('open', tool_profile='pi'); (s.run / 'console.log').write_text('x'); s._record_run(0); check('other sessions keep theirs', (s.sess.dir / 'logs').is_dir())
logs = []
class FakeNet:
    NetError = RuntimeError
    @staticmethod
    def HostNet(sock, log, **kw): logs.append(str(log)); return T.SimpleNamespace(start=lambda: None)
supervisor._load = lambda *a: FakeNet
sup('sealed2')._start_net(None); sup('open2', tool_profile='pi')._start_net(None)
check('sealed: no connection log', logs[0] == '/dev/null' and logs[1].endswith('open2/net.log'), logs)
check('the guest script is part of the initramfs only for this profile', "copyfile(HERE / 'torwin' / 'guest.py'" in Path(initramfs.__file__).read_text())

# ------------------------------------------------------------------ guest: settings and SOCKS5 front
def prefs(p, s): return dict(json.loads('[' + line[len('user_pref('):-2] + ']') for line in G.user_js(p, s).splitlines())
off, on = prefs(False, False), prefs(True, True)
check('defaults: Safest and no pictures', off['browser.security_level.security_slider'] == 1 and off['permissions.default.image'] == 2 and off['svg.disabled'] is True)
check('switches: Safer and pictures', on['browser.security_level.security_slider'] == 2 and on['permissions.default.image'] == 1 and on['svg.disabled'] is False)
check('no setting of the fingerprint protection or the proxy is touched', not [k for k in off if k.startswith(('privacy.', 'network.', 'general.', 'dom.', 'webgl.', 'intl.accept', 'font.'))], off)
heads = []
def proxy(srv):
    while True:
        c, _ = srv.accept(); h = b''
        while b'\r\n\r\n' not in h: h += c.recv(1000)
        heads.append(h)
        if b'refused' in h: c.sendall(b'HTTP/1.1 403 Forbidden\r\n\r\nno'); c.close(); continue
        c.sendall(b'HTTP/1.1 200 Connection established\r\n\r\nhello '); c.sendall(c.recv(1000)); c.close()
def listener(): s = socket.socket(); s.bind(('127.0.0.1', 0)); s.listen(8); return s
pr, front = listener(), listener()
threading.Thread(target=proxy, args=(pr,), daemon=True).start(); threading.Thread(target=G.socks_serve, args=(front, pr.getsockname()), daemon=True).start()
def socks(target, login=None, cmd=1, port=80):
    c = socket.create_connection(front.getsockname(), 5); c.settimeout(5)
    c.sendall(b'\x05\x01\x02' if login else b'\x05\x01\x00'); assert c.recv(2) == (b'\x05\x02' if login else b'\x05\x00')
    if login: c.sendall(b'\x01' + b''.join(bytes([len(x)]) + x for x in login)); assert c.recv(2) == b'\x01\x00'
    c.sendall(bytes([5, cmd, 0]) + (b'\x03' + bytes([len(target)]) + target if isinstance(target, bytes) else b'\x01' + socket.inet_aton(target)) + struct.pack('>H', port))
    r = G.recvn(c, 10); d = b''
    if r[1] == 0:
        c.sendall(b'data')
        while x := c.recv(100): d += x
    c.close(); return r[1], d
check('SOCKS5: a name goes to the proxy unresolved', socks(ONION[7:-1].encode()) == (0, b'hello data') and heads[-1].startswith(b'CONNECT ' + ONION[7:-1].encode() + b':80 HTTP/1.1\r\n') and b'Isolation' not in heads[-1])
def tag(): return heads[-1].split(b'X-Cachy-Isolation: ')[1].split(b'\r\n')[0]
tags = []
for login in ((b'a.org', b'n1'), (b'a.org', b'n1'), (b'a.org', b'n2'), (b'b.org', b'n1'), (b'a.orgn', b'1')): socks(b'x.org', login); tags.append(tag())
check('SOCKS5: site and nonce of Tor Browser become the isolation tag', tags[0] == tags[1] and len(set(tags)) == 4 and all(len(x) == 32 for x in tags) and b'a.org' not in heads[-1])
check('SOCKS5: refused by the filter, not CONNECT, bad name', (socks(b'refused.lan')[0], socks(b'x.org', cmd=2)[0], socks(b'x.org\r\nA: b')[0]) == (2, 7, 8))

# ------------------------------------------------------------------ RFB client: what a hostile server could send
def rfb(*messages, w=8, h=4, sec=b'\x01\x01', **kw):
    a, b = socket.socketpair()
    a.sendall(b'RFB 003.008\n' + sec + bytes(4) + struct.pack('>HH', w, h) + bytes(16) + struct.pack('>I', 3) + b'Tor' + b''.join(messages)); a.shutdown(socket.SHUT_WR); c = R.Client(sock=b, **kw)
    for _ in messages: c.message()
    return c
def update(x, y, w, h, enc, data=b''): return b'\0\0\0\1' + struct.pack('>HHHHi', x, y, w, h, enc) + data
def zrle(tile): z = zlib.compressobj(); d = z.compress(tile) + z.flush(zlib.Z_SYNC_FLUSH); return struct.pack('>I', len(d)) + d
c = rfb(update(0, 0, 8, 4, R.RAW, b'\1\2' * 32), update(1, 1, 2, 1, R.RAW, b'\3\4' * 2), update(5, 3, 2, 1, R.COPYRECT, struct.pack('>HH', 1, 1)))
check('raw and copyrect', c.fb.count(b'\3\4') == 4 and c.fb[(3 * 8 + 5) * 2:(3 * 8 + 7) * 2] == b'\3\4\3\4')
for name, tile, want in (('solid', b'\1ab', b'ab' * 32), ('raw', b'\0' + b'cd' * 32, b'cd' * 32), ('palette', b'\2aabb' + b'\x0f' * 4, (b'aa' * 4 + b'bb' * 4) * 4), ('runs', b'\x80ab\x0fcd\x0f', b'ab' * 16 + b'cd' * 16), ('palette runs', b'\x82aabb\x80\x1e\x01', b'aa' * 31 + b'bb')):
    check(f'ZRLE {name}', rfb(update(0, 0, 8, 4, R.ZRLE, zrle(tile))).fb == want)
c = rfb(struct.pack('>BxxxI', 3, 5) + b'hello', b'\2', update(0, 0, 20, 10, R.DESKTOP_SIZE)); check('cut text and bell are ignored, a new size is taken', (c.cut_texts, c.bells, c.w, c.h) == (1, 1, 20, 10))
for name, msg in (('outside the screen', update(5, 0, 4, 1, R.RAW, bytes(8))), ('copy from outside', update(0, 0, 2, 1, R.COPYRECT, struct.pack('>HH', 7, 0))), ('huge size', update(0, 0, 65535, 65535, R.DESKTOP_SIZE)), ('unknown encoding', update(0, 0, 1, 1, 7)),
                  ('zlib bomb', update(0, 0, 8, 4, R.ZRLE, zrle(bytes(10**7)))), ('too long', update(0, 0, 8, 4, R.ZRLE, b'\xff' * 4)), ('unknown message', b'\x63'), ('closed in the middle', update(0, 0, 8, 4, R.RAW, b'x'))):
    check(f'RFB refused: {name}', raises(R.RfbError, rfb, msg))
check('RFB refused: only password security', raises(R.RfbError, lambda: rfb(sec=b'\x01\x02')))

# ------------------------------------------------------------------ image builder
def tar(*members):
    f = io.BytesIO()
    with tarfile.open(fileobj=f, mode='w') as t:
        for name, kind, data in members:
            i = tarfile.TarInfo(name); i.type = kind; i.mode = 0o4755
            if kind == tarfile.REGTYPE: i.size = len(data); t.addfile(i, io.BytesIO(data))
            else: i.linkname = data or ''; t.addfile(i)
    f.seek(0); return tarfile.open(fileobj=f)
F, D, L, H = tarfile.REGTYPE, tarfile.DIRTYPE, tarfile.SYMTYPE, tarfile.LNKTYPE
def tree(*members, keep=lambda p: True):
    f = io.BytesIO()
    with tarfile.open(fileobj=f, mode='w') as t: B.Tree(t).archive(tar(*members), keep)
    f.seek(0); return {i.name: i for i in tarfile.open(fileobj=f)}
t = tree(('usr/bin/a', F, b'x'), ('usr/bin/b', H, 'usr/bin/a'), ('usr/lib/c', L, '../bin/a'))
check('archive: parents are made, no setuid, everything is root\'s', set(t) == {'usr', 'usr/bin', 'usr/bin/a', 'usr/bin/b', 'usr/lib', 'usr/lib/c'} and t['usr/bin/a'].mode == 0o755 and t['usr/bin/b'].isreg() and all(i.uid == 0 for i in t.values()))
for name, members in (('..', [('usr/../../x', F, b'')]), ('absolute', [('/etc/x', F, b'')]), ('device', [('dev/x', tarfile.CHRTYPE, None)]), ('fifo', [('x', tarfile.FIFOTYPE, None)]), ('through a link', [('a', L, '/tmp'), ('a/b', F, b'')]), ('twice', [('a', F, b''), ('a', F, b'')])):
    check(f'archive refused: {name}', raises(B.BuildError, tree, *members))
check('package files: no metadata, scripts, documents or headers', [p for p in ('.INSTALL', '.PKGINFO', '.MTREE', 'usr/share/man/x', 'usr/include/x.h', 'usr/lib/libx.a', 'usr/share/libalpm/hooks/x', 'etc/passwd', 'usr/lib/libx.so', 'usr/bin/x') if B.keep_package(p)] == ['usr/lib/libx.so', 'usr/bin/x'])
check('Tor Browser without its tor and its updater', [p for p in ('Browser/TorBrowser/Tor/tor', 'Browser/updater', 'Browser/TorBrowser/Tor/PluggableTransports/x', 'Browser/TorBrowser/Tor/libstdc++/libstdc++.so.6', 'Browser/firefox') if B.keep_browser('tor-browser/' + p)] == ['Browser/TorBrowser/Tor/libstdc++/libstdc++.so.6', 'Browser/firefox'])
check('only the expected files are taken from the offline VM', all(B.FINISH_PATHS.fullmatch(p) for p in ('etc/ld.so.cache', 'usr/share/mime/mime.cache')) and not any(B.FINISH_PATHS.fullmatch(p) for p in ('etc/passwd', 'usr/bin/bash', 'usr/share/mimex', 'etc/ld.so.cache/x')))
pk = {'a': {'DEPENDS': ['b>=2', 'libc.so=6-64']}, 'b': {'DEPENDS': ['a', 'big']}, 'c': {}, 'big': {'DEPENDS': ['huge']}, 'huge': {}}
check('closure follows provides and stops at dropped packages', B.closure(pk, {**{n: n for n in pk}, 'libc.so': 'c'}, ['a'], {'big'}) == ['a', 'b', 'c'] and raises(B.BuildError, B.closure, pk, {'a': 'a'}, ['a']))
rec = tmp / 't.json'; rec.write_text('{"old": {"sha256": "1"}}'); rec.chmod(0o444); B.record(rec, 'new', {'sha256': '2'})
check('trust record is added, others and the mode are kept, no silent replacement', json.loads(rec.read_text()) == {'old': {'sha256': '1'}, 'new': {'sha256': '2'}} and rec.stat().st_mode & 0o777 == 0o444 and raises(B.BuildError, B.record, rec, 'new', {}))
print('TOR WINDOW UNIT:', 'PASS' if ok_all else 'FAIL'); sys.stdout.flush(); os._exit(0 if ok_all else 1)
