"""M4 host side: restricted inference relay (guest virtio-serial port -> host HTTP backend) and a scripted mock
OpenAI-compatible server. The relay is the only path from a guest to any model; it never offers host tools."""
import http.client, http.server, json, os, re, socket, threading, time, uuid

MODEL = 'qwen4-35b-a3b-ud-iq3_xxs'
EXTRA_MODELS = {'mirothinker-v1.5-30b'}
ALLOWED_ROUTES = {('POST', '/v1/chat/completions'), ('GET', '/v1/models')}
MAX_REQ = 2 * 2**20            # request body
MAX_RESP = 16 * 2**20          # streamed response
MAX_SECONDS = 900              # wall time per request
MAX_TOKENS_CAP = 32768
DENY_KEYS = re.compile(r'^(strata|mcp|tools_host|server_tools|web_search|plugins|extra_body|api_key|base_url|n$|logprobs|top_logprobs)', re.I)
# field -> validator (returns cleaned value or raises ValueError)
def _num(lo, hi):
    def f(v):
        if isinstance(v, bool) or not isinstance(v, (int, float)) or not lo <= v <= hi: raise ValueError(f'out of range [{lo},{hi}]')
        return v
    return f
def _tokens(v):
    if isinstance(v, bool) or not isinstance(v, int) or v < 1: raise ValueError('not a positive int')
    return min(v, MAX_TOKENS_CAP)
def _model(v):
    allowed = {MODEL} | (EXTRA_MODELS if os.environ.get('CACHY_ALLOW_LLAMA_SERVER') == '1' else set())
    if v not in allowed: raise ValueError(f'model not allowed: {str(v)[:60]}')
    return v
TOOL_PROFILES = {
    'coding': ('read', 'bash', 'edit', 'write'),
    'scout': ('search', 'open', 'read', 'find', 'note', 'verify', 'track', 'status', 'finish'),
}
TOOL_NAMES = TOOL_PROFILES['coding']                 # default profile: a coding agent in the guest
MAX_TEXT = 1 * 2**20                                 # one text field
SCHEMA_KEYS = {'type', 'properties', 'required', 'items', 'description', 'enum', 'default', 'additionalProperties', 'anyOf', 'oneOf',
               'allOf', 'minimum', 'maximum', 'minItems', 'maxItems', 'minLength', 'maxLength', 'pattern', 'const', 'title', 'format'}
SCHEMA_TYPES = {'object', 'string', 'number', 'integer', 'boolean', 'array', 'null'}
def _text(v, where):
    if not isinstance(v, str) or len(v) > MAX_TEXT: raise ValueError(f'{where}: not a string up to {MAX_TEXT}')
    return v
def _content(v, where, allow_none=False):
    """string, or a list of text parts only (no images, files, audio or URLs)"""
    if v is None and allow_none: return None
    if isinstance(v, str): return _text(v, where)
    if not isinstance(v, list) or len(v) > 256: raise ValueError(f'{where}: content must be a string or a list of text parts')
    out = []
    for i, p in enumerate(v):
        if not isinstance(p, dict) or p.get('type') != 'text' or set(p) - {'type', 'text'}: raise ValueError(f'{where}[{i}]: only text parts')
        out.append({'type': 'text', 'text': _text(p.get('text'), f'{where}[{i}].text')})
    return out
def _id(v, where):
    if not isinstance(v, str) or not re.fullmatch(r'[A-Za-z0-9_.:\-]{1,128}', v): raise ValueError(f'{where}: bad id')
    return v
def _tool_name(v, where, allowed=TOOL_NAMES):
    if v not in allowed: raise ValueError(f'{where}: tool not allowed: {str(v)[:40]}')
    return v
def _keys(m, allowed, where):
    extra = set(m) - allowed
    if extra: raise ValueError(f'{where}: unexpected key(s) {sorted(extra)[:5]}')
