"""Host-only unit tests for M6.4 (policy & secret scanner) and M6.5 (content-addressed layers)."""
import importlib.util, json, os, sys, tempfile
from pathlib import Path

M6 = Path(__file__).resolve().parent.parent
CACHY_PATH = M6.parent / 'm5' / 'cachy.py'

def _load(name, path):
    s = importlib.util.spec_from_file_location(name, path)
    m = importlib.util.module_from_spec(s)
    s.loader.exec_module(m)
    return m

P = _load('policy', M6 / 'policy.py')
L = _load('layers', M6 / 'layers.py')

ok_all = True
def check(name, cond, detail=''):
    global ok_all
    ok_all &= bool(cond)
    print(('PASS ' if cond else 'FAIL ') + name + (f' ({detail})' if not cond and detail else ''))

# --- M6.4 classification ---
check('m6.4: passwd is generated', P.classify_etc('/etc/passwd') == 'generated')
check('m6.4: unowned /etc file is never', P.classify_etc('/etc/custom.conf', is_owned=False) == 'never')
check('m6.4: root-only file is never', P.classify_etc('/etc/foo', is_root_only=True) == 'never')
check('m6.4: pacman.d mirrorlist is never', P.classify_etc('/etc/pacman.d/mirrorlist') == 'never')
check('m6.4: makepkg.conf is sanitized', P.classify_etc('/etc/makepkg.conf', backup_state='modified') == 'sanitized')
check('m6.4: unchanged %BACKUP% is verified_default', P.classify_etc('/etc/nsswitch.conf', backup_state='unchanged') == 'verified_default')
check('m6.4: modified %BACKUP% without rule is modified_no_rule', P.classify_etc('/etc/default/grub', backup_state='modified') == 'modified_no_rule')

# --- M6.4 secret scanner (planted secrets caught, clean text accepted) ---
check('m6.4: catches private key', 'private_key' in P.scan_text('-----BEGIN OPENSSH PRIVATE KEY-----\nabc'))
check('m6.4: catches GitHub token', 'github_token' in P.scan_text('token=ghp_' + 'a1B2' * 10))
check('m6.4: catches OpenAI/Anthropic token', 'anthropic_token' in P.scan_text('sk-ant-' + 'x9Y8' * 8))
check('m6.4: catches high-entropy secret assignment', 'high_entropy_secret' in P.scan_text('api_secret = "Ab9+Cd8/Ef7=Gh6+Ij5/Kl4=Mn3+Op2/Qr1"'))
check('m6.4: catches email', 'email' in P.scan_text('PACKAGER="Alice <alice@example.org>"'))
check('m6.4: catches host username', 'host_username' in P.scan_text('/home/aman/src', host_username='aman'))
check('m6.4: catches host hostname', 'host_hostname' in P.scan_text('host=mybox', host_hostname='mybox'))
check('m6.4: catches LAN IP', 'lan_ip' in P.scan_text('proxy=192.168.1.42'))
check('m6.4: clean generated /etc has zero host strings',
      all(not P.scan_text(v, host_username='aman', host_hostname='mybox') for v in P.generate_etc().values()))

res = P.apply_policy([
    {'path': '/etc/passwd', 'content': 'aman:x:1000:1000::/home/aman:/bin/fish'},
    {'path': '/etc/makepkg.conf', 'content': 'CFLAGS="-O2"\nPACKAGER="aman <aman@example.org>"\nMAKEFLAGS="-j8"\n'},
    {'path': '/etc/profile.d/leak.sh', 'content': 'export GH_TOKEN=ghp_' + 'Z9y8' * 10},
    {'path': '/etc/default/foo', 'backup_state': 'modified', 'content': 'FOO=1'},
], host_username='aman')
check('m6.4: makepkg sanitizer drops PACKAGER and passes scanner',
      '/etc/makepkg.conf' not in res['rejected'] and 'etc/makepkg.conf' in res['accepted'] and 'PACKAGER' not in res['accepted']['etc/makepkg.conf'], res)
check('m6.4: leaking profile.d file rejected without leaking content',
      res['rejected'].get('etc/profile.d/leak.sh') == ['github_token'], res['rejected'])
check('m6.4: modified no-rule file omitted', res['omitted'].get('etc/default/foo') == 'modified_no_rule')

