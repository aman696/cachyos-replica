"""Unit tests for m5/repair.py (Best-of-N coding ACI)."""
import sys, tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import repair as RP   # noqa: E402

ok_all = True
def check(name, cond, detail=''):
    global ok_all
    ok_all &= bool(cond)
    print(('PASS ' if cond else 'FAIL ') + name + (f' ({detail})' if not cond and detail else ''))


with tempfile.TemporaryDirectory() as td:
    td = Path(td)

    # 1. repair.py: windowed read
    f = td / 'app.py'
    f.write_text('def add(a, b):\n    return a - b\n')
    w = RP.read_window(f, start=1, lines=10)
    check('repair: read_window returns numbered lines', w['ok'] and '1: def add(a, b):' in w['text'], w)

    # 2. repair.py: syntax error auto-rollback
    bad = RP.apply_edit(f, 'return a - b', 'return (a + b', check_syntax=True)
    check('repair: syntax error rolls back without touching file',
          not bad['ok'] and bad['rolled_back'] and 'return a - b' in f.read_text(), bad)

    # 3. repair.py: Best-of-N picks smallest passing diff
    cands = [
        ('broken-syntax', 'return a - b', 'return a +'),
        ('verbose-pass', 'def add(a, b):\n    return a - b\n', 'def add(a, b):\n    tmp = a\n    tmp2 = b\n    return tmp + tmp2\n'),
        ('minimal-pass', 'return a - b', 'return a + b'),
    ]
    def run_tests():
        ns = {}
        exec(f.read_text(), ns)
        return (ns['add'](2, 3) == 5, 'wrong sum')
    res = RP.best_of_n_repair(f, cands, run_tests, max_rounds=3)
    check('repair: best_of_n selects minimal passing patch',
          res['ok'] and res['selected']['label'] == 'minimal-pass' and 'return a + b' in f.read_text(), res)

    # 4. repair.py: stops early on repeated identical error signature
    f2 = td / 'fail.py'; f2.write_text('x = 1\n')
    st = RP.best_of_n_repair(f2, [('a', 'x = 1', 'x = 2'), ('b', 'x = 1', 'x = 3'), ('c', 'x = 1', 'x = 4')],
                             lambda: (False, 'AssertionError: still broken'), max_rounds=3)
    check('repair: repeated identical test failure stops early',
          not st['ok'] and len(st['attempts']) == 2 and f2.read_text() == 'x = 1\n', st)

print('REPAIR UNIT:', 'PASS' if ok_all else 'FAIL')
sys.exit(0 if ok_all else 1)
