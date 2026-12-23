"""The supervisor: one detached process per running session. It starts QEMU, talks to the guest and answers the cachy commands."""
import base64, json, os, re, secrets, shutil, socket, subprocess as sp, threading, time
from pathlib import Path

from .exports import XferParser, write_exports
from .files import _load, atomic_write, sha256_file, size_bytes
from .gated_relay import make_gated_relay
from .initramfs import build_initramfs
from .manifest import SEALED_PROFILE, image_path, trusted
from .session import Session, store_history
from .settings import KERNEL, RUNTIME, TOP, CachyError

CONSOLE_LOG_CAP = 4 * 2**20

class Supervisor:
    def __init__(self, name, helper):
        self.sess = Session(name); self.cfg = self.sess.cfg; self.helper = helper
        self.run = self.sess.run; self.nonce = secrets.token_hex(8)
        self.replies, self.cv, self.next_id, self.lock = {}, threading.Condition(), 1, threading.Lock()
        self.sealed = self.cfg.get('tool_profile') == SEALED_PROFILE
        self.ready = None; self.qemu = None; self.events = []; self.active = 0
    def log(self, *a):
        with open(self.run / 'supervisor.log', 'a') as f: f.write(time.strftime('%H:%M:%S ') + ' '.join(map(str, a)) + '\n')
    def state(self, **kw):
        s = dict(state='starting', supervisor_pid=os.getpid(), nonce=self.nonce, helper=self.helper, started=time.time())
        old = self.run / 'state.json'
        if old.exists(): s.update(json.loads(old.read_text()))
        s.update(kw); atomic_write(old, json.dumps(s))
    def ctl(self, verb, *args, timeout=60):
        with self.cv: rid = self.next_id; self.next_id += 1
        self.ctlf.write(f'{rid} {verb} {" ".join(args)}\n'.encode())
        end = time.monotonic() + timeout
        with self.cv:
            while rid not in self.replies:
                if self.qemu.poll() is not None: raise CachyError('VM exited')
                self.cv.wait(0.5)
                if time.monotonic() > end: raise CachyError(f'guest did not answer {verb} in {timeout} s')
            r = self.replies.pop(rid)
        return rid, r
    def _ctl_reader(self):
        for line in self.ctlr:
            line = line.decode('utf-8', 'replace').rstrip('\n')
            m = re.fullmatch(r'(\d{1,9}) (.*)', line)
            if not m: continue
            rid, rest = int(m.group(1)), m.group(2)
            with self.cv:
                if rid == 0: self.events.append(rest)
                else: self.replies[rid] = rest
                self.cv.notify_all()
    def _serial_reader(self, f):
        n = 0
        with open(self.run / 'console.log', 'ab') as log:
            for chunk in iter(lambda: f.read1(65536), b''):
                if n < CONSOLE_LOG_CAP: log.write(chunk[:CONSOLE_LOG_CAP - n]); log.flush()
                n += len(chunk)
    def _connect(self, path, timeout=20):
        end = time.monotonic() + timeout
        while True:
            try:
                s = socket.socket(socket.AF_UNIX); s.connect(str(path)); return s
            except OSError:
                if time.monotonic() > end or (self.qemu and self.qemu.poll() is not None): raise CachyError(f'cannot connect to {path.name}')
                time.sleep(0.02)
    def _claim_run_folder(self):
        import fcntl
        self.run.mkdir(parents=True, exist_ok=True); os.chmod(self.run, 0o700)
        self._suplock = open(self.run / 'supervisor.lock', 'a+')
        try: fcntl.flock(self._suplock.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError: raise CachyError(f'session {self.sess.name} already has a running supervisor')
        for p in self.run.iterdir():
            if p.name in ('supervisor.out', 'supervisor.lock'): continue
            if p.is_dir(): shutil.rmtree(p)
            else: p.unlink()
    def _verified_disks(self):
        t = trusted(); disks = []
        for rec in [self.cfg['base']] + self.cfg['disks']:
            p = image_path(rec)
            if sha256_file(p) != t[rec]['sha256']: raise CachyError(f'{p} does not match its trusted record {rec}; refusing to boot')
            disks.append((rec, p))
        return disks
    def _start_net(self, relay):
        N = _load('netproxy', TOP / 'net' / 'netproxy.py')
        # sealed: the addresses are nobody's business, so the connection log goes nowhere
        self.net = N.HostNet(self.run / 'net.sock', '/dev/null' if self.sealed else self.run / 'net.log', logf=self.log,
                             mode='tor' if self.cfg['network'] == 'tor' else 'warp',
                             services={f'{n}.cachy': RUNTIME / n / 'svc.sock' for n in self.cfg.get('services', [])})
        try: self.net.start()            # verifies WARP first; refuses to boot without it (no direct fallback)
        except N.NetError as e:
            if relay: relay.close()
            raise CachyError(str(e))
    def _qemu_command(self, disks, initrd, relay):
        mem = self.cfg['memory']; cpus = self.cfg['cpus']
        append = f'console=ttyS0 panic=-1 loglevel=4 cachy.name={self.cfg["name"]} cachy.overlay={self.cfg["os_overlay"].lower()} cachy.session={self.nonce}'
        if self.helper: append += ' cachy.workro=1'
        q = ['qemu-system-x86_64', '-nodefaults', '-no-user-config', '-display', 'none', '-vga', 'none', '-nic', 'none', '-no-reboot',
             '-sandbox', 'on,obsolete=deny,elevateprivileges=deny,spawn=deny,resourcecontrol=deny',
             '-machine', 'q35,accel=kvm', '-cpu', 'host', '-smp', str(cpus), '-m', mem,
             '-kernel', str(KERNEL), '-initrd', str(initrd), '-append', append,
             '-chardev', f'socket,id=ser0,path={self.run}/serial.sock,server=on,wait=on', '-serial', 'chardev:ser0']
        for i, (rec, p) in enumerate(disks):
            q += ['-drive', f'file={p},if=none,id=d{i},format=raw,readonly=on', '-device', f'virtio-blk-pci,drive=d{i},serial={"base" if i == 0 else "ro-" + rec}']
        q += ['-drive', f'file={self.sess.dir}/workspace.img,if=none,id=dw,format=raw,discard=unmap' + (',readonly=on' if self.helper else ''),
              '-device', 'virtio-blk-pci,drive=dw,serial=work', '-device', 'virtio-serial-pci,id=vs0',
              '-chardev', f'socket,id=con0,path={self.run}/console.sock,server=on,wait=off', '-device', 'virtconsole,chardev=con0',
              '-chardev', f'socket,id=ctl0,path={self.run}/ctl.sock,server=on,wait=on', '-device', 'virtserialport,chardev=ctl0,name=ctl',
              '-chardev', f'socket,id=xf0,path={self.run}/xfer.sock,server=on,wait=on', '-device', 'virtserialport,chardev=xf0,name=xfer']
        if relay: q += ['-chardev', f'socket,id=rl0,path={self.run}/relay.sock', '-device', 'virtserialport,chardev=rl0,name=relay0']
        if self.net: q += ['-chardev', f'socket,id=nt0,path={self.run}/net.sock', '-device', 'virtserialport,chardev=nt0,name=net0']
        return q
    def _start_service(self):
        S = _load('svc', TOP / 'net' / 'svc.py')
        self.svc = S.HostService(self.run / 'svcq.sock', self.run / 'svc.sock', logf=self.log); self.svc.start()
        return ['-chardev', f'socket,id=sv0,path={self.run}/svcq.sock', '-device', 'virtserialport,chardev=sv0,name=svc0']
    def _memory_and_cpu_scope(self):
        mem = self.cfg['memory']; cpus = self.cfg['cpus']
        scope = []
        if shutil.which('systemd-run'):
            limit = size_bytes(mem, 'memory') + 768 * 2**20     # guest RAM + QEMU overhead
            scope = ['systemd-run', '--user', '--scope', '--quiet', '--collect', f'--unit=cachy-{self.cfg["name"]}-{self.nonce[:6]}',
                     '-p', f'MemoryMax={limit}', '-p', 'MemorySwapMax=0', '-p', f'CPUQuota={cpus * 100}%', '-p', 'TasksMax=256']
        return scope
    def _connect_guest(self):
        ser = self._connect(self.run / 'serial.sock'); threading.Thread(target=self._serial_reader, args=(ser.makefile('rb'),), daemon=True).start()
        ctl = self._connect(self.run / 'ctl.sock'); self.ctlf = ctl.makefile('wb', buffering=0); self.ctlr = ctl.makefile('rb')
        threading.Thread(target=self._ctl_reader, daemon=True).start()
        xs = self._connect(self.run / 'xfer.sock'); self.xfer = XferParser(self.nonce, self.run / 'xfer')
        threading.Thread(target=self._discard if self.sealed else self.xfer.feed_forever, args=(xs.makefile('rb'),), daemon=True).start()
        self._guest_sockets = (ser, ctl, xs)      # stay open until the supervisor ends, also when a reader stops early
    @staticmethod
    def _discard(f):
        while f.read1(65536): pass
    def _wait_ready(self):
        end = time.monotonic() + 90
        with self.cv:
            while not any(e.startswith('EVENT ready') for e in self.events):
                if self.qemu.poll() is not None or time.monotonic() > end: break
                self.cv.wait(0.2)
        return next((e for e in self.events if e.startswith('EVENT ready')), None)
    def _finish_imports(self, info, n_import):
        if not self.helper and n_import:
            if int(info.get('imported', -1)) == n_import:
                pend = self.sess.dir / 'imports' / 'pending'; done = self.sess.dir / 'imports' / 'done' / time.strftime('%Y%m%d-%H%M%S')
                done.parent.mkdir(parents=True, exist_ok=True); os.rename(pend, done)
            else: self.log('import receipt mismatch', info, n_import)
    def _record_run(self, rc):
        if self.sealed: shutil.rmtree(self.run); return               # a throwaway session keeps no record
        logs = self.sess.dir / 'logs'; logs.mkdir(exist_ok=True)
        shutil.copyfile(self.run / 'console.log', logs / f'{time.strftime("%Y%m%d-%H%M%S")}-console.log')
        for old in sorted(logs.glob('*-console.log'))[:-5]: old.unlink()
        con = (self.run / 'console.log').read_bytes()
        clean = b'workspace_unmounted=1' in con
        last = dict(ended=time.strftime('%Y-%m-%dT%H:%M:%S%z'), qemu_rc=rc, clean_poweroff=clean, helper=self.helper)
        atomic_write(self.sess.dir / 'last-run.json', json.dumps(last, indent=1))
        for p in list(self.run.iterdir()):
            if p.name not in ('supervisor.log', 'supervisor.out'): (shutil.rmtree(p) if p.is_dir() else p.unlink())
    def main(self):
        self._claim_run_folder()
        self.state(state='starting')
        t0 = time.monotonic()
        disks = self._verified_disks()
        verify_s = time.monotonic() - t0
        initrd, n_import = build_initramfs(self.sess, self.cfg, self.nonce, self.helper, self.run)
        relay = None
        if self.cfg['model'] and not self.helper:
            relay = GatedRelay(self.run / 'relay.sock', 8095, [], self.log, tool_profile=self.cfg.get('tool_profile', 'coding')); relay.start()
        self.net = None
        if self.cfg.get('network', 'none') in ('internet', 'tor') and not self.helper:
            self._start_net(relay)
        q = self._qemu_command(disks, initrd, relay)
        self.svc = None
        if self.cfg.get('serve') and not self.helper:
            q += self._start_service()
        scope = self._memory_and_cpu_scope()
        self.unit = scope[5][7:] if scope else None
        qlog = open(self.run / 'qemu.log', 'wb')
        self.qemu = sp.Popen(scope + q, stdin=sp.DEVNULL, stdout=qlog, stderr=sp.STDOUT, start_new_session=True)
        self._connect_guest()
        self.state(state='booting', qemu_pid=self.qemu.pid, unit=self.unit, verify_s=round(verify_s, 2),
                   network=(f'{self.cfg["network"]} via {self.net.what}: ' + self.net.health_why) if self.net else 'none')
        ev = self._wait_ready()
        if not ev:
            self.log('guest never became ready'); self._kill(); self.state(state='failed'); return 1
        info = dict(kv.split('=', 1) for kv in ev.split()[2:])
        self._finish_imports(info, n_import)
        self.state(state='running', boot_s=round(time.monotonic() - t0, 2), guest=info)
        srv = socket.socket(socket.AF_UNIX); srv.bind(str(self.run / 'sup.sock')); os.chmod(self.run / 'sup.sock', 0o600); srv.listen(8)
        threading.Thread(target=self._serve, args=(srv,), daemon=True).start()
        rc = self.qemu.wait()
        self.log('qemu exited', rc)
        end = time.monotonic() + 10
        while self.active and time.monotonic() < end: time.sleep(0.05)      # let in-flight replies (e.g. stop) go out
        if relay: relay.close()
        if self.net: self.net.close()
        if self.svc: self.svc.close()
        self._record_run(rc)
        return 0
    def _kill(self):
        if self.qemu and self.qemu.poll() is None:
            self.qemu.terminate()
            try: self.qemu.wait(10)
            except sp.TimeoutExpired: self.qemu.kill(); self.qemu.wait()
    def _serve(self, srv):
        while True:
            c, _ = srv.accept()
            threading.Thread(target=self._handle, args=(c,), daemon=True).start()
    def _handle(self, c):
        self.active += 1
        try:
            f = c.makefile('rwb', buffering=0); req = json.loads(f.readline(1 << 20)); op = req.get('op')
            try: r = getattr(self, 'op_' + op)(req) if re.fullmatch(r'[a-z]+', op or '') and hasattr(self, 'op_' + op) else {'error': f'unknown op {op}'}
            except CachyError as e: r = {'error': str(e)}
            f.write((json.dumps(r) + '\n').encode())
        except Exception as e:
            self.log('handler error', repr(e))
        finally: c.close(); self.active -= 1
    def op_status(self, req):
        return dict(state='running', qemu_pid=self.qemu.pid, events=self.events[-3:])
    def op_exec(self, req):
        t = int(req.get('run_timeout', 600))
        cmd = base64.b64encode(req['cmd'].encode()).decode()
        rid, r = self.ctl('RUN', cmd, str(t), timeout=t + 30)
        m = re.fullmatch(r'OK (\d+) ([A-Za-z0-9+/=]*)', r)
        if not m: raise CachyError(f'exec failed: {r[:200]}')
        return dict(rc=int(m.group(1)), output=base64.b64decode(m.group(2)).decode('utf-8', 'replace'))
    def _xfer(self, verb, *args, timeout=300):
        if self.sealed: raise CachyError('this session has no exports')
        with self.lock:
            rid, r = self.ctl(verb, *args, timeout=timeout)
            if not r.startswith('OK'): raise CachyError(f'{verb}: {r}')
            res = self.xfer.wait(rid, 30)
            if res.get('error'): raise CachyError(res['error'])
            return res
    def op_history(self, req):
        res = self._xfer('HISTORY')
        store_history(self.sess.dir, {n: (Path(res['dir']) / n).read_bytes() for n in res['files']})
        return dict(files=len(res['files']))
    def op_export(self, req):
        paths = req['paths']
        if not isinstance(paths, list) or not paths or len(paths) > 256: raise CachyError('export needs 1..256 paths')
        res = self._xfer('EXPORT', base64.b64encode(json.dumps(paths).encode()).decode())
        written, refused = write_exports(res['dir'], res['files'], req['out'], req.get('force', False))
        return dict(written=written, refused=res['refused'] + refused)
    def op_freeze(self, req):
        self.lock.acquire()
        try:
            rid, r = self.ctl('FREEZE')
            if not r.startswith('OK'): raise CachyError(r)
        except BaseException: self.lock.release(); raise
        self._frozen = True
        self.frozen_at = time.monotonic(); return {}
    def op_thaw(self, req):
        try: rid, r = self.ctl('THAW')
        finally:
            if getattr(self, '_frozen', False):
                self._frozen = False
                if self.lock.locked(): self.lock.release()
        return {} if r.startswith('OK') else {'error': r}
    def op_winsize(self, req):
        self.ctl('WINSIZE', str(int(req['rows'])), str(int(req['cols']))); return {}
    def op_stop(self, req):
        t = int(req.get('timeout', 60))
        if self.sealed: self._kill(); return dict(clean=False, reason='throwaway session, nothing to save')
        try:
            with self.lock:
                rid, r = self.ctl('STOP', timeout=t)
                if r.startswith('OK'):
                    res = self.xfer.wait(rid, 30)
                    if not res.get('error'): store_history(self.sess.dir, {n: (Path(res['dir']) / n).read_bytes() for n in res['files']})
        except CachyError as e:
            self.log('clean stop failed:', e); self._kill(); return dict(clean=False, reason=str(e))
        try: self.qemu.wait(t)
        except sp.TimeoutExpired: self._kill(); return dict(clean=False, reason='VM did not power off in time')
        return dict(clean=True)

GatedRelay = None
def supervise(name, helper):
    global GatedRelay
    GatedRelay = make_gated_relay()
    sup = Supervisor(name, helper)
    try: return sup.main()
    except Exception as e:
        sup.log('supervisor failed:', repr(e)); sup._kill(); sup.state(state='failed', error=str(e)); return 1
