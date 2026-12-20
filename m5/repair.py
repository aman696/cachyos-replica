"""Deterministic coding ACI + Best-of-N test-gated repair (SWE-agent / Agentless / Reflexion pattern).

Designed to run inside an offline builder VM or via an injected command runner on a workspace:
- Windowed file reads (default 100 lines; never unbounded cat).
- Exact single-match edits with automatic syntax check + rollback on syntax error.
- Best-of-N patch selection ranked by (tests_passed, syntax_ok, -changed_lines).
- Reflexion-style compact failure notes with repeated-error loop stop (never infinite retries).
"""
import ast, difflib, json, os, subprocess as sp, tomllib
from pathlib import Path


def _atomic_write(p, text):
    p = Path(p)
    mode = p.stat().st_mode & 0o777 if p.exists() else 0o644
    tmp = p.with_name(p.name + f'.tmp{os.getpid()}')
    with open(tmp, 'w', encoding='utf-8') as f:
        f.write(text); f.flush(); os.fsync(f.fileno())
    os.chmod(tmp, mode)
    os.replace(tmp, p)


def read_window(path, start=1, lines=100):
    """Read a bounded slice of a text file with 1-indexed line numbers."""
    p = Path(path)
    all_lines = p.read_text('utf-8', 'replace').splitlines()
    total = len(all_lines)
    start = max(1, int(start))
    lines = max(1, min(int(lines), 300))
    end = min(total, start + lines - 1)
    body = '\n'.join(f'{i}: {all_lines[i - 1]}' for i in range(start, end + 1))
    return {'ok': True, 'path': str(p), 'start': start, 'end': end, 'total_lines': total, 'text': body}


def syntax_check(path, content=None):
    """Fast deterministic syntax/parse check for common source/config formats. Returns (ok, error)."""
    p = Path(path)
    text = content if content is not None else p.read_text('utf-8', 'replace')
    suf = p.suffix.lower()
    try:
        if suf == '.py':
            ast.parse(text, filename=str(p))
            return True, ''
        if suf == '.json':
            json.loads(text)
            return True, ''
        if suf == '.toml':
            tomllib.loads(text)
            return True, ''
        if suf == '.sh':
            r = sp.run(['bash', '-n'], input=text, text=True, capture_output=True, timeout=10)
            return r.returncode == 0, (r.stderr or '').strip()[:300]
        return True, ''
    except Exception as e:
        return False, f'{type(e).__name__}: {str(e)[:300]}'


def diff_lines(before, after):
    """Count added/removed lines between two strings (smallest passing diff wins)."""
    return sum(
        1 for line in difflib.unified_diff(before.splitlines(), after.splitlines(), lineterm='')
        if line and line[0] in ('+', '-') and not line.startswith(('+++', '---'))
    )


def apply_edit(path, target, replacement, check_syntax=True):
    """Apply an exact unique replacement. Automatically rolls back if syntax_check fails."""
    p = Path(path)
    if not target:
        return {'ok': False, 'error': 'empty target', 'rolled_back': False}
    before = p.read_text('utf-8', 'replace')
    count = before.count(target)
    if count != 1:
        return {'ok': False, 'error': f'target matched {count} times (must match exactly 1)', 'rolled_back': False}
    after = before.replace(target, replacement, 1)
    if check_syntax:
        ok, err = syntax_check(p, content=after)
        if not ok:
            return {'ok': False, 'error': f'syntax check failed (rolled back): {err}', 'rolled_back': True}
    _atomic_write(p, after)
    return {'ok': True, 'changed_lines': diff_lines(before, after), 'rolled_back': False}


def best_of_n_repair(path, candidates, test_fn, max_rounds=3):
    """Try candidate patches `(target, replacement)` or `(label, target, replacement)` against `test_fn()`.

    `test_fn()` must return `(passed: bool, error_summary: str)`.
    Always restores original file before evaluating each candidate, then applies the best passing patch
    (minimum changed lines). Stops early if identical failure signature repeats >= 2 times.
    """
    p = Path(path)
    original = p.read_text('utf-8', 'replace')
    results = []
    seen_errors = []
    winner = None
    try:
        for idx, cand in enumerate(list(candidates)[:max(1, int(max_rounds))]):
            if len(cand) == 3:
                label, target, replacement = cand
            else:
                label, target, replacement = f'cand-{idx + 1}', cand[0], cand[1]
            _atomic_write(p, original)
            ed = apply_edit(p, target, replacement, check_syntax=True)
            if not ed['ok']:
                err = ed['error'][:200]
                results.append({'label': label, 'applied': False, 'passed': False, 'changed_lines': None, 'error': err})
                seen_errors.append(err)
                if seen_errors.count(err) >= 2:
                    break
                continue
            passed, terr = test_fn()
            err = '' if passed else str(terr or 'tests failed')[:240]
            rec = {'label': label, 'applied': True, 'passed': bool(passed),
                   'changed_lines': ed['changed_lines'], 'error': err}
            results.append(rec)
            if passed:
                if winner is None or rec['changed_lines'] < winner[0]['changed_lines']:
                    winner = (rec, p.read_text('utf-8', 'replace'))
            else:
                seen_errors.append(err)
                if seen_errors.count(err) >= 2:
                    break
    finally:
        if winner is not None:
            _atomic_write(p, winner[1])
        else:
            _atomic_write(p, original)
    return {
        'ok': winner is not None,
        'selected': winner[0] if winner is not None else None,
        'attempts': results,
        'reflexion': (
            f"Best patch: {winner[0]['label']} ({winner[0]['changed_lines']} changed lines)."
            if winner is not None
            else 'All candidates failed: ' + ' | '.join(f"{r['label']}: {r['error'][:80]}" for r in results[-2:])
        ),
    }
