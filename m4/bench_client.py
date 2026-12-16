"""Streaming benchmark client (stdlib only). Same code natively and inside the guest.
Usage: bench_client.py BASE_URL LABEL N_SHORT N_LONG   -> prints one 'BENCH {json}' line per run"""
import http.client, json, random, sys, time, urllib.parse

MODEL = 'qwen4-35b-a3b-ud-iq3_xxs'

def long_prompt(nonce, target_chars=60000):
    r = random.Random(nonce); words = 'resistor capacitor photodiode junction carrier mobility bandgap wafer doping lattice photon'.split()
    paras, n = [], 0
    while n < target_chars:
        p = f'Note {len(paras) + 1}: ' + ' '.join(r.choice(words) for _ in range(60)) + '.'
        paras.append(p); n += len(p)
    return f'[{nonce}]\n' + '\n'.join(paras) + '\n\nQuestion: how many notes are above? Answer with the number only.'

def one(url, kind, nonce):
    u = urllib.parse.urlparse(url)
    if kind == 'short':
        content, max_tokens = f'[{nonce}] Explain in about 200 words how a silicon photodiode turns light into current.', 256
    else:
        content, max_tokens = long_prompt(nonce), 32
    body = json.dumps({'model': MODEL, 'messages': [{'role': 'user', 'content': content}], 'stream': True,
                       'stream_options': {'include_usage': True}, 'max_tokens': max_tokens, 'temperature': 0.6, 'top_p': 0.95,
                       'chat_template_kwargs': {'enable_thinking': False}})
    c = http.client.HTTPConnection(u.hostname, u.port, timeout=600)
    t0 = time.monotonic(); first = None; last = None; usage = None; pieces = 0
    c.request('POST', u.path.rstrip('/') + '/chat/completions', body=body, headers={'Content-Type': 'application/json'})
    resp = c.getresponse()
    if resp.status != 200: return {'kind': kind, 'error': f'HTTP {resp.status}', 'body': resp.read(300).decode('utf-8', 'replace')}
    buf = b''
    while True:
        chunk = resp.read1(65536)
        if not chunk: break
        buf += chunk
        while b'\n\n' in buf:
            ev, buf = buf.split(b'\n\n', 1)
            for line in ev.split(b'\n'):
                if not line.startswith(b'data: '): continue
                data = line[6:]
                if data == b'[DONE]': continue
                d = json.loads(data)
                if d.get('usage'): usage = d['usage']
                for ch in d.get('choices') or []:
                    if (ch.get('delta') or {}).get('content'):
                        now = time.monotonic(); pieces += 1
                        if first is None: first = now
                        last = now
    t1 = time.monotonic(); c.close()
    ct = (usage or {}).get('completion_tokens'); pt = (usage or {}).get('prompt_tokens')
    dec = (ct - 1) / (last - first) if ct and first and last and last > first else None
    return {'kind': kind, 'prompt_tokens': pt, 'completion_tokens': ct, 'ttft_s': round(first - t0, 3) if first else None,
            'total_s': round(t1 - t0, 3), 'decode_tok_s': round(dec, 1) if dec else None,
            'prefill_tok_s': round(pt / (first - t0), 1) if pt and first else None}

def notes_prompt(nonce, chars):
    """~chars characters of numbered notes, then a task that needs a long answer (>= 256 tokens)."""
    r = random.Random(nonce); words = 'resistor capacitor photodiode junction carrier mobility bandgap wafer doping lattice photon'.split()
    paras, n = [], 0
    while n < chars:
        p = f'Note {len(paras) + 1}: ' + ' '.join(r.choice(words) for _ in range(60)) + '.'
        paras.append(p); n += len(p) + 1
    return (f'[{nonce}]\n' + '\n'.join(paras) + '\n\nTask: go through the notes in order. For each note write one line: the note number, '
            'its first three words, and how many times "photon" appears in it. Do not stop early and do not summarise.')

def trial(url, chars, nonce, max_tokens=320):
    u = urllib.parse.urlparse(url)
    body = json.dumps({'model': MODEL, 'messages': [{'role': 'user', 'content': notes_prompt(nonce, chars)}], 'stream': True,
                       'stream_options': {'include_usage': True}, 'max_tokens': max_tokens, 'temperature': 0.6, 'top_p': 0.95,
                       'chat_template_kwargs': {'enable_thinking': False}})
    c = http.client.HTTPConnection(u.hostname, u.port, timeout=900)
    t0 = time.monotonic(); first = last = usage = None
    c.request('POST', u.path.rstrip('/') + '/chat/completions', body=body, headers={'Content-Type': 'application/json'})
    resp = c.getresponse()
    if resp.status != 200: return {'error': f'HTTP {resp.status}', 'body': resp.read(300).decode('utf-8', 'replace')}
    buf = b''
    while True:
        chunk = resp.read1(65536)
        if not chunk: break
        buf += chunk
        while b'\n\n' in buf:
            ev, buf = buf.split(b'\n\n', 1)
            for line in ev.split(b'\n'):
                if not line.startswith(b'data: ') or line[6:] == b'[DONE]': continue
                d = json.loads(line[6:])
                if d.get('usage'): usage = d['usage']
                for ch in d.get('choices') or []:
                    if (ch.get('delta') or {}).get('content'):
                        now = time.monotonic(); first = first or now; last = now
    t1 = time.monotonic(); c.close()
    ct = (usage or {}).get('completion_tokens'); pt = (usage or {}).get('prompt_tokens')
    return {'prompt_tokens': pt, 'completion_tokens': ct, 'ttft_s': round(first - t0, 3) if first else None, 'total_s': round(t1 - t0, 3),
            'decode_tok_s': round((ct - 1) / (last - first), 1) if ct and first and last > first else None,
            'prefill_tok_s': round(pt / (first - t0), 1) if pt and first else None, 'chars': chars}

def main():
    if len(sys.argv) > 1 and sys.argv[1] == 'sized':      # sized URL LABEL CHARS N  (1 warm-up + N)
        url, label, chars, n = sys.argv[2], sys.argv[3], int(sys.argv[4]), int(sys.argv[5])
        seed = int(time.time() * 1000)
        for i in ['warmup'] + list(range(n)):
            r = trial(url, chars, f'{label}-{chars}-{i}-{seed}'); r.update(label=label, run=i)
            print('BENCH ' + json.dumps(r), flush=True)
        return

    url, label, ns, nl = sys.argv[1], sys.argv[2], int(sys.argv[3]), int(sys.argv[4])
    seed = int(time.time() * 1000)
    plan = [('short', 'warmup')] + [('short', i) for i in range(ns)] + [('long', 'warmup')] + [('long', i) for i in range(nl)]
    for kind, i in plan:
        r = one(url, kind, f'{label}-{kind}-{i}-{seed}')
        r.update(label=label, run=i)
        print('BENCH ' + json.dumps(r), flush=True)

if __name__ == '__main__':
    main()