def _messages(v, allowed_tools=TOOL_NAMES):
    if not isinstance(v, list) or not v or len(v) > 4000: raise ValueError('messages must be a non-empty list of at most 4000')
    out, call_ids = [], set()
    for i, m in enumerate(v):
        w = f'messages[{i}]'
        if not isinstance(m, dict): raise ValueError(f'{w}: not an object')
        role = m.get('role')
        if role in ('system', 'developer', 'user'):
            _keys(m, {'role', 'content', 'name'}, w); c = {'role': role, 'content': _content(m.get('content'), w + '.content')}
        elif role == 'assistant':
            _keys(m, {'role', 'content', 'tool_calls', 'reasoning_content', 'reasoning'}, w)
            c = {'role': role, 'content': _content(m.get('content'), w + '.content', allow_none=True)}
            for k in ('reasoning_content', 'reasoning'):
                if m.get(k) is not None: c[k] = _text(m[k], f'{w}.{k}')
            if m.get('tool_calls') is not None:
                tcs = m['tool_calls']
                if not isinstance(tcs, list) or len(tcs) > 64: raise ValueError(f'{w}.tool_calls: not a list of at most 64')
                c['tool_calls'] = []
                for j, tc in enumerate(tcs):
                    wj = f'{w}.tool_calls[{j}]'
                    if not isinstance(tc, dict) or tc.get('type') != 'function' or not isinstance(tc.get('function'), dict): raise ValueError(f'{wj}: only function calls')
                    _keys(tc, {'id', 'type', 'function'}, wj); _keys(tc['function'], {'name', 'arguments'}, wj + '.function')
                    args = _text(tc['function'].get('arguments'), wj + '.arguments')
                    try: a = json.loads(args)
                    except ValueError: raise ValueError(f'{wj}.arguments: not JSON')
                    if not isinstance(a, dict): raise ValueError(f'{wj}.arguments: not an object')
                    cid = _id(tc.get('id'), wj + '.id'); call_ids.add(cid)
                    c['tool_calls'].append({'id': cid, 'type': 'function', 'function': {'name': _tool_name(tc['function'].get('name'), wj + '.name', allowed_tools), 'arguments': args}})
            if c['content'] is None and not c.get('tool_calls'): raise ValueError(f'{w}: empty assistant message')
        elif role == 'tool':
            _keys(m, {'role', 'content', 'tool_call_id', 'name'}, w)
            cid = _id(m.get('tool_call_id'), w + '.tool_call_id')
            if cid not in call_ids: raise ValueError(f'{w}: tool result for unknown call {cid[:40]}')
            c = {'role': 'tool', 'tool_call_id': cid, 'content': _content(m.get('content'), w + '.content')}
        else: raise ValueError(f'{w}: role not allowed: {str(role)[:20]}')
        out.append(c)
    return out
def _schema(x, where, depth=0):
    if depth > 8: raise ValueError(f'{where}: schema nested deeper than 8')
    if not isinstance(x, dict): raise ValueError(f'{where}: schema node not an object')
    _keys(x, SCHEMA_KEYS, where)
    t = x.get('type')
    for tt in (t if isinstance(t, list) else [t] if t is not None else []):
        if tt not in SCHEMA_TYPES: raise ValueError(f'{where}.type: {str(tt)[:20]}')
    for k in ('description', 'title', 'pattern', 'format'):
        if k in x and (not isinstance(x[k], str) or len(x[k]) > 8192): raise ValueError(f'{where}.{k}: bad')
    if 'properties' in x:
        if not isinstance(x['properties'], dict) or len(x['properties']) > 64: raise ValueError(f'{where}.properties: bad')
        for k, sub in x['properties'].items():
            if not re.fullmatch(r'[A-Za-z_][A-Za-z0-9_]{0,63}', k): raise ValueError(f'{where}.properties: bad name {k[:20]}')
            _schema(sub, f'{where}.{k}', depth + 1)
    if 'required' in x and (not isinstance(x['required'], list) or not all(isinstance(r, str) and r in x.get('properties', {}) for r in x['required'])):
        raise ValueError(f'{where}.required: bad')
    if 'items' in x: _schema(x['items'], where + '.items', depth + 1)
    if isinstance(x.get('additionalProperties'), dict): _schema(x['additionalProperties'], where + '.additionalProperties', depth + 1)
    elif 'additionalProperties' in x and not isinstance(x['additionalProperties'], bool): raise ValueError(f'{where}.additionalProperties: bad')
    for k in ('anyOf', 'oneOf', 'allOf'):
        if k in x:
            if not isinstance(x[k], list) or len(x[k]) > 16: raise ValueError(f'{where}.{k}: bad')
            for i, sub in enumerate(x[k]): _schema(sub, f'{where}.{k}[{i}]', depth + 1)
    if 'enum' in x and (not isinstance(x['enum'], list) or len(x['enum']) > 64): raise ValueError(f'{where}.enum: bad')
    return x
