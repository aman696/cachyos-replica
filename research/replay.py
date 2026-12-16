"""Small reproducibility study. Run on x86-64 CachyOS as a regular user.
Only system-provided xz with fixed synthetic input is tested. No parameters.
This is not a security sandbox for running other, untrusted programs.
"""
import hashlib, json, re, shutil, subprocess, tempfile
from pathlib import Path
BIN = '/usr/bin/xz'
ENV = {'PATH':'/usr/bin','LC_ALL':'C','HOME':'/nonexistent'}
def execute(args, data=b'', ok=True):
    proc = subprocess.run(args, input=data, capture_output=True, env=ENV, check=False, timeout=25)
    if ok and proc.returncode: raise RuntimeError(proc.stderr.decode())
    return proc
def sha(b):
    return hashlib.sha256(b).hexdigest()
def inspect(visible):
    data = execute(['/usr/bin/readelf','-l','-d',visible]).stdout.decode()
    files = re.findall(r'Requesting program interpreter: ([^\]]+)',data)
    files += ['/usr/lib/'+item for item in re.findall(r'Shared library: \[([^\]]+)\]',data)]
    return files
inputs = ('CachyOS | controlled repeatability test | 0123456789\n'*16000).encode()
inputs += b''.join(hashlib.sha256(i.to_bytes(4,'big')).digest() for i in range(8192))
opts = [BIN, '-T1', '-6', '-c']
baseline = execute(opts,inputs).stdout
# Arch-specific resolver, not a general implementation of ld.so.
pending,done,paths=[BIN],set(),set()
while pending:
    name=pending.pop()
    path=Path(name).resolve(strict=True)
    if not (path.is_relative_to('/usr/lib') or path==Path(BIN)): raise ValueError(name)
    if path in done: continue
    done.add(path)
    paths.add(name)
    pending.extend(inspect(str(path)))
with tempfile.TemporaryDirectory(prefix='replica-check-') as t:
    root=Path(t)/'minimal'
    root.mkdir()
    (root/"dev").mkdir()
    records=[]
    for name in sorted(paths):
        src=Path(name).resolve()
        dest=root/name.lstrip('/')
        dest.parent.mkdir(parents=True,exist_ok=True)
        shutil.copyfile(src,dest)
        dest.chmod(0o555)
        records.append(dict(target=name,source=str(src),bytes=dest.stat().st_size,sha256=sha(dest.read_bytes()),package=execute(['/usr/bin/pacman','-Qo',str(src)]).stdout.decode().strip()))
    if not (root/'lib64').exists(): (root/'lib64').symlink_to('usr/lib')
    box=['/usr/bin/bwrap','--die-with-parent','--unshare-user','--unshare-pid','--unshare-uts','--unshare-ipc','--ro-bind',str(root),'/', '--dev','/dev','--chdir','/','--']
    marker=Path(t)/'unshared-synthetic.xz'
    marker.write_bytes(baseline)
    assert execute([BIN,'-dc',str(marker)]).stdout==inputs
    nofile=execute(box+[BIN,'-dc',str(marker)],ok=False)
    observed=[execute(box+opts,inputs).stdout for _ in range(3)]
    decoded=execute(box+[BIN,'-dc'],observed[-1]).stdout
    lib=root/'usr/lib/liblzma.so.5'
    lib.unlink()
    no_lib=execute(box+opts,inputs,False)
    result=dict(sample_bytes=len(inputs),sample_sha256=sha(inputs),native_compressed_bytes=len(baseline),compressed_sha256=sha(baseline),bytes_copied=sum(r['bytes'] for r in records),files=records,matched=[v==baseline for v in observed],decode_success=decoded==inputs,negative_unshared=(nofile.returncode!=0 and b'No such file' in nofile.stderr),negative_missing_lib=(no_lib.returncode!=0 and b'liblzma' in no_lib.stderr),scope='Filesystem isolation only. No VM, network isolation or CUDA test. Fresh bwrap per run against the same read-only tree.')
    print(json.dumps(result, indent=2))
    assert all(result['matched']) and result['decode_success'] and result['negative_unshared'] and result['negative_missing_lib']
