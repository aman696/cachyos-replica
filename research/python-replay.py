"""Rebuild an observed subset of the CachyOS system Python for a fixed, trusted demo.
Run with python3 -I -B python-replay.py. Only standard library inputs, no network calls.
No security claim is made for this filesystem-only test harness.
"""
import hashlib, json, re, shutil, subprocess, tempfile
from pathlib import Path
env = {'PATH':'/usr/bin','LC_ALL':'C','HOME':'/nonexistent'}
def run(args,data=b'',ok=True):
    p = subprocess.run(args, input=data, capture_output=True, env=env, timeout=20)
    if ok and p.returncode: raise RuntimeError(p.stderr.decode()[:650])
    return p
binary = str(Path('/usr/bin/python3').resolve())
stdlib = Path(run([binary,'-I','-S','-B','-c','import sys;print(sys._stdlib_dir)']).stdout.decode().strip())
assert stdlib.parent == Path('/usr/lib')
payload = b"task-specific replica\n"*2048
script = """
import sys
data = sys.stdin.buffer.read()
if sys.argv[1]=='xz':
    import lzma
    out = lzma.compress(data)
else:
    import bz2
    out = bz2.compress(data)
sys.stdout.buffer.write(out)
if len(sys.argv)>2:
    for m in tuple(sys.modules.values()):
        name=getattr(m,'__file__',None)
        if name and name.startswith('/usr/lib/'):
            print(name,file=sys.stderr)
"""
def args(mode):
    return [binary,'-I','-S','-B','-c',script,mode]
def produce(root, modes):
    paths = {}
    def add(dst,src):
        if dst in paths: return
        src=src.resolve(strict=True)
        assert src.is_relative_to('/usr/lib') or str(src)==binary
        paths[dst]=src
        target=root/dst.lstrip('/')
        target.parent.mkdir(exist_ok=True,parents=True)
        shutil.copyfile(src,target)
        target.chmod(0o555)
        with src.open('rb') as f:
            if f.read(4)!=b'\x7fELF': return
        text=run(['/usr/bin/readelf','-l','-d',str(src)]).stdout.decode()
        names=re.findall(r'Requesting program interpreter: ([^\]]+)',text)
        names+=['/usr/lib/'+item for item in re.findall(r'Shared library: \[([^\]]+)\]',text)]
        for name in names:
            if name.startswith('/lib64/'): name='/usr/lib/'+Path(name).name
            add(name,Path(name))
    add(binary, Path(binary))
    # Python uses os.py to locate the stdlib even when this module is frozen.
    add(str(stdlib/'os.py'),stdlib/'os.py')
    for mode in modes:
        for line in run(args(mode)+['report'],payload).stderr.decode().splitlines():
            if line.startswith(str(stdlib)+'/') and line.endswith(('.py','.so')):
                add(line,Path(line))
    (root/'lib64').symlink_to('usr/lib')
    (root/'dev').mkdir()
    return {dst:src.stat().st_size for dst,src in paths.items()}
native={m:run(args(m),payload).stdout for m in ('xz','bz2')}
results=[]
for modes in [['xz'],['xz','bz2']]:
    with tempfile.TemporaryDirectory(prefix='stdlib-check-') as d:
        root=Path(d)
        files=produce(root,modes)
        box=['/usr/bin/bwrap','--die-with-parent','--unshare-user','--unshare-pid','--unshare-uts','--unshare-ipc','--ro-bind',d,'/','--dev','/dev','--chdir','/','--']
        rows={}
        for m in native:
            p=run(box+args(m),payload,False)
            rows[m]=dict(equal=p.returncode==0 and p.stdout==native[m],error=p.stderr.decode().strip()[-350:],native_sha256=hashlib.sha256(native[m]).hexdigest(),replay_sha256=hashlib.sha256(p.stdout).hexdigest() if p.returncode==0 else None)
        results.append(dict(covered=modes,files=len(files),bytes=sum(files.values()),test=rows,inventory=files))
print(json.dumps(results,indent=2))
assert results[0]['test']['xz']['equal'] and not results[0]['test']['bz2']['equal']
assert all(row['equal'] for row in results[1]['test'].values())
