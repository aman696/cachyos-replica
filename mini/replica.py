"""Build and test a tiny CachyOS GCC userspace. Only the bundled synthetic test is trusted."""
import argparse,hashlib,json,os,re,shutil,subprocess as sp,tempfile,time,selectors
from pathlib import Path
here=Path(__file__).resolve().parent
env={'PATH':'/usr/bin','HOME':'/nonexistent','LC_ALL':'C','LANG':'C'}
def run(args,*,input=None,cwd=None,limit=20):
    p=sp.run(args,cwd=cwd,input=input,capture_output=True,env=env,timeout=limit)
    if p.returncode:raise RuntimeError(f'{args[0]} failed ({p.returncode})\n'+p.stdout.decode()[-1600:]+p.stderr.decode()[-2000:])
    return p.stdout
def build(root,extra=()):
    inventory={}
    def add(name):
        name=os.path.normpath(name)
        if name.startswith('/lib64/'):name='/usr/lib/'+Path(name).name
        if name in inventory:return
        src=Path(name).resolve(strict=True)
        if not any(src.is_relative_to(x) for x in ('/usr/lib','/usr/bin','/usr/include')):raise ValueError(src)
        dst=root/name.lstrip('/')
        dst.parent.mkdir(parents=True,exist_ok=True)
        shutil.copyfile(src,dst)
        dst.chmod(0o755 if os.access(src,os.X_OK) else 0o644)
        inventory[name]=src.stat().st_size
        with src.open('rb') as f:
            if f.read(4)!=b'\x7fELF':return
        info=run(['readelf','-l','-d',str(src)]).decode()
        for dep in re.findall(r'Requesting program interpreter: ([^\]]+)',info):add(dep)
        for soname in re.findall(r'Shared library: \[([^\]]+)\]',info):add('/usr/lib/'+soname)
    for f in 'bash gcc as ld id uname cat readlink'.split()+list(extra):add('/usr/bin/'+f)
    for f in ['cc1','collect2']:add(run(['gcc','-print-prog-name='+f]).decode().strip())
    for f in 'Scrt1.o crt1.o crti.o crtbeginS.o crtbegin.o crtendS.o crtend.o crtn.o libgcc.a libgcc_s_asneeded.so libatomic_asneeded.so libatomic.so libgcc_s.so libgcc_s.so.1 libc.so libc_nonshared.a'.split():
        add(run(['gcc','-print-file-name='+f]).decode().strip())
    headers=run(['gcc','-O1','-fno-lto','-fno-use-linker-plugin','-M',str(here/'squares.c')]).decode().replace(chr(92)+chr(10),' ').split()
    for f in headers:
        if f.startswith('/usr/'):add(f)
    for d in ['etc','dev','proc','tmp','home/agent','work','run','mnt']:
        (root/d).mkdir(parents=True,exist_ok=True)
    for d,target in [('lib','usr/lib'),('lib64','usr/lib'),('bin','usr/bin')]:
        (root/d).symlink_to(target)
    (root/'tmp').chmod(0o1777)
    (root/'etc/passwd').write_text('root:x:0:0:Guest:/home/agent:/bin/bash\n')
    (root/'etc/group').write_text('root:x:0:\n')
    shutil.copyfile(here/'squares.c',root/'work/squares.c')
    shutil.copyfile(here/'guest.sh',root/'test.sh')
    run(['gcc','-O1','-s','-o',str(root/'init'),str(here/'init.c')])
    return inventory
def ramdisk(root,dest):
    files=['.']+[str(p.relative_to(root)) for p in sorted(root.rglob('*'))]
    blob=run(['cpio','--null','-o','--format=newc','--owner=0:0','--quiet'],cwd=root,input=('\0'.join(files)+'\0').encode())
    del files
    dest.write_bytes(run(['gzip','-n','-1'],input=blob))
def unpack(src,path):
    path.mkdir()
    run(['cpio','-idm','--no-absolute-filenames','--quiet'],cwd=path,input=run(['gzip','-dc',str(src)]))
def run_user(root):
    marker=root.parent/'private-host-canary'
    marker.write_text('outside the guest')
    assert marker.is_file()
    ns=os.readlink('/proc/self/ns/net')
    cmd=['unshare','--user','--map-root-user','--net','--','bwrap','--die-with-parent','--new-session','--unshare-user','--uid','0','--gid','0','--unshare-uts','--hostname','cachy-mini','--unshare-pid','--unshare-ipc','--bind',str(root),'/', '--proc','/proc','--dev','/dev','--chdir','/work','--clearenv','--setenv','PATH','/usr/bin','--','/bin/bash','--noprofile','--norc','/test.sh',str(marker)]
    out=run(cmd,cwd=root).decode()
    if 'REPLICA_OK' not in out or ns in out:raise RuntimeError(out)
    return out
