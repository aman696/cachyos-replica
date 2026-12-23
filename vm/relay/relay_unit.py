"""Host-only tests of the relay policy (check_request)."""
import importlib.util, json, sys
from pathlib import Path
s = importlib.util.spec_from_file_location('relay', Path(__file__).resolve().parent / 'relay.py'); R = importlib.util.module_from_spec(s); s.loader.exec_module(R)
M = R.MODEL; msg = [{'role': 'user', 'content': 'hi'}]
def body(**kw): return json.dumps({'model': M, 'messages': msg, **kw}).encode()
cases = [
 ('valid chat request', 'POST', '/v1/chat/completions', body(stream=True), True),
 ('GET /v1/models', 'GET', '/v1/models', b'', True),
 ('admin route', 'POST', '/admin/shutdown', b'{}', False),
 ('slots/props route', 'GET', '/props', b'', False),
 ('completions route (not chat)', 'POST', '/v1/completions', body(), False),
 ('strata_mcp', 'POST', '/v1/chat/completions', body(strata_mcp=True), False),
 ('mcp_servers', 'POST', '/v1/chat/completions', body(mcp_servers=['x']), False),
 ('other model', 'POST', '/v1/chat/completions', json.dumps({'model': 'gpt-x', 'messages': msg}).encode(), False),
 ('n=4 (parallel samples)', 'POST', '/v1/chat/completions', body(n=4), False),
 ('temperature 5', 'POST', '/v1/chat/completions', body(temperature=5), False),
 ('non-function tool', 'POST', '/v1/chat/completions', body(tools=[{'type': 'web_search'}]), False),
 ('chat_template_kwargs extra key', 'POST', '/v1/chat/completions', body(chat_template_kwargs={'enable_thinking': True, 'tools_host': 1}), False),
 ('body over 2 MiB', 'POST', '/v1/chat/completions', body(stop='x' * (3 * 2**20)), False),
 ('not JSON', 'POST', '/v1/chat/completions', b'{oops', False),
 ('missing messages', 'POST', '/v1/chat/completions', json.dumps({'model': M}).encode(), False),
]
ok_all = True
for name, m, p, b, want in cases:
    ok, clean, info = R.check_request(m, p, b)
    good = ok == want; ok_all &= good
    print(('PASS ' if good else 'FAIL ') + f'{name:<34} -> {"allowed" if ok else "refused: " + str(info["denied"])[:70]}')
ok, clean, info = R.check_request('POST', '/v1/chat/completions', body(max_tokens=10**6, seed=7, logit_bias={'1': 5}, user='x'))
c = json.loads(clean); good = ok and c['max_tokens'] == R.MAX_TOKENS_CAP and 'logit_bias' not in c and 'seed' not in c and sorted(info['dropped']) == ['logit_bias', 'seed', 'user']
ok_all &= good; print(('PASS ' if good else 'FAIL ') + f'clamp max_tokens 1e6 -> {c["max_tokens"]}, drop unknown fields {info["dropped"]}')
ok, clean, info = R.check_request('POST', '/v1/chat/completions', body())
good = ok and json.loads(clean)['max_tokens'] == R.MAX_TOKENS_CAP; ok_all &= good
print(('PASS ' if good else 'FAIL ') + 'missing max_tokens gets the cap')
# --- nested content and tool schemas (M4.3), mutations of a real captured agent request ---
import copy
golden = json.loads((Path(__file__).resolve().parent / 'fixtures' / 'agent-request.json').read_text())
def mut(f):
    r = copy.deepcopy(golden); f(r); return json.dumps(r).encode()
