"""End-to-end test of the cachy CLI with real VMs. Usage: python3 -I -B -u test_e2e.py OUTDIR
Uses a separate CACHY_HOME on /mnt/shared (product default location), a mock model on 127.0.0.1:8095 (only when the port is free)."""
import fcntl, hashlib, json, os, pty, re, select, shlex, struct, subprocess as sp, sys, termios, time
from pathlib import Path
here = Path(__file__).resolve().parent
OUT = Path(sys.argv[1]).resolve(); OUT.mkdir(parents=True)
HOMEDIR = Path('/mnt/shared/AI/vm/cachy-test') / time.strftime('%Y%m%d-%H%M%S')
ENV = dict(os.environ, CACHY_HOME=str(HOMEDIR))
LOG = open(OUT / 'cli.log', 'w')
results, ok_all = [], True

def cachy(*args, check=True, timeout=600, input=None):
    t0 = time.monotonic()
    r = sp.run([sys.executable, '-I', '-B', str(here / 'cachy.py'), *args], env=ENV, capture_output=True, text=True, timeout=timeout, input=input)
    dt = time.monotonic() - t0
    LOG.write(f'$ cachy {" ".join(args)}   [{dt:.2f} s, rc {r.returncode}]\n{r.stdout}{r.stderr}\n'); LOG.flush()
    if check and r.returncode != 0: raise RuntimeError(f'cachy {" ".join(args)} failed rc={r.returncode}: {r.stderr[-600:]}{r.stdout[-300:]}')
    return r
def ex(name, cmd, **kw): return cachy('exec', name, '--', cmd, **kw)
def check(label, cond, detail=''):
    global ok_all
    ok_all &= bool(cond); results.append(dict(check=label, ok=bool(cond), detail=str(detail)[:300]))
    print(('PASS ' if cond else 'FAIL ') + label + (f'   [{str(detail)[:200]}]' if detail and not cond else (f'   ({detail})' if detail else '')), flush=True)

def port_free(p):
    import socket
    s = socket.socket(); s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)      # closed connections of a stopped engine do not count
    try: s.bind(('127.0.0.1', p)); return True
    except OSError: return False
    finally: s.close()

