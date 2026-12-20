#!/usr/bin/env python3
"""cachy-ask: unified single-prompt harness front-end for Qwen4 + cachyos-replica + deepscout.

You type a question or task; Qwen (via the verified offline engine on 127.0.0.1:8095) decides:
  - direct: answer immediately (no VM overhead)
  - web:    run quarantined scout VM over Cloudflare WARP -> gate.py + MiniCheck-FT5 -> [y/N] -> cited answer
  - dark:   run quarantined scout VM over Tor (.onion + web) -> gate.py + MiniCheck-FT5 -> [y/N] -> cited answer
  - code:   optionally research first, then create/open an offline builder VM (network = "none")

Security invariants (CaMeL):
  - Never executes commands from untrusted web/onion text.
  - Fails fast if 127.0.0.1:8095 fails m4/engine_gate.py verification.
  - Clean read-only web/dark answers run seamlessly when gate_ok=True (pass --strict-confirm for [y/N] on every turn).
  - Always requires human [y/N] on gate PROBLEMS or before creating any offline builder-* execution VM.
"""
import argparse, hashlib, importlib.util, json, os, subprocess as sp, sys, time, urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
TOP = HERE.parent
MODEL = os.environ.get('ASK_MODEL', 'qwen4-35b-a3b-ud-iq3_xxs')
ENDPOINT = os.environ.get('ASK_ENDPOINT', 'http://127.0.0.1:8095/v1/chat/completions')
JOBS = Path(os.environ.get('CACHY_RESEARCH_JOBS', '/mnt/shared/AI/vm/cachy-research-jobs'))
RESEARCH_BIN = TOP / 'bin' / 'cachy-research'
VALID_ROUTES = ('direct', 'web', 'dark', 'code')
VALID_PROFILES = ('plain', 'short', 'deep')

sys.path.insert(0, str(HERE))
import harness as H   # noqa: E402

ROUTER_SYSTEM = """You are the routing controller for a local AI harness.
Decide how to handle the user's message. Reply with ONE JSON object and nothing else:
{"route": "direct"|"web"|"dark"|"code", "profile": "plain"|"short"|"deep", "query": "<short search query if web/dark>", "needs_research": "none"|"web"|"dark", "reason": "<one short sentence>"}

Rules:
- "direct": general knowledge, math, explanation, brainstorming, rewriting, local concepts needing no live search.
- "web": needs fresh/recent info, current releases, docs, news, or surface-web verification.
- "dark": mentions .onion, Tor, dark web/darknet, not on surface web, whistleblower/SecureDrop directories, censored/blocked resources, or leak-site research.
- "code": writing, debugging, or refactoring code/scripts/configs (set needs_research to "web" or "dark" only if external docs/info are needed first).
- profile: "plain" (simple web lookup), "short" (normal lookup), "deep" (thorough multi-source research).
Never answer the user's question here; only output the routing JSON."""

SYNTH_SYSTEM = """You are a careful local assistant. Answer the user's question using ONLY the verified notes provided below.
Cite supporting notes inline as [n1], [n2], etc.
If a note is marked [verifier-flag], treat it cautiously and mention the caveat.
If the notes do not answer part of the question, say so plainly instead of guessing. Do not invent URLs or facts."""


def _load_engine_gate():
    gp = TOP / 'm4' / 'engine_gate.py'
    spec = importlib.util.spec_from_file_location('engine_gate', gp)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def check_engine(port=8095):
    mod = _load_engine_gate()
    ok, detail = mod.verify_port(port)
    if ok:
        return True, ''
    return False, '; '.join(detail.get('problems', [])) or 'engine failed verification'