def _tools(v, allowed_tools=TOOL_NAMES):
    if not isinstance(v, list) or len(v) > len(allowed_tools): raise ValueError(f'tools must be a list of at most {len(allowed_tools)}')
    out, seen = [], set()
    for i, t in enumerate(v):
        w = f'tools[{i}]'
        if not isinstance(t, dict) or t.get('type') != 'function' or not isinstance(t.get('function'), dict): raise ValueError('tools: only function tools')
        _keys(t, {'type', 'function'}, w); f = t['function']; _keys(f, {'name', 'description', 'parameters', 'strict'}, w + '.function')
        name = _tool_name(f.get('name'), w + '.name', allowed_tools)
        if name in seen: raise ValueError(f'{w}: duplicate tool {name}')
        seen.add(name)
        if len(json.dumps(f)) > 32768: raise ValueError(f'{w}: definition over 32 KiB')
        params = _schema(f.get('parameters'), w + '.parameters')
        if params.get('type') != 'object': raise ValueError(f'{w}.parameters: top level must be an object schema')
        fn = {'name': name, 'description': _text(f.get('description', ''), w + '.description')[:8192], 'parameters': params}
        if 'strict' in f: fn['strict'] = _bool(f['strict'])
        out.append({'type': 'function', 'function': fn})
    return out
def _tool_choice(v, allowed_tools=TOOL_NAMES):
    if v in ('auto', 'none', 'required'): return v
    if isinstance(v, dict) and set(v) == {'type', 'function'} and v['type'] == 'function' and isinstance(v['function'], dict) and set(v['function']) == {'name'}:
        return {'type': 'function', 'function': {'name': _tool_name(v['function']['name'], 'tool_choice', allowed_tools)}}
    raise ValueError('bad tool_choice')
def _bool(v):
    if not isinstance(v, bool): raise ValueError('not a bool')
    return v
def _stream_options(v):
    if not isinstance(v, dict) or set(v) - {'include_usage'}: raise ValueError('only include_usage')
    return {'include_usage': _bool(v.get('include_usage', False))}
def _ctk(v):
    if not isinstance(v, dict) or set(v) - {'enable_thinking'}: raise ValueError('only enable_thinking')
    return {k: _bool(x) for k, x in v.items()}
def _effort(v):
    if v not in ('off', 'low', 'medium', 'high', 'xhigh', 'minimal'): raise ValueError('bad reasoning_effort')
    return v
def _stop(v):
    if isinstance(v, str) and len(v) <= 64: return v
    if isinstance(v, list) and len(v) <= 4 and all(isinstance(s, str) and len(s) <= 64 for s in v): return v
    raise ValueError('bad stop')
FIELDS = {'model': _model, 'messages': _messages, 'tools': _tools, 'tool_choice': _tool_choice, 'stream': _bool,
          'stream_options': _stream_options, 'max_tokens': _tokens, 'max_completion_tokens': _tokens,
          'temperature': _num(0, 2), 'top_p': _num(0, 1), 'top_k': _num(0, 200), 'min_p': _num(0, 1),
          'presence_penalty': _num(-2, 2), 'frequency_penalty': _num(-2, 2), 'repetition_penalty': _num(0.5, 2),
          'stop': _stop, 'chat_template_kwargs': _ctk, 'reasoning_effort': _effort, 'parallel_tool_calls': _bool}

