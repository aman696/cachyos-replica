"""Unit tests for m5/ask.py (unified Qwen router harness: direct / web / dark / code)."""
import hashlib, json, sys, tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import ask as A   # noqa: E402

ok_all = True
def check(name, cond, detail=''):
    global ok_all
    ok_all &= bool(cond)
    print(('PASS ' if cond else 'FAIL ') + name + (f' ({detail})' if not cond and detail else ''))


def mk_chat(reply_map):
    def f(msgs, max_tokens=200, temperature=0.0, reasoning_effort='off'):
        sys_p = msgs[0]['content'] if msgs else ''
        if 'routing controller' in sys_p:
            return reply_map['route']
        if 'ONLY the verified notes' in sys_p:
            return reply_map['synth']
        return reply_map.get('direct', 'direct reply')
    return f


with tempfile.TemporaryDirectory() as td:
    td = Path(td)

    # 1. Router chooses dark + upgrades plain->short so onion queries actually run
    d1 = A.route_prompt('Find SecureDrop onion directories', chat_fn=mk_chat({
        'route': '{"route":"dark","profile":"plain","query":"securedrop onion","reason":"needs tor"}',
    }))
    check('ask: dark route upgrades plain profile to short',
          d1['route'] == 'dark' and d1['profile'] == 'short' and d1['query'] == 'securedrop onion', d1)

    # 2. Invalid router JSON falls back safely to direct
    d2 = A.route_prompt('hi there', chat_fn=mk_chat({'route': 'not json at all'}))
    check('ask: invalid router JSON falls back safely to direct', d2['route'] == 'direct', d2)

    # 3. Direct prompt skips VM completely
    ran_vm = []
    r3 = A.handle_prompt(
        'What is 2 + 2?',
        chat_fn=mk_chat({'route': '{"route":"direct","reason":"math"}', 'direct': '4'}),
        research_fn=lambda *a, **k: ran_vm.append(a),
        jobs_root=td,
    )
    check('ask: direct route answers without starting any VM', r3['answer'] == '4' and not ran_vm, (r3, ran_vm))

    # 4. Dark route stops cleanly when user declines approval
    job_dir = td / 'mockjob'; clean_dir = job_dir / 'clean'; clean_dir.mkdir(parents=True)
    dos = clean_dir / 'dossier.jsonl'
    dos.write_text(json.dumps({
        'id': 1, 'kind': 'onion', 'claim': 'SecureDrop uses Tor.', 'quote': 'SecureDrop uses Tor.',
        'url': 'http://example.onion/',
    }) + '\n')
    sha = hashlib.sha256(dos.read_bytes()).hexdigest()
    gate_res = {'ok': True, 'notes': 1, 'refused_notes': 0, 'kinds': {'onion': 1}, 'sites': {'example.onion': 1},
                'clean_sha256': {'dossier.jsonl': sha},
                'minicheck': {'status': 'ok', 'flagged': ['n1'], 'scores': {'n1': 0.31}}}
    approved_calls = []
    r4 = A.handle_prompt(
        'Check onion status of SecureDrop',
        chat_fn=mk_chat({'route': '{"route":"dark","profile":"short","query":"securedrop","reason":"onion"}',
                         'synth': 'SecureDrop uses Tor [n1] (flagged).'}),
        research_fn=lambda *a, **k: (0, job_dir, gate_res),
        approve_fn=lambda n: approved_calls.append(n) or True,
        confirm_fn=lambda summary, g: False,
        seamless_read=False,
        jobs_root=td,
    )
    check('ask: declines stop before approval and never synthesize',
          r4['approved'] is False and not approved_calls and 'Stopped before approval' in r4['answer'], r4)

    # 5. Dark route approves, checks MiniCheck flag is passed to synth, and records ledger
    seen_synth = []
    def synth_chat(msgs, max_tokens=200, temperature=0.0, reasoning_effort='off'):
        if 'routing controller' in msgs[0]['content']:
            return '{"route":"dark","profile":"short","query":"securedrop","reason":"onion"}'
        seen_synth.append(msgs[-1]['content'])
        return 'SecureDrop uses Tor [n1].'
    r5 = A.handle_prompt(
        'Check onion status of SecureDrop',
        chat_fn=synth_chat,
        research_fn=lambda *a, **k: (0, job_dir, gate_res),
        approve_fn=lambda n: approved_calls.append(n) or True,
        confirm_fn=lambda summary, g: 'MiniCheck flagged: 1' in summary,
        seamless_read=False,
        jobs_root=td,
    )
    led = json.loads((td / r5['job'] / 'ledger.json').read_text())
    check('ask: approval runs synth with [verifier-flag] caveat and persists ledger',
          r5['approved'] is True and '[verifier-flag: 0.31]' in seen_synth[0] and led['state'] == 'approved',
          (r5, led['state']))

    # 6. Code + dark research builds offline builder after approval
    built = []
    r6 = A.handle_prompt(
        'Write a parser for SecureDrop onion JSON',
        chat_fn=mk_chat({'route': '{"route":"code","needs_research":"dark","profile":"short","query":"securedrop onion","reason":"spec"}',
                         'synth': 'Verified spec [n1].'}),
        research_fn=lambda *a, **k: (0, job_dir, gate_res),
        approve_fn=lambda n: True,
        build_fn=lambda n: built.append(n) or True,
        confirm_fn=lambda s, g: True,
        jobs_root=td,
    )
    check('ask: code+dark route creates offline builder after approval',
          r6['approved'] is True and len(built) == 1 and 'builder-' in r6['answer'], (r6, built))

    # 7. Seamless read-only mode skips [y/N] on clean gate while keeping history & never building
    seen_msgs = []
    def mem_chat(msgs, max_tokens=200, temperature=0.0, reasoning_effort='off'):
        seen_msgs.append(msgs[-1]['content'])
        if 'routing controller' in msgs[0]['content']:
            return '{"route":"dark","profile":"short","query":"securedrop onion","reason":"follow-up"}'
        return 'Follow-up answer [n1].'
    built7 = []
    r7 = A.handle_prompt(
        'dig deeper on Tor',
        chat_fn=mem_chat,
        research_fn=lambda *a, **k: (0, job_dir, gate_res),
        build_fn=lambda n: built7.append(n) or True,
        history=[{'user': 'Tell me about SecureDrop', 'assistant': 'It is for whistleblowers.'}],
        seamless_read=True,
        jobs_root=td,
    )
    check('ask: seamless read-only answers with history and never spawns builder VM',
          r7.get('seamless') is True and not built7 and 'whistleblowers' in seen_msgs[0] and 'whistleblowers' in seen_msgs[1],
          (r7, seen_msgs))

print('ASK HARNESS UNIT:', 'PASS' if ok_all else 'FAIL')
sys.exit(0 if ok_all else 1)