src = OUT / 'host-files'; (src / 'proj').mkdir(parents=True)
(src / 'proj' / 'main.c').write_text('#include <stdio.h>\nint main(void){puts("imported ok");return 0;}\n')
(src / 'proj' / 'notes.md').write_text('# notes\n'); (src / 'proj' / '.env').write_text('TOKEN=do-not-import\n')
(src / 'data.csv').write_text('a,b\n1,2\n')
man1 = OUT / 't1.toml'
man1.write_text(f'''name = "t1"
base = "base-20261216"
cpus = 2
memory = "1024M"
storage = "1G"
os_overlay = "512M"
setup = ["echo setup-ran > /tmp/setup-mark"]
[import]
files = ["{src / 'proj'}", "{src / 'data.csv'}"]
to = "/workspace/import"
[env]
GREETING = "hello from the manifest"
''')
man2 = OUT / 't2.toml'
man2.write_text('name = "t2"\nbase = "base-20261216-node"\nmodel = true\ncpus = 2\nmemory = "1536M"\nstorage = "512M"\n')
mock = None
try:
    # ---------------- create / list / start
    r = cachy('create', str(man1))
    check('create t1 from manifest; .env inside the chosen folder refused', 'REFUSED' in r.stdout and '.env' in r.stdout and r.stdout.count('import ') == 3, r.stdout.strip().splitlines()[-1])
    r = cachy('list'); check('list shows t1 stopped', re.search(r'^t1\s+stopped', r.stdout, re.M))
    r = cachy('start', 't1'); m = re.search(r'boot ([\d.]+) s \(image check ([\d.]+) s\)', r.stdout)
    check('start t1', m, r.stdout.strip()); boot1 = r.stdout.strip()
    # ---------------- limits, isolation, manifest effects
    check('CPU limit: guest sees 2 CPUs', ex('t1', 'nproc').stdout.strip() == '2')
    mem = int(ex('t1', "awk '/MemTotal/{print $2}' /proc/meminfo").stdout) // 1024
    check('RAM limit: guest MemTotal about 1024 MiB', 900 <= mem <= 1024, f'{mem} MiB')
    ws = int(ex('t1', 'df -k --output=size /workspace | tail -1').stdout) // 1024
    check('storage limit: /workspace is about 1 GiB', 900 <= ws <= 1024, f'{ws} MiB')
    r = ex('t1', 'cd import && sha256sum proj/main.c proj/notes.md data.csv && ls -a proj')
    want = {n: hashlib.sha256((src / n).read_bytes()).hexdigest() for n in ('proj/main.c', 'proj/notes.md', 'data.csv')}
    got = dict(reversed(l.split()) for l in r.stdout.splitlines() if len(l.split()) == 2 and len(l.split()[0]) == 64)
    check('explicit imports present with matching hashes; .env absent', got == want and '.env' not in r.stdout, r.stdout)
    check('imported C file builds and runs in the guest', 'imported ok' in ex('t1', 'gcc -o /tmp/m import/proj/main.c && /tmp/m').stdout)
    check('manifest env applied', ex('t1', 'echo "$GREETING"').stdout.strip() == 'hello from the manifest')
    check('manifest setup ran', ex('t1', 'cat /tmp/setup-mark').stdout.strip() == 'setup-ran')
    r = ex('t1', 'ls /sys/class/net; ls /dev/dri /dev/nvidia* 2>/dev/null | wc -l; test -e /home/aman && echo HOSTHOME; grep -cE " (9p|virtiofs|nfs|cifs|fuse) " /proc/mounts', check=False)
    check('no network but lo, no GPU, no host folders or shared filesystems', r.stdout.split() == ['lo', '0', '0'], r.stdout.split())
    r = ex('t1', 'id -u; cat /proc/sys/kernel/hostname'); check('root inside the guest, hostname cachy-t1', r.stdout.split() == ['0', 'cachy-t1'], r.stdout.split())
    # ---------------- workspace persistence vs OS disposal, live checkpoint
    ex('t1', 'mkdir -p proj && echo v1 > proj/a.txt && echo dirty > /etc/osdirty && pacman -Q > /dev/null')
    r = cachy('checkpoint', 't1', '-m', 'v1'); check('live checkpoint 0001 (workspace frozen briefly)', 'checkpoint 0001' in r.stdout, r.stdout.strip())
    ex('t1', 'echo v2 > proj/a.txt && echo b > proj/b.txt')
    r = cachy('stop', 't1'); check('clean stop', 'stopped cleanly' in r.stdout, r.stdout.strip())
    last = json.loads((HOMEDIR / 't1' / 'last-run.json').read_text())
    check('guest unmounted the workspace before power-off', last['clean_poweroff'] and last['qemu_rc'] == 0, last)
    cachy('start', 't1')
    r = ex('t1', 'cat proj/a.txt; ls proj; test -e /etc/osdirty && echo OSDIRTY; cat /tmp/setup-mark', check=False)
    check('restart: workspace kept (v2, b.txt); OS change gone; setup re-ran', r.stdout.split() == ['v2', 'a.txt', 'b.txt', 'setup-ran'], r.stdout.split())
    # ---------------- limits enforced
    r = ex('t1', 'dd if=/dev/zero of=big bs=1M count=1500 2>&1 | grep -o "No space left"; ls -s --block-size=1M big; rm -f big; fstrim /workspace', check=False)
    check('storage limit enforced: writing 1.5 GiB into a 1 GiB workspace fails', 'No space left' in r.stdout, r.stdout.strip())
    r = ex('t1', "python3 -c 'b = bytearray(1500 * 2**20); print(len(b))'", check=False)
    check('RAM limit enforced: 1.5 GiB allocation in a 1 GiB guest fails', r.returncode != 0 and '1572864000' not in r.stdout, f'rc {r.returncode}')
    st = json.loads(cachy('status', 't1', '--json').stdout)
    unit = json.loads((Path(os.environ.get('XDG_RUNTIME_DIR', '/run/user/1000')) / 'cachy' / 't1' / 'state.json').read_text()).get('unit')
    props = sp.run(['systemctl', '--user', 'show', f'{unit}.scope', '-p', 'MemoryMax', '-p', 'CPUQuotaPerSecUSec', '-p', 'MemorySwapMax'], capture_output=True, text=True).stdout
    check('host-side cgroup limits on QEMU (systemd user scope)', 'CPUQuotaPerSecUSec=2s' in props and 'MemoryMax=1879048192' in props, props.replace('\n', ' '))
    qpid = json.loads((Path(os.environ.get('XDG_RUNTIME_DIR', '/run/user/1000')) / 'cachy' / 't1' / 'state.json').read_text())['qemu_pid']
    sb = Path(f'/proc/{qpid}/status').read_text()
    check('QEMU runs with seccomp sandbox and no new privileges', re.search(r'^Seccomp:\s+2', sb, re.M) and re.search(r'^NoNewPrivs:\s+1', sb, re.M),
          ' '.join(l for l in sb.splitlines() if l.startswith(('Seccomp:', 'NoNewPrivs:'))))
    # ---------------- export
    ex('t1', 'ln -sf /etc/shadow proj/shadowlink; mkdir -p proj/deep/er && echo deep > proj/deep/er/x.txt')
    out = OUT / 'exported'
    r = cachy('export', 't1', 'proj/a.txt', 'proj/deep', '../../etc/passwd', 'proj/shadowlink', '--out', str(out), check=False)
    check('export copies chosen files (file + folder)', (out / 'proj' / 'a.txt').read_text() == 'v2\n' and (out / 'proj' / 'deep' / 'er' / 'x.txt').read_text() == 'deep\n', r.stdout)
    check('export refuses paths outside the workspace and symlinks', 'REFUSED ../../etc/passwd' in r.stdout and 'REFUSED proj/shadowlink: symlink' in r.stdout, r.stdout)
    # ---------------- interactive terminal through a pty
    pid, fd = pty.fork()
    if pid == 0:
        os.execve(sys.executable, [sys.executable, '-I', '-B', str(here / 'cachy.py'), 'shell', 't1'], ENV)
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack('HHHH', 37, 111, 0, 0))
    def read_until(pat, t=15):
        buf, end = b'', time.monotonic() + t
        while time.monotonic() < end:
            r_, _, _ = select.select([fd], [], [], 0.2)
            if r_:
                try: buf += os.read(fd, 65536)
                except OSError: break
                if re.search(pat, buf): return buf
        return buf
    b1 = read_until(rb'\]# ')
    os.write(fd, b'echo hi-$((6*7)); stty size\r')
    b2 = read_until(rb'\d+ \d+\r?\n')
    os.write(fd, b'\x1d'); b3 = read_until(rb'detached')
    _, status = os.waitpid(pid, 0); os.close(fd)
    (OUT / 'shell-transcript.txt').write_bytes(b1 + b2 + b3)
    check('interactive shell: prompt, commands run, window size passed', b'hi-42' in b2 and b'37 111' in b2, (b1 + b2)[-200:])
    check('Ctrl-] detaches and the session keeps running', b'detached' in b3 and os.waitstatus_to_exitcode(status) == 0 and 'running' in cachy('status', 't1').stdout)
    # ---------------- rollback + export from a stopped session
    cachy('stop', 't1')
    h0 = hashlib.sha256((HOMEDIR / 't1' / 'workspace.img').read_bytes()).hexdigest()
    r = cachy('export', 't1', 'proj/b.txt', '--out', str(OUT / 'exported-stopped'))
    h1 = hashlib.sha256((HOMEDIR / 't1' / 'workspace.img').read_bytes()).hexdigest()
    check('export from a stopped session (helper VM, workspace read-only) leaves the disk unchanged', (OUT / 'exported-stopped' / 'proj' / 'b.txt').read_text() == 'b\n' and h0 == h1)
    r = cachy('rollback', 't1', '0001'); check('rollback to 0001; previous state saved automatically', 'saved as 0002' in r.stdout, r.stdout.strip())
    cachy('start', 't1')
    r = ex('t1', 'cat proj/a.txt; ls proj', check=False)
    check('after rollback: a.txt is v1 and b.txt is gone', r.stdout.split() == ['v1', 'a.txt'], r.stdout.split())
    r = cachy('rollback', 't1', '0002', check=False); check('rollback refused while running', r.returncode != 0 and 'stop the session first' in r.stderr)
    # ---------------- conversation history independent of the OS (relay + mock)
    if port_free(8095):
        # gate refuses when no verified engine is listening
        cachy('create', str(man2)); cachy('start', 't2')
        r = ex('t2', 'curl -s -o /dev/null -w "%{http_code}" -m 10 -H "Content-Type: application/json" -d \'{"model":"qwen4-35b-a3b-ud-iq3_xxs","messages":[{"role":"user","content":"x"}]}\' http://127.0.0.1:8095/v1/chat/completions', check=False)
        check('relay refuses (503) when no verified engine listens on 8095', r.stdout.strip() == '503', r.stdout)
        imp = sp.Popen([sys.executable, '-c', 'import http.server as h; h.HTTPServer(("127.0.0.1", 8095), h.SimpleHTTPRequestHandler).serve_forever()'], cwd=OUT, stdout=sp.DEVNULL, stderr=sp.DEVNULL)
        time.sleep(0.5)
        r = ex('t2', 'curl -s -o /dev/null -w "%{http_code}" -m 10 http://127.0.0.1:8095/v1/models', check=False)
        imp.terminate(); imp.wait()
        check('relay refuses (503) an unverified server impersonating the engine', r.stdout.strip() == '503', r.stdout)
        mock = sp.Popen([sys.executable, '-I', '-B', str(here / 'mockserver.py'), '8095'], stdout=open(OUT / 'mock.log', 'w'), stderr=sp.STDOUT)
        time.sleep(0.7)
        r = ex('t2', 'curl -s -o /dev/null -w "%{http_code}" -m 10 http://127.0.0.1:8095/v1/models', check=False)
        check('the gated relay reaches the verified (mock) engine', r.stdout.strip() == '200', r.stdout)
        line = lambda role, text: json.dumps({'message': {'role': role, 'content': [{'type': 'text', 'text': text}]}})
        talk = [line('user', 'TASK-1')] + [line('assistant', f'step {i}') for i in range(9)] + [line('assistant', 'RESULT 2870')]
        put = lambda lines: ex('t2', f"printf '%s\\n' {' '.join(shlex.quote(x) for x in lines)} >> /var/lib/cachy/history/talk.jsonl")
        put(talk)
        r = ex('t2', 'find /workspace -name "*.jsonl" | wc -l; ls /var/lib/cachy/history | wc -l')
        check('conversation lives outside the workspace (and outside the OS image)', r.stdout.split() == ['0', '1'], r.stdout.split())
        cachy('checkpoint', 't2', '-m', 'after task 1')
        cachy('stop', 't2')
        hist = cachy('history', 't2').stdout
        check('stop saved the conversation on the host', re.search(r'\.jsonl: (\d+) entries', hist) and int(re.search(r'\.jsonl: (\d+) entries', hist).group(1)) >= 10, hist.strip())
        n_before = sorted(p.read_bytes() for p in (HOMEDIR / 't2' / 'history').glob('*.jsonl'))
        cachy('start', 't2'); ex('t2', 'touch /workspace/later'); cachy('stop', 't2')
        cachy('rollback', 't2', '0001')                # workspace back to "after task 1"; history untouched
        check('workspace rollback leaves the conversation history untouched',
              sorted(p.read_bytes() for p in (HOMEDIR / 't2' / 'history').glob('*.jsonl')) == n_before)
        cachy('start', 't2')
        r = ex('t2', 'cat /var/lib/cachy/history/talk.jsonl; ls /workspace', check=False)
        check('fresh OS: the saved conversation is there again', 'RESULT 2870' in r.stdout and 'later' not in r.stdout, r.stdout[-300:])
        put([line('user', 'TASK-2'), line('assistant', 'RECOVERED 2870')])
        mock.terminate(); mock.wait(); mock = None
        check('mock engine saw no protocol errors', 'MOCK_ERRORS' not in (OUT / 'mock.log').read_text())
        tr = cachy('history', 't2', '--transcript').stdout; (OUT / 'transcript-t2.md').write_text(tr)
        check('host-side transcript readable without the VM', 'TASK-1' in tr and 'TASK-2' in tr and 'RECOVERED 2870' in tr)
    else:
        check('port 8095 busy (engine running?): history/relay part skipped', False)
    # ---------------- idle cost and storage
    time.sleep(20)
    idle = {}
    for n in ('t1', 't2'):
        if 'running' in cachy('status', n).stdout:
            idle[n] = json.loads(cachy('status', n, '--measure', '60', '--json', timeout=200).stdout)
            q, s_ = idle[n]['idle']['qemu'], idle[n]['idle']['supervisor']; stg = idle[n]['storage']
            print(f"  idle {n}: QEMU {q['cpu_percent']} % CPU, RSS {q['rss'] / 2**20:.0f} MiB, PSS {q['pss'] / 2**20:.0f} MiB; supervisor {s_['cpu_percent']} % CPU, "
                  f"RSS {s_['rss'] / 2**20:.0f} MiB; storage: workspace {stg['workspace_on_disk'] / 2**20:.1f} MiB on disk of {stg['workspace_apparent'] / 2**20:.0f} MiB, "
                  f"checkpoints {stg['checkpoints_on_disk'] / 2**20:.1f} MiB, history {stg['history_bytes'] / 1024:.1f} KiB, session total {stg['session_total'] / 2**20:.1f} MiB", flush=True)
    (OUT / 'idle.json').write_text(json.dumps(idle, indent=1))
    check('idle cost measured for running sessions', len(idle) >= 1)
    r = cachy('list'); print(r.stdout, end='')
    # ---------------- destroy
    r = cachy('destroy', 't1', check=False, input='')
    check('destroy without --yes and without a terminal is refused', r.returncode != 0 and '--yes' in r.stderr)
    cachy('destroy', 't1', '--force', '--yes')
    if (HOMEDIR / 't2').exists(): cachy('destroy', 't2', '--force', '--yes')
    check('destroy removes the sessions', not (HOMEDIR / 't1').exists() and not (HOMEDIR / 't2').exists() and 't1' not in cachy('list').stdout)
except Exception as e:
    check(f'unexpected error: {type(e).__name__}', False, e)
finally:
    if mock: mock.terminate(); mock.wait()
    for n in ('t1', 't2'):
        if (HOMEDIR / n).exists(): cachy('stop', n, '--force', check=False)
    left = sp.run(['pgrep', '-af', 'qemu-system'], capture_output=True, text=True).stdout.strip()
    check('no QEMU processes left', not left, left)
    (OUT / 'results.json').write_text(json.dumps(dict(results=results, home=str(HOMEDIR), pass_=ok_all), indent=1))
    print('CACHY E2E:', 'PASS' if ok_all else 'FAIL'); sys.exit(0 if ok_all else 1)