def _chat(messages, max_tokens=1024, temperature=0.2, reasoning_effort='off', endpoint=ENDPOINT, model=MODEL):
    payload = {
        'model': model,
        'messages': messages,
        'max_tokens': max_tokens,
        'temperature': temperature,
        'reasoning_effort': reasoning_effort,
        'chat_template_kwargs': {'enable_thinking': reasoning_effort != 'off'},
    }
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    req = urllib.request.Request(endpoint, data=json.dumps(payload).encode('utf-8'),
                                 headers={'Content-Type': 'application/json'})
    with opener.open(req, timeout=300) as r:
        j = json.loads(r.read())
    return (j['choices'][0]['message'].get('content') or '').strip()


def _first_json(text):
    dec = json.JSONDecoder()
    i = str(text or '').find('{')
    while i != -1:
        try:
            obj = dec.raw_decode(text, i)[0]
            if isinstance(obj, dict):
                return obj
        except ValueError:
            pass
        i = text.find('{', i + 1)
    return None


def _slug(prefix='ask'):
    h = hashlib.sha256(f'{time.time_ns()}'.encode()).hexdigest()[:6]
    return f'{prefix}-{h}'[:16]


QWEN_DIR = Path('/mnt/shared/AI/qwen4')
ABLITERATED_CFG = 'strata-linux/install/strata-qwen4-35b-a3b-abliterated-huihui.json'
MAX_HISTORY_TURNS = 6


def _start_qwen_offline(abliterated=False, restart=False, wait_s=150):
    """Ensure a verified offline Qwen server is listening on 127.0.0.1:8095. Returns True if we started it."""
    ok, why = check_engine(8095)
    if ok:
        return False
    if 'nothing (owned by this user) listens' not in why:
        if not restart:
            raise RuntimeError(f'engine gate refused running server ({why}); pass --restart to restart it offline')
        print('cachy-ask: stopping non-offline Qwen server to restart without --web MCP...', file=sys.stderr)
        sp.run(['bash', 'run-qwen4.sh', '--stop'], cwd=str(QWEN_DIR), check=False)
        for _ in range(20):
            if 'nothing' in check_engine(8095)[1]:
                break
            time.sleep(0.5)
    cmd = ['bash', 'run-qwen4.sh', '--ctx', '131072']
    if abliterated:
        cmd += ['--runcfg', ABLITERATED_CFG]
    print(f'cachy-ask: starting Qwen offline (abliterated={abliterated})...', file=sys.stderr)
    sp.Popen(cmd, cwd=str(QWEN_DIR), stdout=sp.DEVNULL, stderr=sp.DEVNULL, start_new_session=True)
    deadline = time.monotonic() + wait_s
    while time.monotonic() < deadline:
        ok, _ = check_engine(8095)
        if ok:
            print('cachy-ask: Qwen ready (offline, verified by engine gate).', file=sys.stderr)
            return True
        time.sleep(1.5)
    raise RuntimeError(f'timed out waiting {wait_s}s for offline Qwen on 127.0.0.1:8095')


def _stop_qwen():
    print('cachy-ask: stopping Qwen server we started...', file=sys.stderr)
    sp.run(['bash', 'run-qwen4.sh', '--stop'], cwd=str(QWEN_DIR), check=False)


def _format_history(history):
    if not history:
        return ''
    parts = []
    for h in history[-MAX_HISTORY_TURNS:]:
        parts.append(f'User: {str(h["user"])[:400]}\nAssistant: {str(h["assistant"])[:600]}')
    return '\n---\n'.join(parts)


