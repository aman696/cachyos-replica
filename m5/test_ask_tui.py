"""Unit tests for m5/ask_tui.py (headless: wrapping, scroll math, slash commands, bounded memory, worker flow)."""
import sys, time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import ask_tui as T   # noqa: E402

ok_all = True
def check(name, cond, detail=''):
    global ok_all
    ok_all &= bool(cond)
    print(('PASS ' if cond else 'FAIL ') + name + (f' ({detail})' if not cond and detail else ''))


# 1. Word wrap and warning styling
lines = T.wrap_entries([
    ('user', 'hello world ' * 10),
    ('assistant', 'Claim [n1] [verifier-flag: 0.22] looks weak.'),
    ('meta', 'Notes kept: 2 | MiniCheck flagged: 1'),
    ('error', 'boom'),
], width=40)
styles = {st for st, _ in lines}
check('tui: wrap_entries styles user/warn/error properly',
      {'user_hdr', 'user', 'asst_hdr', 'warn', 'error'} <= styles, styles)
check('tui: wrap_entries respects terminal width',
      all(len(ln) <= 42 for _, ln in lines), max(len(ln) for _, ln in lines))

# 2. Scroll clamping
check('tui: clamp_scroll bounds correctly',
      T.clamp_scroll(-5, 100, 20) == 0 and T.clamp_scroll(500, 100, 20) == 80 and T.clamp_scroll(10, 5, 20) == 0)

# 3. Slash commands
check('tui: parse_slash parses commands and args',
      T.parse_slash('/mode dark') == ('mode', 'dark') and T.parse_slash('hello') == (None, '') and T.parse_slash('/quit') == ('quit', ''))

tui = T.AskTUI(lambda *a, **k: {'decision': {'route': 'direct'}, 'answer': 'ok'})
tui._run_slash('mode', 'dark')
check('tui: /mode dark sets force_net=tor', tui.force_net == 'tor', tui.force_net)
tui._run_slash('profile', 'deep')
check('tui: /profile deep sets profile_override=deep', tui.profile_override == 'deep', tui.profile_override)
tui._run_slash('status', '')
check('tui: /status logs MemAvailable and mode', any('MemAvailable=' in tx and 'mode=dark' in tx for _, tx in tui.entries))
tui._run_slash('clear', '')
check('tui: /clear resets entries and history', len(tui.entries) == 1 and not tui.history)
check('tui: /quit returns quit sentinel', tui._run_slash('quit', '') == 'quit')

# 4. Bounded memory cap
for i in range(T.MAX_ENTRIES + 50):
    tui._add('meta', f'line {i}')
check('tui: entries buffer stays bounded at MAX_ENTRIES', len(tui.entries) == T.MAX_ENTRIES, len(tui.entries))

# 5. Background worker + in-TUI confirm event round-trip
def fake_handler(prompt, confirm_fn=None, **kw):
    ok = confirm_fn('--- Gate summary: PROBLEMS ---', {'ok': False})
    return {'decision': {'route': 'code'}, 'answer': f'approved={ok}'}

tui2 = T.AskTUI(fake_handler, strict_confirm=True)
tui2._start_task('build something')
for _ in range(50):
    tui2._drain_events()
    if tui2.pending_confirm:
        break
    time.sleep(0.01)
check('tui: worker pauses on pending_confirm without calling raw input()', tui2.pending_confirm is not None)
if tui2.pending_confirm:
    _s, ev, holder = tui2.pending_confirm
    holder['ok'] = True
    tui2.pending_confirm = None
    ev.set()
for _ in range(50):
    tui2._drain_events()
    if not tui2.busy:
        break
    time.sleep(0.01)
check('tui: approving in TUI resumes worker and saves answer + history',
      not tui2.busy and tui2.history and tui2.history[-1]['assistant'] == 'approved=True', tui2.history)

print('ASK TUI UNIT:', 'PASS' if ok_all else 'FAIL')
sys.exit(0 if ok_all else 1)