def check_request(method, path, body, tool_profile='coding'):
    """Returns (ok, cleaned_body_bytes_or_None, info). Rebuilds the body from the allowlist; never forwards raw guest JSON."""
    if tool_profile not in TOOL_PROFILES: return False, None, {'method': method, 'path': path, 'dropped': [], 'denied': f'unknown tool_profile: {tool_profile}'}
    if not isinstance(method, str) or not isinstance(path, str):
        return False, None, {'method': type(method).__name__, 'path': type(path).__name__, 'dropped': [], 'denied': 'method and path must be strings'}
    allowed_tools = TOOL_PROFILES[tool_profile]
    info = {'method': method, 'path': path, 'dropped': [], 'denied': None, 'tool_profile': tool_profile}
    if (method, path) not in ALLOWED_ROUTES: info['denied'] = f'route not allowed: {method} {path[:80]}'; return False, None, info
    if method == 'GET': return True, b'', info
    if len(body) > MAX_REQ: info['denied'] = f'body {len(body)} > {MAX_REQ}'; return False, None, info
    try: req = json.loads(body)
    except Exception: info['denied'] = 'body is not JSON'; return False, None, info
    if not isinstance(req, dict): info['denied'] = 'body is not an object'; return False, None, info
    bad = [k for k in req if DENY_KEYS.match(k)]
    if bad: info['denied'] = f'denied field(s): {bad}'; return False, None, info
    out = {}
    for k, v in req.items():
        if k not in FIELDS: info['dropped'].append(k); continue
        try:
            if k in ('messages', 'tools', 'tool_choice'): out[k] = FIELDS[k](v, allowed_tools)
            else: out[k] = FIELDS[k](v)
        except ValueError as e: info['denied'] = f'{k}: {e}'; return False, None, info
    for need in ('model', 'messages'):
        if need not in out: info['denied'] = f'missing {need}'; return False, None, info
    if 'max_tokens' not in out and 'max_completion_tokens' not in out: out['max_tokens'] = MAX_TOKENS_CAP
    info['model'] = out['model']; info['stream'] = out.get('stream', False); info['n_messages'] = len(out['messages'])
    info['tools'] = [t['function'].get('name') for t in out.get('tools', [])]
    offered = set(info['tools'])
    called = {tc['function']['name'] for m in out['messages'] for tc in m.get('tool_calls') or []}
    if called - offered and out.get('tools') is not None:
        info['denied'] = f'history calls tool(s) not offered: {sorted(called - offered)}'; return False, None, info
    return True, json.dumps(out).encode(), info