def route_prompt(prompt, chat_fn=_chat, force_net=None, profile_override=None, history=None):
    """Ask Qwen to classify intent into direct / web / dark / code. Safe deterministic fallbacks."""
    if force_net == 'tor':
        return {'route': 'dark', 'profile': profile_override or 'short', 'query': prompt[:200],
                'needs_research': 'none', 'reason': 'forced --force-net tor'}
    if force_net == 'internet':
        return {'route': 'web', 'profile': profile_override or 'short', 'query': prompt[:200],
                'needs_research': 'none', 'reason': 'forced --force-net internet'}
    if force_net == 'none':
        return {'route': 'direct', 'profile': 'plain', 'query': '',
                'needs_research': 'none', 'reason': 'forced --force-net none'}
    hist_txt = _format_history(history)
    user_msg = (f'Recent conversation:\n{hist_txt}\n\nLatest user message:\n{prompt}' if hist_txt else prompt)
    raw = chat_fn([
        {'role': 'system', 'content': ROUTER_SYSTEM},
        {'role': 'user', 'content': user_msg},
    ], max_tokens=220, temperature=0.0, reasoning_effort='off')
    obj = _first_json(raw) or {}
    route = str(obj.get('route') or 'direct').strip().lower()
    if route not in VALID_ROUTES:
        route = 'direct'
    profile = profile_override or str(obj.get('profile') or 'short').strip().lower()
    if profile not in VALID_PROFILES:
        profile = 'short'
    if route == 'web' and profile == 'plain':
        pass
    elif route == 'dark' and profile == 'plain':
        profile = 'short'    # plain profile has 0 onion queries
    nr = str(obj.get('needs_research') or 'none').strip().lower()
    if nr not in ('none', 'web', 'dark'):
        nr = 'none'
    query = ' '.join(str(obj.get('query') or '').split())[:200]
    if route in ('web', 'dark') and not query:
        query = ' '.join(prompt.split())[:200]
    return {
        'route': route,
        'profile': profile,
        'query': query,
        'needs_research': nr,
        'reason': ' '.join(str(obj.get('reason') or '').split())[:160],
    }


def load_dossier_notes(clean_dir, gate_res):
    p = Path(clean_dir) / 'dossier.jsonl'
    if not p.is_file():
        return []
    mc = gate_res.get('minicheck') or {}
    flagged = set(mc.get('flagged') or [])
    scores = mc.get('scores') or {}
    notes = []
    for line in p.read_text('utf-8', 'replace').splitlines():
        if not line.strip():
            continue
        n = json.loads(line)
        nid = f'n{n["id"]}'
        n['_flagged'] = nid in flagged
        n['_mc_score'] = scores.get(nid)
        notes.append(n)
    return notes


def format_gate_summary(name, job_dir, gate_res):
    mc = gate_res.get('minicheck') or {}
    mc_line = ''
    if mc:
        if mc.get('status') == 'ok':
            mc_line = f' | MiniCheck flagged: {len(mc.get("flagged", []))}'
        else:
            mc_line = f' | MiniCheck: {mc.get("status")}'
    sites = ', '.join(list((gate_res.get('sites') or {}).keys())[:6]) or '(none)'
    return '\n'.join([
        f'--- Gate summary for {name}: {"OK" if gate_res.get("ok") else "PROBLEMS"} ---',
        f'Notes kept: {gate_res.get("notes", 0)} (kinds {gate_res.get("kinds", {})}) | Refused: {gate_res.get("refused_notes", 0)}{mc_line}',
        f'Top sites: {sites}',
        f'Full review: {Path(job_dir) / "gate.md"}',
    ])


def synthesize_answer(prompt, notes, chat_fn=_chat, history=None):
    if not notes:
        return 'No verified notes passed the gate for this query.'
    lines = []
    for n in notes[:40]:
        flag = f' [verifier-flag: {n["_mc_score"]:.2f}]' if n.get('_flagged') and n.get('_mc_score') is not None else ''
        lines.append(f'[n{n["id"]}]{flag} ({n.get("kind", "?")}) {n.get("claim", "")}\n  Quote: "{n.get("quote", "")[:350]}"\n  Source: {n.get("url", "")}')
    ctx = '\n'.join(lines)
    hist_txt = _format_history(history)
    hist_block = f'Recent conversation:\n{hist_txt}\n\n' if hist_txt else ''
    return chat_fn([
        {'role': 'system', 'content': SYNTH_SYSTEM},
        {'role': 'user', 'content': f'{hist_block}User question:\n{prompt}\n\nVerified notes:\n{ctx}\n\nWrite a concise, well-cited answer.'},
    ], max_tokens=1400, temperature=0.2, reasoning_effort='off')