# --- M6.5 content-addressed layers ---
k1, f1 = L.layer_key({'glibc': '2.40-1', 'bash': '5.2-1'}, {'/usr/bin/bash': 'aaa'})
k2, f2 = L.layer_key({'bash': '5.2-1', 'glibc': '2.40-1'}, {'/usr/bin/bash': 'aaa'})
k3, _ = L.layer_key({'bash': '5.2-2', 'glibc': '2.40-1'}, {'/usr/bin/bash': 'aaa'})
check('m6.5: layer_key is order-independent and version-sensitive', k1 == k2 and f1 == f2 and k1 != k3, (k1, k2, k3))

conflict_raised = False
try:
    L.check_conflicts({'core': ['/usr/bin/', '/usr/bin/foo'], 'c': ['/usr/bin/', '/usr/bin/foo']})
except L.LayerConflictError:
    conflict_raised = True
check('m6.5: shared dir allowed, duplicate file raises LayerConflictError',
      L.check_conflicts({'core': ['/usr/bin/', '/usr/bin/a'], 'c': ['/usr/bin/', '/usr/bin/b']}) and conflict_raised)

with tempfile.TemporaryDirectory() as td:
    td = Path(td)
    store_dir = td / 'layers'; store_dir.mkdir()
    trust_path = td / 'trust' / 'layers.json'
    st = L.LayerStore(store_dir, trust_path)

    groups = {'core': {'bash': '5.2-1'}, 'c': {'gcc': '14.2-1'}}
    p1 = st.plan(groups)
    check('m6.5: initial plan builds both layers', [x['action'] for x in p1] == ['build', 'build'])
    for item in p1:
        Path(item['image']).write_bytes(b'IMG-' + item['name'].encode() * 64)
        st.record(item['name'], item['key'], item['key_sha256'], item['image'], item['packages'])
    # Second project sharing core + c reuses 100% (0 rebuilds)
    p2 = st.plan(groups)
    check('m6.5: second project reuses shared layers (0 rebuilds)', [x['action'] for x in p2] == ['reuse', 'reuse'])

    # Upgrade simulation: only gcc bumped -> only c layer invalidated
    inv = L.invalidate_layers(st.load_trust(), {'bash': '5.2-1', 'gcc': '14.3-1'})
    check('m6.5: upgrade invalidates only affected layer',
          len(inv['valid']) == 1 and inv['valid'][0].startswith('core@') and len(inv['stale']) == 1 and inv['stale'][0]['ref'].startswith('c@'), inv)

    # GC never removes pinned layers
    trust = st.load_trust()
    core_ref = next(r for r in trust if r.startswith('core@'))
    c_ref = next(r for r in trust if r.startswith('c@'))
    trust[core_ref]['last_used'] = 10.0
    trust[c_ref]['last_used'] = 20.0
    st.save_trust(trust)
    gc_res = st.gc(referenced_refs=[core_ref], budget_bytes=100)
    check('m6.5: GC removes unpinned old layer and keeps pinned layer',
          gc_res['removed'] == [c_ref] and core_ref in st.load_trust(), gc_res)

    # cachy.py layers = manifest validation
    os.environ['CACHY_LAYERS_TRUST'] = str(trust_path)
    C = _load('cachy', CACHY_PATH)
    base_name = next(k for k in C.trusted() if k.startswith('base-'))
    mf = td / 'm.toml'
    mf.write_text(f'name = "layertest"\nbase = "{base_name}"\ncpus = 1\nlayers = ["{core_ref}"]\n')
    parsed = C.load_manifest(mf)
    bad_ref = False
    mf.write_text(f'name = "layertest"\nbase = "{base_name}"\ncpus = 1\nlayers = ["bogus@{"0"*16}"]\n')
    try:
        C.load_manifest(mf)
    except C.CachyError:
        bad_ref = True
    check('m6.5: cachy load_manifest accepts trusted layer ref and rejects untrusted ref',
          parsed['layers'] == [core_ref] and bad_ref, parsed)