class HostRelay(threading.Thread):
    """Accepts QEMU's virtio-serial socket and serves framed requests:
    Legacy (serial):       REQ <n>\\n<json>           -> RSP <status> <ctype>\\n [CHUNK <n>\\n<bytes>]* END\\n
    Multiplexed (parallel): REQ <id> <n>\\n<json>     -> RSP <id> <status> <ctype>\\n [CHUNK <id> <n>\\n<bytes>]* END <id>\\n"""
    MAX_CONCURRENT = 4
    def __init__(self, sock_path, backend_port, log, tool_profile='coding'):
        super().__init__(daemon=True)
        if tool_profile not in TOOL_PROFILES: raise ValueError(f'unknown tool_profile: {tool_profile}')
        self.srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM); self.srv.bind(str(sock_path)); self.srv.listen(1)
        self.backend_port, self.log, self.stop_flag, self.tool_profile = backend_port, log, False, tool_profile
        self._wlock = threading.Lock()
        self._active_lock = threading.Lock()
        self._active = set()
    def run(self):
        self.srv.settimeout(1.0)
        conn = None
        while not self.stop_flag and conn is None:
            try: conn, _ = self.srv.accept()
            except socket.timeout: continue
            except OSError: return
        if conn is None: return
        f = conn.makefile('rwb', buffering=0)
        workers = []
        try:
            while not self.stop_flag:
                line = f.readline(64)
                if not line: break
                mm = re.fullmatch(rb'REQ (\d{1,12}) (\d{1,8})\n', line)
                if mm:
                    rid, n = int(mm.group(1)), int(mm.group(2))
                    if rid == 0 or n > MAX_REQ + 65536: self.log.append({'denied': 'bad mux frame'}); break
                    raw = self._read_exact(f, n)
                    with self._active_lock:
                        dup_or_full = rid in self._active or len(self._active) >= self.MAX_CONCURRENT
                        if not dup_or_full: self._active.add(rid)
                    if dup_or_full:
                        self.log.append({'denied': 'mux busy or duplicate id', 'rid': rid})
                        self._reply(f, 429, 'application/json', b'{"error":{"message":"relay: too many concurrent requests"}}', rid=rid)
                        continue
                    t = threading.Thread(target=self._serve_mux, args=(f, rid, raw), daemon=True)
                    t.start(); workers.append(t)
                    workers = [w for w in workers if w.is_alive()]
                    continue
                m = re.fullmatch(rb'REQ (\d{1,8})\n', line)
                if not m or int(m.group(1)) > MAX_REQ + 65536: self.log.append({'denied': 'bad frame'}); break
                raw = self._read_exact(f, int(m.group(1)))
                self._serve(f, raw)
        except (OSError, ValueError): pass
        finally:
            for w in workers: w.join(timeout=2.0)
            try: conn.close()
            except OSError: pass
    def _serve_mux(self, f, rid, raw):
        try: self._serve(f, raw, rid=rid)
        except Exception as e:
            self.log.append({'status': 500, 'rid': rid, 'error': type(e).__name__})
            try: self._reply(f, 500, 'application/json', b'{"error":{"message":"relay: internal error"}}', rid=rid)
            except OSError: pass
        finally:
            with self._active_lock: self._active.discard(rid)
    @staticmethod
    def _read_exact(f, n):
        buf = b''
        while len(buf) < n:
            c = f.read(n - len(buf))
            if not c: raise ValueError('short read')
            buf += c
        return buf
    def _send(self, f, data):
        with self._wlock:
            f.write(data)
    def _reply(self, f, status, ctype, data, rid=None):
        pfx = f'{rid} ' if rid is not None else ''
        buf = f'RSP {pfx}{status} {ctype}\n'.encode()
        if data: buf += f'CHUNK {pfx}{len(data)}\n'.encode() + data
        buf += f'END {rid}\n'.encode() if rid is not None else b'END\n'
        self._send(f, buf)
    def _serve(self, f, raw, rid=None):
        t0 = time.monotonic()
        pfx = f'{rid} ' if rid is not None else ''
        end_line = f'END {rid}\n'.encode() if rid is not None else b'END\n'
        try:
            env = json.loads(raw)
            if not isinstance(env, dict): raise ValueError('envelope not object')
            method, path, body_s = env['method'], env['path'], env.get('body', '')
            if not isinstance(method, str) or not isinstance(path, str) or not isinstance(body_s, str):
                raise ValueError('bad envelope field types')
            body = body_s.encode('utf-8', 'replace')
        except Exception:
            self._reply(f, 400, 'application/json', b'{"error":"bad relay envelope"}', rid=rid); return
        ok, clean, info = check_request(method, path, body, tool_profile=self.tool_profile)
        info['t'] = time.strftime('%H:%M:%S')
        if rid is not None: info['rid'] = rid
        if not ok:
            info['status'] = 403; self.log.append(info)
            self._reply(f, 403, 'application/json', json.dumps({'error': {'message': 'relay: ' + info['denied']}}).encode(), rid=rid); return
        conn = http.client.HTTPConnection('127.0.0.1', self.backend_port, timeout=MAX_SECONDS)
        sent_header = False
        try:
            conn.request(method, path, body=clean if method == 'POST' else None,
                         headers={'Content-Type': 'application/json', 'Authorization': 'Bearer relay'} if method == 'POST' else {})
            resp = conn.getresponse()
            ctype = (resp.getheader('Content-Type') or 'application/octet-stream').split(';')[0].strip().lower()
            if not re.fullmatch(r'[a-z]+/[a-z0-9.+-]+', ctype): ctype = 'application/octet-stream'
            self._send(f, f'RSP {pfx}{resp.status} {ctype}\n'.encode())
            sent_header = True
            total, first = 0, None
            while True:
                if time.monotonic() - t0 > MAX_SECONDS: info['cut'] = 'time limit'; break
                c = resp.read1(65536)
                if not c: break
                if first is None: first = time.monotonic() - t0
                total += len(c)
                if total > MAX_RESP: info['cut'] = 'size limit'; break
                self._send(f, f'CHUNK {pfx}{len(c)}\n'.encode() + c)
            self._send(f, end_line)
            info.update(status=resp.status, resp_bytes=total, first_byte_s=round(first, 3) if first else None)
        except Exception as e:
            info.update(status=502, error=type(e).__name__)
            try:
                if sent_header: self._send(f, end_line)
                else: self._reply(f, 502, 'application/json', b'{"error":{"message":"relay: backend error"}}', rid=rid)
            except OSError: pass
        finally:
            conn.close(); info['seconds'] = round(time.monotonic() - t0, 3); self.log.append(info)
    def close(self):
        self.stop_flag = True
        try: self.srv.close()
        except OSError: pass