def _default_run_research(name, question, net, profile, use_minicheck=True, js_fallback=False, driver='hybrid'):
    cmd = [str(RESEARCH_BIN), 'run', name, question, '--net', net, '--profile', profile, '--driver', driver]
    if use_minicheck:
        cmd.append('--minicheck')
    if js_fallback:
        cmd += ['--js-fallback', 'on']
    r = sp.run(cmd, check=False)
    job_dir = JOBS / name
    gp = job_dir / 'gate.json'
    if not gp.is_file():
        return r.returncode, job_dir, {'ok': False, 'notes': 0, 'refused_notes': 0, 'sites': {}}
    return r.returncode, job_dir, json.loads(gp.read_text('utf-8'))


def _default_approve(name):
    return sp.run([str(RESEARCH_BIN), 'approve', name], check=False).returncode == 0


def _default_build(name):
    return sp.run([str(RESEARCH_BIN), 'build', name], check=False).returncode == 0


def handle_prompt(prompt, chat_fn=_chat, research_fn=_default_run_research,
                  approve_fn=_default_approve, build_fn=_default_build,
                  confirm_fn=None, dry_route=False, force_net=None,
                  profile_override=None, use_minicheck=True, js_fallback=False,
                  jobs_root=JOBS, history=None, seamless_read=True):
    dec = route_prompt(prompt, chat_fn=chat_fn, force_net=force_net, profile_override=profile_override, history=history)
    if dry_route:
        return {'decision': dec, 'answer': json.dumps(dec, indent=2), 'job': None, 'approved': False}
    route = dec['route']
    if route == 'direct':
        msgs = []
        for h in (history or [])[-MAX_HISTORY_TURNS:]:
            msgs += [{'role': 'user', 'content': str(h['user'])[:2000]}, {'role': 'assistant', 'content': str(h['assistant'])[:2000]}]
        msgs.append({'role': 'user', 'content': prompt})
        ans = chat_fn(msgs, max_tokens=1500, temperature=0.3, reasoning_effort='low')
        return {'decision': dec, 'answer': ans, 'job': None, 'approved': None}
    research_mode = route if route in ('web', 'dark') else dec['needs_research']
    if route == 'code' and research_mode == 'none':
        ans = (f'[route=code] No web/dark research needed ({dec["reason"]}).\n'
               'Run an offline builder session (network="none") with `cachy-dev` for file edits/tests, '
               'or re-run with `--force-net tor|internet` to research docs first.')
        return {'decision': dec, 'answer': ans, 'job': None, 'approved': None}
    net = 'tor' if research_mode == 'dark' else 'internet'
    name = _slug('dark' if net == 'tor' else 'web')
    job_dir = Path(jobs_root) / name
    led = H.TaskLedger(job_dir / 'ledger.json')
    led.init(name, prompt, subquestions=[dec['query']])
    led.start_research(net)
    print(f'cachy-ask: routing to {research_mode} search (net={net}, profile={dec["profile"]}, job={name}) — {dec["reason"]}', file=sys.stderr)
    _rc, actual_dir, gate_res = research_fn(name, dec['query'], net, dec['profile'],
                                            use_minicheck=use_minicheck, js_fallback=js_fallback)
    led.record_gate(gate_res)
    summary = format_gate_summary(name, actual_dir, gate_res)
    print('\n' + summary, file=sys.stderr)
    # Seamless read-only mode: if gate passed and this is pure chat synthesis (no code/VM execution), answer right away.
    # Always require explicit human confirmation if gate reported PROBLEMS, or before spawning any builder VM.
    auto_ok = bool(seamless_read and route in ('web', 'dark') and gate_res.get('ok'))
    if auto_ok:
        notes = load_dossier_notes(Path(actual_dir) / 'clean', gate_res)
        answer = synthesize_answer(prompt, notes, chat_fn=chat_fn, history=history)
        return {'decision': dec, 'answer': answer, 'job': name, 'approved': False, 'gate': gate_res, 'seamless': True}
    if confirm_fn is None:
        try:
            prompt_lbl = 'Approve these verified notes to build offline VM? [y/N]: ' if route == 'code' else 'Approve these verified notes to answer your prompt? [y/N]: '
            ans_yn = input(prompt_lbl).strip().lower()
        except EOFError:
            ans_yn = 'n'
        approved = ans_yn in ('y', 'yes')
    else:
        approved = bool(confirm_fn(summary, gate_res))
    if not approved:
        return {'decision': dec, 'answer': f'Stopped before approval. Review {Path(actual_dir) / "gate.md"} and run `cachy-research approve {name}` when ready.',
                'job': name, 'approved': False, 'gate': gate_res}
    if not approve_fn(name):
        return {'decision': dec, 'answer': f'Approval failed for {name}.', 'job': name, 'approved': False, 'gate': gate_res}
    led.approve('human', Path(actual_dir) / 'clean')
    notes = load_dossier_notes(Path(actual_dir) / 'clean', gate_res)
    answer = synthesize_answer(prompt, notes, chat_fn=chat_fn, history=history)
    if route == 'code':
        if build_fn(name):
            led.start_build('none')
            answer += f'\n\nOffline builder created: `builder-{name}` (network="none", approved notes at /workspace/dossier/).'
    return {'decision': dec, 'answer': answer, 'job': name, 'approved': True, 'gate': gate_res}