# GC safety: two names with the same packages share one content-addressed image file
with tempfile.TemporaryDirectory() as td:
    td = Path(td)
    store_dir = td / 'layers'; store_dir.mkdir()
    st = L.LayerStore(store_dir, td / 'trust' / 'layers.json')
    same = {'zlib': '1.4-1'}
    shared = st.plan({'a': same, 'b': same, 'old': {'gcc': '14.2-1'}})
    for item in shared:
        Path(item['image']).write_bytes(b'X' * 1000)
        st.record(item['name'], item['key'], item['key_sha256'], item['image'], item['packages'])
    a_ref, b_ref, old_ref = (x['ref'] for x in shared)
    tr = st.load_trust(); tr[a_ref]['last_used'] = 30.0; tr[b_ref]['last_used'] = 10.0; tr[old_ref]['last_used'] = 20.0; st.save_trust(tr)
    check('m6.5: two names with the same packages share one image key', shared[0]['key'] == shared[1]['key'], shared)
    res = st.gc(referenced_refs=[a_ref], budget_bytes=0)
    check('m6.5: GC never deletes an image a pinned ref still uses (shared key)',
          Path(shared[0]['image']).is_file() and a_ref in st.load_trust() and b_ref in st.load_trust(), res)
    check('m6.5: GC still removes the unpinned layer and counts a shared image once',
          res['removed'] == [old_ref] and res['remaining_bytes'] == 1000, res)
    none_refused = False
    try: st.gc(referenced_refs=None)
    except ValueError: none_refused = True
    check('m6.5: GC refuses referenced_refs=None (must say what is in use)', none_refused)

# cachy: layer refs in use come from every session.json (and half-created sessions); unreadable ones fail closed
with tempfile.TemporaryDirectory() as td:
    td = Path(td)
    C = _load('cachy', CACHY_PATH)
    (td / 'h1' / 's1').mkdir(parents=True); (td / 'h1' / 's1' / 'session.json').write_text(json.dumps({'layers': ['core@' + 'a' * 16]}))
    (td / 'h1' / 's2').mkdir(); (td / 'h1' / 's2' / 'session.json').write_text(json.dumps({'name': 's2'}))
    (td / 'h2' / '.s3.creating').mkdir(parents=True); (td / 'h2' / '.s3.creating' / 'session.json').write_text(json.dumps({'layers': ['c@' + 'b' * 16]}))
    refs = C.layer_refs_in_use([td / 'h1', td / 'h2', td / 'missing-home'])
    check('cachy: layer_refs_in_use collects refs across homes, incl. sessions being created',
          refs == {'core@' + 'a' * 16, 'c@' + 'b' * 16}, refs)
    (td / 'h1' / 's4').mkdir(); (td / 'h1' / 's4' / 'session.json').write_text('{broken')
    bad = False
    try: C.layer_refs_in_use([td / 'h1'])
    except C.CachyError: bad = True
    check('cachy: layer_refs_in_use refuses (fails closed) on an unreadable session.json', bad)
    (td / 'h1' / 's4' / 'session.json').unlink()
    bad = False
    try: C.layer_refs_in_use([td / 'h1'])
    except C.CachyError: bad = True
    check('cachy: layer_refs_in_use refuses on a session dir without session.json', bad)


# layers.json: read-change-write must be atomic, or a VM boot (touch) can erase a record added by a build at that moment
with tempfile.TemporaryDirectory() as td:
    import threading
    td = Path(td); (td / 'layers').mkdir(); tp = td / 'trust' / 'layers.json'
    A = L.LayerStore(td / 'layers', tp); B = L.LayerStore(td / 'layers', tp)
    A.save_trust({'old@1': {'key': '1'}})
    img = td / 'new.img'; img.write_bytes(b'x')
    orig, workers = A.load_trust, []
    def load_then_build():
        data = orig()
        w = threading.Thread(target=B.record, args=('new', '2', 'k', img, {})); w.start(); workers.append(w)
        w.join(0.5)                       # without a lock around the whole change, the build finishes here and is lost
        return data
    A.load_trust = load_then_build; A.touch(['old@1'])
    for w in workers: w.join(5)
    got = B.load_trust()
    check('m6.5: touch() at VM boot keeps a layer recorded at the same time', set(got) == {'old@1', 'new@2'} and 'last_used' in got['old@1'], got)

print('M6.4/M6.5 UNIT:', 'PASS' if ok_all else 'FAIL')
sys.exit(0 if ok_all else 1)
