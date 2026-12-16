"""Host-only M2.1 tests: parser edge cases and checkpoint corruption on disposable copies.
Usage: python3 -I -B m2unit.py SOURCE_STORE   (SOURCE_STORE is only read; it must be unchanged afterwards)"""
import base64, hashlib, importlib.util, json, os, shutil, sys, tempfile
from pathlib import Path
here = Path(__file__).resolve().parent
_s = importlib.util.spec_from_file_location('m2lib', here / 'm2lib.py'); L = importlib.util.module_from_spec(_s); _s.loader.exec_module(L)

S = '0123456789abcdef'
def entry(name, data, size=None, h=None):
    return (f'FILE {name} {len(data) if size is None else size} {h or hashlib.sha256(data).hexdigest()}\n'
            + base64.encodebytes(data).decode() + 'ENDFILE\n').encode()
GOOD = {'summary.txt': b'checked:333833500 runs=1\n', 'history.jsonl': b'{"role":"user"}\n'}
def export(*entries, end=None, header=f'M2EXPORT v1 session={S}\n'):
    body = b''.join(entries)
    return header.encode() + body + (f'END {len(entries) if end is None else end}\n'.encode() if end != 'none' else b'')
def good_entries(): return [entry(n, b) for n, b in GOOD.items()]

def tree_hash(p):
    h = hashlib.sha256()
    for f in sorted(p.rglob('*')):
        h.update(str(f.relative_to(p)).encode()); h.update(os.readlink(f).encode() if f.is_symlink() else f.read_bytes() if f.is_file() else b'D')
    return h.hexdigest()