def _run_rpc(a, seamless):
    """Line-delimited JSON RPC backend for the native Rust TUI (stdin commands -> stdout events)."""
    def emit(obj):
        sys.stdout.write(json.dumps(obj, ensure_ascii=False) + '\n')
        sys.stdout.flush()

    class _RpcStderr:
        def __init__(self):
            self._buf = ''
        def write(self, s):
            self._buf += str(s)
            while '\n' in self._buf:
                ln, self._buf = self._buf.split('\n', 1)
                ln = ln.strip()
                if ln:
                    emit({'type': 'status', 'line': ln})
                    if ln.startswith(('--- Gate', 'Notes kept:', 'Top sites:', 'Full review:', 'cachy-ask: routing')):
                        emit({'type': 'meta', 'line': ln})
            return len(s)
        def flush(self):
            pass

    label = 'qwen4-abliterated' if a.abliterated else 'qwen4-offline'
    emit({'type': 'ready', 'model': label, 'minicheck': not a.no_minicheck,
          'js_fallback': bool(a.js_fallback), 'strict_confirm': bool(a.strict_confirm)})
    history = []
    old_err = sys.stderr

    def confirm_cb(summary, _gate_res):
        emit({'type': 'confirm', 'summary': summary})
        while True:
            raw = sys.stdin.readline()
            if not raw:
                return False
            try:
                msg = json.loads(raw)
            except ValueError:
                continue
            if msg.get('cmd') == 'confirm':
                return bool(msg.get('ok'))
            if msg.get('cmd') == 'quit':
                return False

    while True:
        raw = sys.stdin.readline()
        if not raw:
            break
        try:
            msg = json.loads(raw)
        except ValueError:
            continue
        cmd = msg.get('cmd')
        if cmd == 'quit':
            break
        if cmd == 'clear':
            history.clear()
            emit({'type': 'meta', 'line': 'Cleared chat memory.'})
            continue
        if cmd != 'ask':
            continue
        prompt = str(msg.get('prompt') or '').strip()
        if not prompt:
            continue
        sys.stderr = _RpcStderr()
        try:
            res = handle_prompt(
                prompt,
                confirm_fn=confirm_cb,
                dry_route=a.dry_route,
                force_net=msg.get('force_net', a.force_net),
                profile_override=msg.get('profile', a.profile),
                use_minicheck=not a.no_minicheck,
                js_fallback=a.js_fallback,
                history=history,
                seamless_read=seamless,
            )
            ans = str(res.get('answer') or '')
            route = (res.get('decision') or {}).get('route', 'auto')
            history.append({'user': prompt, 'assistant': ans})
            if len(history) > 12:
                history = history[-12:]
            emit({'type': 'answer', 'route': route, 'text': ans, 'turns': len(history)})
        except Exception as e:
            emit({'type': 'error', 'text': f'{type(e).__name__}: {e}'})
        finally:
            sys.stderr = old_err