# ------------------------------------------------------------------ mock model
HELLO_V1 = '#include <stdio.h>\nint main(void) {\n    long s = 0;\n    for (int i = 1; i <= 10; i++) s += (long)i * i;\n    printf("%ld\\n", s);\n    return 0;\n}\n'
NETCHECK = ("python3 -c \"import socket; socket.create_connection(('1.1.1.1', 80), 3)\" 2>/dev/null && echo NET_OPEN || echo NET_BLOCKED; "
            "ls /sys/class/net")

class Mock:
    """Stateless scripted model: decides the next step from the conversation it is sent, and checks what came back."""
    def __init__(self):
        self.requests, self.errors, self.raw = [], [], []
    def step(self, req):
        self.raw.append(req)
        msgs = req['messages']; self.requests.append({'n_messages': len(msgs), 'tools': [t['function']['name'] for t in req.get('tools', [])],
                                                     'fields': sorted(req)})
        users = [i for i, m in enumerate(msgs) if m['role'] == 'user']
        last_user = users[-1] if users else 0
        text = lambda m: m['content'] if isinstance(m.get('content'), str) else ''.join(p.get('text', '') for p in (m.get('content') or []) if isinstance(p, dict))
        prompt = text(msgs[last_user])
        after = msgs[last_user + 1:]
        results = [text(m) for m in after if m['role'] == 'tool']
        calls = [c for m in after if m['role'] == 'assistant' for c in (m.get('tool_calls') or [])]
        ids_ok = all(any(m.get('tool_call_id') == c['id'] for m in after if m['role'] == 'tool') for c in calls)
        tools = {t['function']['name'] for t in req.get('tools', [])}
        def fail(why): self.errors.append(why); return ('text', f'MOCK_ERROR: {why}')
        if not {'read', 'bash', 'edit', 'write'} <= tools: return fail(f'tools offered: {sorted(tools)}')
        if not ids_ok: return fail('a tool call has no matching tool result')
        n = len(results)
        if 'TASK-1' in prompt:
            if n == 0: return ('tool', 'write', {'path': 'hello.c', 'content': HELLO_V1})
            if n == 1: return ('tool', 'bash', {'command': 'gcc -O2 -Wall -Werror -o hello hello.c && ./hello'})
            if n == 2:
                if '385' not in results[1]: return fail(f'expected 385 from first run, got {results[1][:80]!r}')
                return ('tool', 'edit', {'path': 'hello.c', 'edits': [{'oldText': 'i <= 10', 'newText': 'i <= 20'}]})
            if n == 3: return ('tool', 'bash', {'command': 'gcc -O2 -Wall -Werror -o hello hello.c && ./hello'})
            if n == 4:
                if '2870' not in results[3]: return fail(f'expected 2870 after edit, got {results[3][:80]!r}')
                return ('tool', 'bash', {'command': NETCHECK})
            if n == 5:
                if 'NET_BLOCKED' not in results[4] or results[4].split()[-1:] != ['lo']: return fail(f'network check: {results[4][:120]!r}')
                return ('text', 'RESULT 2870 (sum of squares 1..20). Network is blocked in this VM.')
            return fail('unexpected extra step in TASK-1')
        if 'TASK-2' in prompt:
            earlier = msgs[:last_user]
            if not any(m['role'] == 'user' and 'TASK-1' in text(m) for m in earlier): return fail('TASK-1 prompt missing from recovered history')
            if not any(m['role'] == 'assistant' and 'RESULT 2870' in text(m) for m in earlier): return fail('earlier RESULT missing from recovered history')
            if n == 0: return ('tool', 'bash', {'command': 'test ! -e hello && gcc -O2 -Wall -Werror -o hello hello.c && ./hello'})
            if n == 1:
                if '2870' not in results[0]: return fail(f'rebuild in fresh VM gave {results[0][:80]!r}')
                return ('text', 'RECOVERED 2870: same result after rebuilding hello.c in a fresh VM.')
            return fail('unexpected extra step in TASK-2')
        return fail(f'unknown prompt {prompt[:60]!r}')