def main():
    src = Path(sys.argv[1]).resolve()
    before = tree_hash(src)
    results, ok_all = [], True
    def check(name, cond, detail=''):
        nonlocal ok_all
        ok_all &= bool(cond); results.append((name, 'PASS' if cond else 'FAIL', detail))

    # ---- parser ----
    pcases = [
        ('valid export accepted', export(*good_entries()), True),
        ('data after END', export(*good_entries()) + b'junk\n', False),
        ('duplicate entry', export(*good_entries(), entry('summary.txt', GOOD['summary.txt'])), False),
        ('END count wrong', export(*good_entries(), end=3), False),
        ('END missing', export(*good_entries(), end='none'), False),
        ('invalid base64 chars (ASCII)', export(entry('history.jsonl', GOOD['history.jsonl']),
                                               b'FILE summary.txt 4 ' + b'0' * 64 + b'\nnot*base64!\nENDFILE\n', end=2), False),
        ('non-ASCII byte in base64 body', export(*good_entries()).replace(b'\nENDFILE', b'\xff\nENDFILE', 1), False),
        ('truncated, no ENDFILE', export(*good_entries()).split(b'ENDFILE')[0], False),
        ('no trailing newline', export(*good_entries())[:-1], False),
        ('wrong session nonce', export(*good_entries(), header='M2EXPORT v1 session=ffffffffffffffff\n'), False),
        ('raw size over cap', export(*good_entries()) + b'A' * (L.EXPORT_CAP + 1), False),
        ('declared size over 64 KiB', export(entry('summary.txt', b'x', size=70000), entry('history.jsonl', GOOD['history.jsonl'])), False),
        ('one file missing', export(entry('summary.txt', GOOD['summary.txt'])), False),
        ('unlisted file name', export(*good_entries(), entry('notes.txt', b'x')), False),
        ('path in name', export(entry('../summary.txt', b'x'), entry('history.jsonl', GOOD['history.jsonl'])), False),
        ('hash mismatch', export(entry('summary.txt', GOOD['summary.txt'], h='0' * 64), entry('history.jsonl', GOOD['history.jsonl'])), False),
        ('empty input', b'', False),
    ]
    for name, raw, want in pcases:
        try:
            files, errs = L.parse_export(raw, S)
            got = not errs and set(files) == L.ALLOW
            check('parse: ' + name, got == want and (want or not files), '; '.join(errs)[:100])
        except Exception as e:
            check('parse: ' + name, False, f'raised {type(e).__name__}: {e}')

    # ---- checkpoint corruption, disposable copies only ----
    with tempfile.TemporaryDirectory(prefix='cachy-unit-', dir='/tmp') as d:
        d = Path(d)
        def fresh_store():
            st = Path(tempfile.mkdtemp(prefix='store-', dir=d))
            shutil.copytree(src / '0001', st / '0001', symlinks=True)
            (st / 'LATEST').symlink_to('0001')
            return st
        st = fresh_store()
        try: L.validate_checkpoint(st / '0001'); check('restore: untouched copy validates', True)
        except L.CheckpointError as e: check('restore: untouched copy validates', False, str(e))

        def corrupt(name, fn, latest=False):
            st = fresh_store(); fn(st)
            try:
                if latest: ck = L.resolve_latest(st); L.validate_checkpoint(ck)
                else: L.restore_layer(d, st / '0001')
                check('restore: ' + name, False, 'accepted')
            except L.CheckpointError as e: check('restore: ' + name, True, str(e)[:100])
            except Exception as e: check('restore: ' + name, False, f'wrong error {type(e).__name__}: {e}')
        def flip(st):
            p = st / '0001' / 'summary.txt'; b = bytearray(p.read_bytes()); b[0] ^= 1; p.write_bytes(bytes(b))
        def symlinked(st):
            p = st / '0001' / 'history.jsonl'; keep = d / f'outside-{os.urandom(4).hex()}'; shutil.copyfile(p, keep); p.unlink(); p.symlink_to(keep)
        def extra(st): (st / '0001' / '.bashrc').write_text('echo hi\n')
        def missing(st): (st / '0001' / 'history.jsonl').unlink()
        def man_extra(st):
            m = st / '0001' / 'MANIFEST.json'; j = json.loads(m.read_text()); j['files']['notes.txt'] = {'size': 1, 'sha256': '0' * 64}; m.write_text(json.dumps(j))
        def man_size_lie(st):
            m = st / '0001' / 'MANIFEST.json'; j = json.loads(m.read_text()); j['files']['summary.txt']['size'] += 1; m.write_text(json.dumps(j))
        def man_garbage(st): (st / '0001' / 'MANIFEST.json').write_text('{not json')
        def dir_symlink(st):
            real = st / 'real0001'; os.rename(st / '0001', real); (st / '0001').symlink_to(real)
        def big_file(st):
            p = st / '0001' / 'summary.txt'; p.write_bytes(b'x' * (L.MAX_FILE + 1))
        def latest_escape(st): (st / 'LATEST').unlink(); (st / 'LATEST').symlink_to('../../etc')
        def latest_file(st): (st / 'LATEST').unlink(); (st / 'LATEST').write_text('0001')
        corrupt('one flipped byte', flip)
        corrupt('file replaced by symlink', symlinked)
        corrupt('extra file in checkpoint', extra)
        corrupt('file missing', missing)
        corrupt('manifest lists extra file', man_extra)
        corrupt('manifest size lie', man_size_lie)
        corrupt('manifest not JSON', man_garbage)
        corrupt('checkpoint dir is a symlink', dir_symlink)
        corrupt('file over 64 KiB', big_file)
        corrupt('LATEST points outside store', latest_escape, latest=True)
        corrupt('LATEST is a regular file', latest_file, latest=True)

    after = tree_hash(src)
    check('source store unchanged (tree hash)', before == after, before[:16])
    for n, v, det in results: print(f'{v}  {n:<42} {det}')
    print(f'\nUNIT: {sum(v == "PASS" for _, v, _ in results)}/{len(results)} passed  (python optimize={sys.flags.optimize})')
    print('M2.1 UNIT SUITE:', 'PASS' if ok_all else 'FAIL')
    sys.exit(0 if ok_all else 1)

if __name__ == '__main__':
    main()