def main(argv=None):
    p = argparse.ArgumentParser(prog='cachy-ask', description='Unified seamless harness for Qwen4 + cachyos-replica + deepscout')
    p.add_argument('prompt', nargs='*', help='Question or task (omit for continuous interactive chat)')
    p.add_argument('--abliterated', action='store_true', help='Use abliterated Qwen4 (auto-starts offline if not running)')
    p.add_argument('--start', action='store_true', help='Auto-start offline Qwen4 if not running (stops on exit)')
    p.add_argument('--restart', action='store_true', help='Restart a running --web Qwen server cleanly in offline mode')
    p.add_argument('--strict-confirm', action='store_true', help='Always ask [y/N] even for clean read-only research answers')
    p.add_argument('--dry-route', action='store_true', help='Print routing decision JSON without running a VM')
    p.add_argument('--profile', choices=VALID_PROFILES, default=None, help='Override search profile')
    p.add_argument('--force-net', choices=('tor', 'internet', 'none'), default=None, help='Force route (skip router)')
    p.add_argument('--no-minicheck', action='store_true', help='Skip host MiniCheck-FT5 verification')
    p.add_argument('--js-fallback', action='store_true', help='Enable Lightpanda sibling js-fetch fallback')
    p.add_argument('--plain', action='store_true', help='Use plain line REPL')
    p.add_argument('--rpc', action='store_true', help='Run JSON-lines RPC backend for the native Rust TUI')
    a = p.parse_args(argv)
    started_qwen = False
    try:
        if a.abliterated or a.start or a.restart:
            started_qwen = _start_qwen_offline(abliterated=a.abliterated, restart=a.restart)
        else:
            ok_eng, why_eng = check_engine(8095)
            if not ok_eng:
                msg = (f'cachy-ask: model on 127.0.0.1:8095 failed engine gate ({why_eng})\n'
                       'Run with `--abliterated --restart` (or `qwen --stop && qwen --abliterated --no-web`)')
                if a.rpc:
                    print(json.dumps({'type': 'fatal', 'text': msg}), flush=True)
                else:
                    print(msg, file=sys.stderr)
                return 1
        seamless = not a.strict_confirm
        if a.rpc:
            _run_rpc(a, seamless)
            return 0
        if a.prompt:
            res = handle_prompt(' '.join(a.prompt), dry_route=a.dry_route, force_net=a.force_net,
                                profile_override=a.profile, use_minicheck=not a.no_minicheck,
                                js_fallback=a.js_fallback, seamless_read=seamless)
            print(res['answer'])
            return 0
        history = []
        print('cachy-ask interactive harness (auto-routes direct / web / dark / code; empty line or Ctrl-D to exit).')
        while True:
            try:
                line = input('\nask> ').strip()
            except (EOFError, KeyboardInterrupt):
                print()
                break
            if not line:
                break
            res = handle_prompt(line, dry_route=a.dry_route, force_net=a.force_net,
                                profile_override=a.profile, use_minicheck=not a.no_minicheck,
                                js_fallback=a.js_fallback, history=history, seamless_read=seamless)
            print('\n' + res['answer'])
            history.append({'user': line, 'assistant': res['answer']})
        return 0
    except RuntimeError as e:
        print(f'cachy-ask: {e}', file=sys.stderr)
        return 1
    finally:
        if started_qwen:
            _stop_qwen()


if __name__ == '__main__':
    sys.exit(main())