def first(r, role): return next(m for m in r['messages'] if m['role'] == role)
def first_call(r): return next(m for m in r['messages'] if m.get('tool_calls'))['tool_calls'][0]
def set_(d, k, v): d[k] = v
nested = [
 ('real agent request (golden)', mut(lambda r: None), True),
 ('image part in user content', mut(lambda r: first(r, 'user')['content'].append({'type': 'image_url', 'image_url': {'url': 'http://x/y.png'}})), False),
 ('extra key in a text part', mut(lambda r: first(r, 'user')['content'][0].update(cache_control={'type': 'x'})), False),
 ('unknown role "function"', mut(lambda r: r['messages'].append({'role': 'function', 'name': 'x', 'content': 'y'})), False),
 ('unknown key on a message', mut(lambda r: first(r, 'developer').update(mcp_server='host')), False),
 ('tool call to a tool not allowed', mut(lambda r: first_call(r)['function'].update(name='fetch')), False),
 ('tool call arguments not JSON', mut(lambda r: first_call(r)['function'].update(arguments='{bad')), False),
 ('tool call arguments a list', mut(lambda r: first_call(r)['function'].update(arguments='[1]')), False),
 ('tool call id with odd characters', mut(lambda r: first_call(r).update(id='a b/../c')), False),
 ('tool result for an unknown call', mut(lambda r: first(r, 'tool').update(tool_call_id='nosuchcall')), False),
 ('content as a number', mut(lambda r: first(r, 'developer').update(content=5)), False),
 ('extra tool "fetch" offered', mut(lambda r: r['tools'].append({'type': 'function', 'function': {'name': 'fetch', 'parameters': {'type': 'object'}}})), False),
 ('duplicate tool', mut(lambda r: r['tools'].append(copy.deepcopy(r['tools'][0]))), False),
 ('tool renamed to "fetch" (count stays 4)', mut(lambda r: r['tools'][3]['function'].update(name='fetch')), False),
 ('duplicate tool (count stays 4)', mut(lambda r: r['tools'].__setitem__(3, copy.deepcopy(r['tools'][0]))), False),
 ('history calls a tool not offered now', mut(lambda r: r.__setitem__('tools', [t for t in r['tools'] if t['function']['name'] != first_call(r)['function']['name']])), False),
 ('schema with $ref', mut(lambda r: r['tools'][0]['function']['parameters']['properties']['path'].update({'$ref': 'http://x/s.json'})), False),
 ('schema with unknown keyword', mut(lambda r: r['tools'][1]['function']['parameters'].update({'x-host-exec': True})), False),
 ('schema top level not object', mut(lambda r: r['tools'][1]['function'].update(parameters={'type': 'string'})), False),
 ('schema bad type name', mut(lambda r: r['tools'][1]['function']['parameters']['properties']['command'].update(type='file')), False),
 ('schema required names a missing property', mut(lambda r: r['tools'][1]['function']['parameters']['required'].append('ghost')), False),
 ('extra key on tool function', mut(lambda r: r['tools'][0]['function'].update(server='host')), False),
 ('tool_choice names a tool not allowed', mut(lambda r: set_(r, 'tool_choice', {'type': 'function', 'function': {'name': 'fetch'}})), False),
 ('tool_choice for an allowed tool', mut(lambda r: set_(r, 'tool_choice', {'type': 'function', 'function': {'name': 'bash'}})), True),
 ('schema nested 10 deep', mut(lambda r: r['tools'][1]['function']['parameters']['properties'].update(
     deep=__import__('functools').reduce(lambda a, _: {'type': 'array', 'items': a}, range(10), {'type': 'string'}))), False),
]
for name, b, want in nested:
    ok, clean, info = R.check_request('POST', '/v1/chat/completions', b)
    good = ok == want; ok_all &= good
    print(('PASS ' if good else 'FAIL ') + f'{name:<44} -> {"allowed" if ok else "refused: " + str(info["denied"])[:80]}')