def test(d,archive):
    saved={}
    ref=d/'native-demo'
    run(['gcc','-O1','-fno-lto','-fno-use-linker-plugin','-Wall','-Werror','-o',str(ref),str(here/'squares.c')],cwd=d)
    native=run([str(ref)]).decode().strip()
    assert native==str(sum(i*i for i in range(1,1001)))
    print('Native reference:',native)
    for n in (1,2):
        root=d/('run'+str(n))
        unpack(archive,root)
        for name,content in saved.items():(root/'work'/name).write_bytes(content)
        t=time.monotonic()
        out=run_user(root)
        print(f'Run {n}  elapsed={time.monotonic()-t:.3f}s')
        print(out.strip())
        assert 'RESULT checked:'+native in out and 'HOST CANARY absent' in out
        if not (root/'etc/transient').exists():raise RuntimeError('No ephemeral edit')
        if n==1:
            for name in ('history.jsonl','summary.txt'):
                f=root/'work'/name
                if f.is_symlink() or not f.is_file() or f.stat().st_size>4096:raise ValueError(name)
                saved[name]=f.read_bytes()
        elif 'RESTORE PASS' not in out: raise RuntimeError('Resume failed')
        shutil.rmtree(root)
    print('Both writable copies discarded. Synthetic data only.')
def boot(archive,log=None):
    # Direct Linux boot, no disk, network, display, host share or monitor.
    qemu=shutil.which('qemu-system-x86_64',path='/usr/bin')
    if not qemu or not os.access('/dev/kvm',os.R_OK|os.W_OK):
        raise SystemExit('KVM NOT RUN: requires qemu-system-x86_64 and access to /dev/kvm.')
    kernel=Path('/boot/vmlinuz-linux-cachyos')
    if not kernel.is_file(): raise SystemExit('CachyOS kernel image missing.')
    args=[qemu,'-no-user-config','-nodefaults','-machine','q35,accel=kvm','-cpu','host','-smp','1','-m','512M',
          '-display','none','-nic','none','-serial','stdio','-monitor','none','-no-reboot',
          '-kernel',str(kernel),'-initrd',str(archive),'-append','console=ttyS0,115200 rdinit=/init panic=1']
    print('Starting diskless QEMU guest for a maximum of 60 s.')
    with sp.Popen(args,env=env,cwd=archive.parent,stdout=sp.PIPE,stderr=sp.STDOUT,stdin=sp.DEVNULL) as proc:
        buf=b''
        deadline=time.monotonic()+60
        try:
            with selectors.DefaultSelector() as poll:
                poll.register(proc.stdout,selectors.EVENT_READ)
                while time.monotonic()<deadline:
                    if not poll.select(.25):continue
                    chunk=os.read(proc.stdout.fileno(),8192)
                    if not chunk:break
                    buf=(buf+chunk)[-4194304:]
                    if b'VM_TEST_' in buf and (b'VM_TEST_PASS' in buf or b'VM_TEST_FAIL' in buf):break
        finally:
            if proc.poll() is None:
                proc.terminate()
                try:proc.wait(timeout=4)
                except sp.TimeoutExpired:proc.kill();proc.wait()
        text=buf.decode(errors='replace')
        print(text)
        print('QEMU exit status:',proc.returncode)
        if log:
            with log.open('x') as f:f.write(text)
        checks={'hostname cachy-guest':'host=cachy-guest' in text,'compile 333833500':'value=333833500' in text,
                'REPLICA_OK':'REPLICA_OK' in text,'VM_TEST_PASS':'VM_TEST_PASS' in text}
        for k,v in checks.items():print('CHECK',k,'PASS' if v else 'FAIL')
        if not all(checks.values()):raise SystemExit('Guest completion was not confirmed.')
        print('VM PASS')
def main():
    ap=argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--kvm',action='store_true',help='Also attempt diskless QEMU/KVM boot on CachyOS')
    ap.add_argument('--vm-only',action='store_true',help='Skip the namespace runs; build the image and boot it in QEMU/KVM')
    ap.add_argument('--serial-log',type=Path,help='Write the full QEMU serial output to a new file')
    ap.add_argument('--save-image',type=Path,help='Keep an extra copy of the generated initramfs at a new path')
    opts=ap.parse_args()
    if os.geteuid()==0:raise SystemExit('Run as a normal user.')
    if not __debug__:raise SystemExit('Run with assertions enabled.')
    os.sched_setaffinity(0,{min(os.sched_getaffinity(0))})
    os.nice(10)
    with tempfile.TemporaryDirectory(prefix='cachy-replica-',dir='/tmp') as d:
        d=Path(d)
        root=d/'base'
        archive=d/'mini.cpio.gz'
        inventory=build(root)
        ramdisk(root,archive)
        print('System files:',len(inventory),'payload bytes:',sum(inventory.values()))
        print('Gzip initramfs bytes:',archive.stat().st_size)
        print('SHA256',hashlib.sha256(archive.read_bytes()).hexdigest())
        print('Mode: shared Linux kernel, 1 CPU affinity, 256 MiB address space per test process')
        if not opts.vm_only:test(d,archive)
        if opts.save_image:
            with opts.save_image.open('xb') as f:f.write(archive.read_bytes())
        if opts.kvm or opts.vm_only:boot(archive,opts.serial_log)
if __name__=='__main__':
    main()
