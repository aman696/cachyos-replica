"""Builds the initramfs of one start: init, guest scripts, settings, saved history and staged imports."""
import hashlib, os, shlex, shutil, subprocess as sp
from pathlib import Path

from .manifest import SEALED_PROFILE
from .settings import CACHE, HERE, TOP

MOZILLA_TRUST = Path('/usr/share/ca-certificates/trust-source/mozilla.trust.p11-kit')   # ca-certificates-mozilla

def build_initramfs(sess, cfg, nonce, helper, rundir):
    root = rundir / 'initramfs'; shutil.rmtree(root, ignore_errors=True)
    for x in ('dev', 'proc', 'sys', 'cachy/history', 'cachy/import'): (root / x).mkdir(parents=True)
    CACHE.mkdir(parents=True, exist_ok=True)
    src = (HERE / 'init.c').read_bytes(); init = CACHE / f'init-{hashlib.sha256(src).hexdigest()[:16]}'
    if not init.exists():
        sp.run(['gcc', '-O2', '-static', '-s', '-o', str(init) + '.tmp', str(HERE / 'init.c')], check=True, env={'PATH': '/usr/bin', 'LC_ALL': 'C'})
        os.replace(str(init) + '.tmp', init)
    shutil.copyfile(init, root / 'init'); os.chmod(root / 'init', 0o755)
    shutil.copyfile(f'/usr/lib/modules/{os.uname().release}/kernel/fs/overlayfs/overlay.ko.zst', root / 'overlay.ko.zst')
    for f in ('agent.sh', 'xfer.py'): shutil.copyfile(HERE / f, root / 'cachy' / f)
    shutil.copyfile(HERE / 'relay' / 'relay_guest.py', root / 'cachy' / 'relay_guest.py')
    net = cfg.get('network', 'none') in ('internet', 'tor') and not helper
    if net:
        for f in ('netmux.py', 'net_guest.py'): shutil.copyfile(TOP / 'net' / f, root / 'cachy' / f)
        # HTTPS needs root certificates; the base images lack ca-certificates-mozilla. Copy only the packaged, public
        # Mozilla list (never /etc/ca-certificates: locally added CAs stay on the host); the guest extracts the bundle.
        if MOZILLA_TRUST.is_file(): shutil.copyfile(MOZILLA_TRUST, root / 'cachy' / 'mozilla.trust.p11-kit')
    serve = cfg.get('serve', 0) if not helper else 0
    if serve:
        for f in ('netmux.py', 'svc.py'): shutil.copyfile(TOP / 'net' / f, root / 'cachy' / f)
    if cfg.get('tool_profile') == SEALED_PROFILE and not helper: shutil.copyfile(HERE / 'torwin' / 'guest.py', root / 'cachy' / 'torwin.py')
    pi = next((d for d in cfg['disks'] if d.startswith('pi-')), '')
    conf = dict(CACHY_NAME=cfg['name'], CACHY_SESSION=nonce, CACHY_PI=f'/opt/{pi}' if pi else '', CACHY_IMPORT_TO=cfg['import_to'], CACHY_NET='1' if net else '', CACHY_SERVE=str(serve or ''))
    (root / 'cachy' / 'config.sh').write_text(''.join(f'{k}={shlex.quote(v)}\n' for k, v in conf.items()))
    (root / 'cachy' / 'env.sh').write_text(''.join(f'export {k}={shlex.quote(v)}\n' for k, v in cfg['env'].items()))
    (root / 'cachy' / 'setup.sh').write_text('' if helper else 'set -e\n' + ''.join(c + '\n' for c in cfg['setup']))
    if (sess.dir / 'history').exists():
        for f in (sess.dir / 'history').glob('*.jsonl'): shutil.copyfile(f, root / 'cachy' / 'history' / f.name)
    pend = sess.dir / 'imports' / 'pending'
    n_import = 0
    if not helper and (pend / 'manifest.tsv').exists():
        shutil.copytree(pend / 'files', root / 'cachy' / 'import' / 'files')
        shutil.copyfile(pend / 'manifest.tsv', root / 'cachy' / 'import' / 'manifest.tsv')
        n_import = len((pend / 'manifest.tsv').read_text().splitlines())
    files = ['.'] + [str(p.relative_to(root)) for p in sorted(root.rglob('*'))]
    blob = sp.run(['cpio', '--null', '-o', '--format=newc', '--owner=0:0', '--quiet'], cwd=root, input=('\0'.join(files) + '\0').encode(), capture_output=True, check=True).stdout
    out = rundir / 'initramfs.cpio.gz'
    out.write_bytes(sp.run(['gzip', '-n', '-1'], input=blob, capture_output=True, check=True).stdout)
    shutil.rmtree(root)
    return out, n_import