ok, clean, info = R.check_request('POST', '/v1/chat/completions', mut(lambda r: None))
good = ok and json.loads(clean)['messages'] == golden['messages'] and json.loads(clean)['tools'] == golden['tools']
ok_all &= good; print(('PASS ' if good else 'FAIL ') + 'golden request is forwarded unchanged after rebuilding')
# --- reasoning_effort off/xhigh + scout tool_profile ---
for eff in ('off', 'xhigh'):
    ok, _, info = R.check_request('POST', '/v1/chat/completions', body(reasoning_effort=eff))
    ok_all &= ok; print(('PASS ' if ok else 'FAIL ') + f'reasoning_effort={eff} allowed')
scout_tools = [{'type': 'function', 'function': {'name': 'search', 'parameters': {'type': 'object', 'properties': {'q': {'type': 'string'}}}}},
               {'type': 'function', 'function': {'name': 'note', 'parameters': {'type': 'object'}}}]
ok_s, _, _ = R.check_request('POST', '/v1/chat/completions', body(tools=scout_tools), tool_profile='scout')
ok_cd, _, _ = R.check_request('POST', '/v1/chat/completions', body(tools=scout_tools), tool_profile='coding')
ok_sb, _, _ = R.check_request('POST', '/v1/chat/completions', body(tools=[{'type': 'function', 'function': {'name': 'bash', 'parameters': {'type': 'object'}}}]), tool_profile='scout')
ok_badp, _, _ = R.check_request('POST', '/v1/chat/completions', body(), tool_profile='unknown')
for label, good in [('scout profile allows search/note', ok_s), ('coding profile refuses scout search tool', not ok_cd),
                    ('scout profile refuses bash exec tool', not ok_sb), ('unknown tool_profile refused', not ok_badp)]:
    ok_all &= good; print(('PASS ' if good else 'FAIL ') + label)
# --- multiplexed relay (HostRelay <-> relay_guest.Port) ---
import http.server, socket, tempfile, threading, time
rg_spec = importlib.util.spec_from_file_location('relay_guest', Path(__file__).resolve().parent / 'relay_guest.py')
RG = importlib.util.module_from_spec(rg_spec); rg_spec.loader.exec_module(RG)
order = []
class MuxMock(http.server.BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'
    def log_message(self, *a): pass
    def do_POST(self):
        d = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        tag = d['messages'][0]['content']
        if tag == 'slow': time.sleep(0.25)
        order.append(tag)
        out = json.dumps({'choices': [{'message': {'content': f'reply:{tag}'}}]}).encode()
        self.send_response(200); self.send_header('Content-Type', 'application/json'); self.send_header('Content-Length', str(len(out))); self.end_headers(); self.wfile.write(out)
msrv = http.server.ThreadingHTTPServer(('127.0.0.1', 0), MuxMock)
threading.Thread(target=msrv.serve_forever, daemon=True).start()
with tempfile.TemporaryDirectory() as td:
    sp = Path(td) / 'relay2.sock'
    rlog = []
    hr = R.HostRelay(sp, msrv.server_address[1], rlog); hr.start()
    cs = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM); cs.connect(str(sp))
    p = RG.Port.__new__(RG.Port)
    p.fd = cs.fileno(); p.buf = bytearray(); p.wlock = threading.Lock(); p.qlock = threading.Lock()
    p.pending = {}; p.next_id = 0; p.dead = False
    threading.Thread(target=p._reader, daemon=True).start()
    res = {}
    def call(tag):
        env = json.dumps({'method': 'POST', 'path': '/v1/chat/completions', 'body': json.dumps({'model': M, 'messages': [{'role': 'user', 'content': tag}]})}).encode()
        rid, q = p.request(env)
        chunks = []
        while True:
            ev = q.get(timeout=5)
            if ev[0] == 'CHUNK': chunks.append(ev[1])
            elif ev[0] in ('END', 'ERR'): break
        p.done(rid); res[tag] = json.loads(b''.join(chunks))['choices'][0]['message']['content']
    t1 = threading.Thread(target=call, args=('slow',)); t1.start(); time.sleep(0.05)
    t2 = threading.Thread(target=call, args=('fast',)); t2.start()
    t1.join(5); t2.join(5)
    good = (res == {'slow': 'reply:slow', 'fast': 'reply:fast'} and order == ['fast', 'slow'])
    ok_all &= good; print(('PASS ' if good else 'FAIL ') + f'mux: fast overtakes slow ({order})')
    # legacy single-request frame compatibility
    cs2_sp = Path(td) / 'relay3.sock'
    hr2 = R.HostRelay(cs2_sp, msrv.server_address[1], []); hr2.start()
    ls = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM); ls.connect(str(cs2_sp))
    env = json.dumps({'method': 'POST', 'path': '/v1/chat/completions', 'body': json.dumps({'model': M, 'messages': [{'role': 'user', 'content': 'legacy'}]})}).encode()
    ls.sendall(f'REQ {len(env)}\n'.encode() + env)
    lf = ls.makefile('rb'); status_line = lf.readline(); chk = lf.readline(); payload = lf.read(int(chk.split()[1])); end_l = lf.readline()
    good_leg = status_line.startswith(b'RSP 200 ') and end_l == b'END\n' and b'reply:legacy' in payload
    ok_all &= good_leg; print(('PASS ' if good_leg else 'FAIL ') + 'mux: legacy REQ <len> framing stays compatible')
    # non-string method/path/body must return 400 cleanly (never crash relay thread)
    bad_chk_ok, _, _ = R.check_request('POST', 12345, b'{}')
    bad_m_ok, _, _ = R.check_request(['POST'], '/v1/chat/completions', b'{}')
    bad_env = json.dumps({'method': 'POST', 'path': 12345, 'body': '{}'}).encode()
    ls.sendall(f'REQ {len(bad_env)}\n'.encode() + bad_env)
    b_status = lf.readline(); b_chk = lf.readline(); _ = lf.read(int(b_chk.split()[1])); b_end = lf.readline()
    good_bad = (not bad_chk_ok and not bad_m_ok and b_status.startswith(b'RSP 400 ') and b_end == b'END\n')
    ok_all &= good_bad; print(('PASS ' if good_bad else 'FAIL ') + 'relay: non-string method/path returns 400 without crashing')
    ls.close(); hr2.stop_flag = True; hr2.close()
    cs.close(); hr.stop_flag = True; hr.close()