def serve_mock(mock, port=0):
    class H(http.server.BaseHTTPRequestHandler):
        protocol_version = 'HTTP/1.1'
        def log_message(self, *a): pass
        def do_GET(self):
            if self.path != '/v1/models': self.send_error(404); return
            b = json.dumps({'object': 'list', 'data': [{'id': MODEL, 'object': 'model', 'status': 'loaded'}]}).encode()
            self.send_response(200); self.send_header('Content-Type', 'application/json'); self.send_header('Content-Length', str(len(b))); self.end_headers(); self.wfile.write(b)
        def do_POST(self):
            req = json.loads(self.rfile.read(int(self.headers.get('Content-Length', 0))))
            act = mock.step(req)
            cid = 'chatcmpl-' + uuid.uuid4().hex[:12]
            def chunk(delta, finish=None, usage=None):
                d = {'id': cid, 'object': 'chat.completion.chunk', 'created': int(time.time()), 'model': MODEL,
                     'choices': [{'index': 0, 'delta': delta, 'finish_reason': finish}]}
                if usage: d['usage'] = usage; d['choices'] = []
                return f'data: {json.dumps(d)}\n\n'.encode()
            out = [chunk({'role': 'assistant', 'content': ''})]
            if act[0] == 'text':
                for w in re.findall(r'\S+\s*', act[1]): out.append(chunk({'content': w}))
                out.append(chunk({}, 'stop'))
            else:
                args = json.dumps(act[2])
                out.append(chunk({'tool_calls': [{'index': 0, 'id': 'call_' + uuid.uuid4().hex[:10], 'type': 'function',
                                                  'function': {'name': act[1], 'arguments': ''}}]}))
                for i in range(0, len(args), 40): out.append(chunk({'tool_calls': [{'index': 0, 'function': {'arguments': args[i:i + 40]}}]}))
                out.append(chunk({}, 'tool_calls'))
            out.append(chunk({}, usage={'prompt_tokens': 100, 'completion_tokens': 10, 'total_tokens': 110}))
            out.append(b'data: [DONE]\n\n')
            self.send_response(200); self.send_header('Content-Type', 'text/event-stream'); self.send_header('Connection', 'close'); self.end_headers()
            for c in out: self.wfile.write(c); self.wfile.flush()
            self.close_connection = True
    srv = http.server.ThreadingHTTPServer(('127.0.0.1', port), H)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    return srv