msrv.shutdown()
# a client that goes away (or stops reading) with a full queue must not block the reader for every other request
def _mux_port():
    a, b = socket.socketpair()
    q = RG.Port.__new__(RG.Port)
    q.fd = a.fileno(); q.buf = bytearray(); q.wlock = threading.Lock(); q.qlock = threading.Lock()
    q.pending = {}; q.next_id = 0; q.dead = False; q._socks = (a, b)
    threading.Thread(target=q._reader, daemon=True).start()
    return q, b
def _second_request_works(leave):
    q, b = _mux_port()
    r1, q1 = q.request(b'{}')
    threading.Thread(target=lambda: [b.sendall(f'CHUNK {r1} 1\nx'.encode()) for _ in range(400)], daemon=True).start()
    end = time.monotonic() + 5
    while not q1.full() and time.monotonic() < end: time.sleep(0.01)
    time.sleep(0.1)                                      # the reader is now waiting for room in q1
    if leave: q.done(r1)
    r2, q2 = q.request(b'{}'); b.sendall(f'RSP {r2} 200 text/plain\nEND {r2}\n'.encode())
    try: return q2.get(timeout=5)[0] == 'RSP'
    except Exception: return False
RG.STALL_TIMEOUT = 1
for name, leave in (('client that left', True), ('client that stopped reading', False)):
    good = _second_request_works(leave)
    ok_all &= good; print(('PASS ' if good else 'FAIL ') + f'mux: {name} does not block other requests')
print('RELAY UNIT:', 'PASS' if ok_all else 'FAIL'); sys.exit(0 if ok_all else 1)
