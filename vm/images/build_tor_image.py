#!/usr/bin/env python3
"""Builds the read-only base image of the Tor window (docs/decisions/0014-tor-window.md): Tor Browser, an X server that
speaks RFB (Xvnc) and what cachy's guest needs, as one ext4 image.

  python3 -I -B vm/images/build_tor_image.py [--store DIR] [--images DIR] [--trust FILE] [--force]

Runs as the normal user and mounts nothing. Packages come from the official Arch repositories core and extra; pacman
checks their signatures with a new keyring made from the host's archlinux-keyring package. No packaged program, scriptlet
or hook runs on the host: what those would make (ld.so.cache, schemas, loader caches, the certificate bundle) is made in
an offline cachy VM started from a first image, comes back through cachy's framed export, and goes into the final image.
"""
import argparse, io, json, os, posixpath, re, shutil, stat, subprocess as sp, sys, tarfile, tempfile, time
from pathlib import Path

VM = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(VM))
from launcher.files import sha256_file   # noqa: E402

VERSION = '16.0.4'
NAME = f'base-tor-{VERSION}'
BROWSER = f'tor-browser-linux-x86_64-{VERSION}.tar.xz'
BROWSER_SHA256 = '8c2a2a21b697264e5e6fdd9d0646429db14672d2c0d0b4dae3b5c93dca121855'
BROWSER_KEY = 'EF6E286DDA85EA2A4BA7DE684E2C6E8793298290'     # Tor Browser Developers (signing key)
MIRROR = 'https://fastly.mirror.pkgbuild.com/$repo/os/$arch'
PACKAGES = ['filesystem', 'bash', 'coreutils', 'util-linux', 'gawk', 'grep', 'sed', 'findutils', 'python', 'ca-certificates-utils',
            'ca-certificates-mozilla', 'tigervnc', 'openbox', 'gtk3', 'alsa-lib', 'dbus', 'libmd']      # mesa and libmd: Xvnc is linked with libgbm and libmd
# Dependencies that are not needed here: GPU drivers, media players' codecs, scripts of tigervnc that are not used, headers.
# The offline VM checks that every program and library that is used still finds all its libraries.
DROP = {'llvm-libs', 'spirv-tools', 'libelf', 'lm_sensors', 'vulkan-icd-loader', 'ffmpeg', 'perl', 'fltk1.3', 'libpipewire', 'xorg-xinit', 'iso-codes', 'adwaita-fonts', 'linux-api-headers',
        'xorgproto', 'xcb-proto', 'shadow', 'xorg-fonts-encodings', 'ca-certificates', 'libjxl'}
EXCLUDE = ('usr/share/man/', 'usr/share/doc/', 'usr/share/info/', 'usr/share/locale/', 'usr/share/gtk-doc/', 'usr/share/help/', 'usr/include/',
           'usr/share/i18n/', 'usr/share/licenses/', 'usr/share/bash-completion/', 'usr/share/zsh/', 'usr/share/fish/', 'usr/share/gir-1.0/',
           'usr/share/vala/', 'usr/lib/pkgconfig/', 'usr/share/pkgconfig/', 'usr/lib/cmake/', 'usr/share/alsa/ucm2/', 'usr/share/factory/',
           'usr/share/aclocal/', 'usr/lib/systemd/', 'usr/lib/udev/', 'usr/share/applications/', 'usr/share/libalpm/', 'usr/lib/dri/', 'usr/lib/gbm/', 'boot/')
EXCLUDE_RE = re.compile(r'usr/lib/[^/]*\.a|usr/lib/lib(gallium|vulkan_)[^/]*|usr/lib/python3\.\d+/(test|idlelib|tkinter|turtledemo|ensurepip|config-[^/]*)/.*|.*\.opt-[12]\.pyc')
# Tor Browser without its own tor (the only way out is cachy's filter), without the updater and without the documents
BROWSER_EXCLUDE = ('Browser/TorBrowser/Tor/tor', 'Browser/TorBrowser/Tor/torrc', 'Browser/TorBrowser/Tor/torrc-defaults', 'Browser/TorBrowser/Tor/geoip',
                   'Browser/TorBrowser/Tor/geoip6', 'Browser/TorBrowser/Tor/PluggableTransports', 'Browser/TorBrowser/Tor/libssl.so.3',
                   'Browser/TorBrowser/Tor/libcrypto.so.3', 'Browser/TorBrowser/Tor/libevent-2.1.so.7', 'Browser/TorBrowser/Docs',
                   'Browser/TorBrowser/Data', 'Browser/updater', 'Browser/updater.ini', 'Browser/update-settings.ini')
BROWSER_DIR = 'opt/tor-browser'
GENERATED = {
    'etc/passwd': ('root:x:0:0:root:/root:/bin/bash\nagent:x:1000:1000:agent:/home/agent:/bin/bash\nnobody:x:65534:65534:Nobody:/:/usr/bin/nologin\n', 0o644),
    'etc/group': ('root:x:0:root\ntty:x:5:\nagent:x:1000:\nnobody:x:65534:\n', 0o644),
    'etc/shadow': ('root:!*:20000::::::\nagent:!*:20000::::::\nnobody:!*:20000::::::\n', 0o600),
    'etc/gshadow': ('root:!*::root\ntty:!*::\nagent:!*::\nnobody:!*::\n', 0o600),
    'etc/hostname': ('cachy-guest\n', 0o644),
    'etc/resolv.conf': ('', 0o644),
    'etc/machine-id': ('0' * 31 + '1\n', 0o444),      # the same in every guest, so it says nothing about this machine
    f'{BROWSER_DIR}/Browser/is-packaged-app': ('', 0o644),       # Tor Browser's own switch for a read-only install: its data goes below $HOME
    # no updates of the browser or its extension: the image is read-only and replaced as a whole
    f'{BROWSER_DIR}/Browser/distribution/policies.json': (json.dumps({'policies': {'DisableAppUpdate': True, 'ExtensionUpdate': False}}, indent=1) + '\n', 0o644),
}
EXTRA_DIRS = {'dev': 0o755, 'proc': 0o755, 'sys': 0o755, 'run': 0o755, 'tmp': 0o1777, 'root': 0o700, 'home/agent': 0o755, 'work': 0o755,
              'var/log': 0o755, 'var/tmp': 0o1777, 'mnt': 0o755}
# Made in the offline VM; only these paths are taken from it.
FINISH = r'''set -eu
ldconfig
mkdir -p /usr/lib/gdk-pixbuf-2.0/2.10.0 /usr/lib/gtk-3.0/3.0.0
glib-compile-schemas /usr/share/glib-2.0/schemas
gdk-pixbuf-query-loaders --update-cache
gtk-query-immodules-3.0 --update-cache
update-mime-database /usr/share/mime
update-ca-trust extract
gio-querymodules /usr/lib/gio/modules || true
missing=0
for f in /usr/bin/Xvnc /usr/bin/openbox /usr/bin/python3 /usr/bin/bash /usr/bin/xkbcomp /usr/bin/bwrap /usr/lib/libgtk-3.so.0 /usr/lib/libasound.so.2 \
         /usr/lib/gdk-pixbuf-2.0/*/loaders/*.so /usr/lib/glycin-loaders/*/glycin-image-rs /usr/lib/glycin-loaders/*/glycin-svg /usr/lib/python3*/lib-dynload/_s[os]*.so \
         BROWSER/libxul.so BROWSER/firefox.real BROWSER/libmozgtk.so BROWSER/libsoftokn3.so BROWSER/libfreeblpriv3.so; do
  [ -f "$f" ] || continue
  n=$(LD_LIBRARY_PATH=BROWSER ldd "$f" 2>&1 | grep 'not found' || true)
  [ -z "$n" ] || { echo "MISSING $f: $n"; missing=1; }
done
[ "$missing" = 0 ]
cd /
python3 - <<'P'
import tarfile
from pathlib import Path
want = ['etc/ld.so.cache', 'usr/share/glib-2.0/schemas/gschemas.compiled', 'usr/share/mime', 'etc/ca-certificates/extracted', 'usr/lib/gio/modules/giomodule.cache']
want += [str(p) for g in ('usr/lib/gdk-pixbuf-2.0/*/loaders.cache', 'usr/lib/gtk-3.0/*/immodules.cache') for p in Path('.').glob(g)]
with tarfile.open('/workspace/generated.tar', 'w') as t:
    for w in want:
        if Path(w).exists(): t.add(w)
P
echo FINISH_OK
'''.replace('BROWSER', f'/{BROWSER_DIR}/Browser')
FINISH_PATHS = re.compile(r'etc/ld\.so\.cache|usr/share/glib-2\.0/schemas/gschemas\.compiled|usr/share/mime(/.+)?|etc/ca-certificates/extracted(/.+)?|'
                          r'usr/lib/gio/modules/giomodule\.cache|usr/lib/gdk-pixbuf-2\.0/[^/]+/loaders\.cache|usr/lib/gtk-3\.0/[^/]+/immodules\.cache')


class BuildError(Exception): pass


# ------------------------------------------------------------------ package list (pacman's sync databases)
def parse_desc(text):
    out, key = {}, None
    for line in text.splitlines():
        if len(line) > 2 and line.startswith('%') and line.endswith('%'): key = line.strip('%'); out[key] = []
        elif line and key: out[key].append(line)
    return out

def read_db(paths):
    """name -> fields, and what each name or soname is provided by. The first repository wins, as in pacman."""
    pkgs, provides = {}, {}
    for p in paths:
        with tarfile.open(p) as t:
            for m in t:
                if not m.isfile() or not m.name.endswith('/desc'): continue
                f = parse_desc(t.extractfile(m).read().decode()); n = f['NAME'][0]
                if n in pkgs: continue
                pkgs[n] = f
    for n in pkgs: provides[n] = n
    for n, f in pkgs.items():
        for pv in f.get('PROVIDES', []): provides.setdefault(re.split(r'[<>=]', pv)[0], n)
    return pkgs, provides

def closure(pkgs, provides, roots, drop=frozenset()):
    seen, todo = set(), list(roots)
    while todo:
        n = provides.get(re.split(r'[<>=]', todo.pop())[0])
        if n is None: raise BuildError('a dependency is in no repository')
        if n in seen or n in drop: continue
        seen.add(n); todo += pkgs[n].get('DEPENDS', [])
    return sorted(seen)


# ------------------------------------------------------------------ the tree, kept as a tar file (nothing is unpacked on the host)
def safe_path(name):
    n = name[2:] if name.startswith('./') else name
    n = n.rstrip('/')
    if not n or n.startswith('/') or '\0' in n or any(x in ('', '.', '..') for x in n.split('/')): raise BuildError(f'unsafe path in an archive: {name[:120]!r}')
    return n

class Tree:
    """Adds files to one tar. Refuses unsafe names, devices and anything below a symlink; drops setuid and setgid."""
    def __init__(self, tar): self.tar, self.seen, self.bytes = tar, {}, 0
    def _info(self, path, mode, mtime):
        ti = tarfile.TarInfo(path); ti.uid = ti.gid = 0; ti.uname = ti.gname = 'root'; ti.mode = mode & 0o1777; ti.mtime = int(mtime); return ti
    def _parents(self, path, mtime):
        parts = path.split('/')
        for i in range(1, len(parts)):
            q = '/'.join(parts[:i]); k = self.seen.get(q)
            if k is None: self.dir(q, 0o755, mtime)
            elif k != 'dir': raise BuildError(f'{path}: {q} is a {k}, not a folder')
    def dir(self, path, mode, mtime=0):
        if path in self.seen:
            if self.seen[path] != 'dir': raise BuildError(f'{path}: folder over a {self.seen[path]}')
            return
        self._parents(path, mtime)
        ti = self._info(path, mode, mtime); ti.type = tarfile.DIRTYPE; self.tar.addfile(ti); self.seen[path] = 'dir'
    def link(self, path, target, mtime=0):
        if path in self.seen: raise BuildError(f'{path}: is there twice')
        self._parents(path, mtime)
        end = posixpath.normpath(posixpath.join('/', posixpath.dirname(path), target))
        if '\0' in target or not end.startswith('/'): raise BuildError(f'{path}: bad link')
        ti = self._info(path, 0o777, mtime); ti.type = tarfile.SYMTYPE; ti.linkname = target; self.tar.addfile(ti); self.seen[path] = 'link'
    def file(self, path, data, mode, mtime=0):
        if path in self.seen: raise BuildError(f'{path}: is there twice')
        self._parents(path, mtime)
        ti = self._info(path, mode, mtime); ti.size = len(data); self.tar.addfile(ti, io.BytesIO(data)); self.seen[path] = 'file'; self.bytes += len(data)
    def archive(self, tar, keep, rename=lambda p: p, mode=lambda m: m):
        """Copies the members `keep(path)` accepts. Hard links become copies of the file they name."""
        n = 0
        for m in tar:
            p = safe_path(m.name)
            if not keep(p): continue
            q = rename(p)
            if m.isdir(): self.dir(q, mode(m.mode), m.mtime)
            elif m.issym(): self.link(q, m.linkname, m.mtime)
            elif m.isreg() or m.islnk(): self.file(q, tar.extractfile(m).read(), mode(m.mode), m.mtime); n += 1
            else: raise BuildError(f'{p}: not a file, folder or link')
        return n

def keep_package(p):
    if p.split('/')[0].startswith('.') or p in GENERATED: return False                # .PKGINFO, .INSTALL (never run), .MTREE
    return not (p + '/').startswith(EXCLUDE) and not EXCLUDE_RE.fullmatch(p)

def keep_browser(p):
    top, _, rest = p.partition('/')
    if top != 'tor-browser': raise BuildError(f'{p}: not in tor-browser/')
    return not any(rest == x or rest.startswith(x + '/') for x in BROWSER_EXCLUDE)

def compose(out, packages, browser, generated=None):
    """Writes the whole tree as a tar. generated = the tar from the offline VM: its files replace those of the packages."""
    late = {}
    if generated:
        with tarfile.open(generated) as t:
            for m in t:
                p = safe_path(m.name)
                if not FINISH_PATHS.fullmatch(p): raise BuildError(f'{p}: not a file the offline VM should make')
                if m.isreg(): late[p] = t.extractfile(m).read()
                elif m.issym(): late[p] = m.linkname
                elif not m.isdir(): raise BuildError(f'{p}: not a file or link')
    now = int(time.time())
    with tarfile.open(out, 'w', format=tarfile.PAX_FORMAT) as tar:
        tree = Tree(tar)
        for p in packages:
            with tarfile.open(p) as t: tree.archive(t, lambda x: keep_package(x) and x not in late)
        with tarfile.open(browser) as t:
            # the archive has private modes (0600); in the image everyone may read and nobody may write
            tree.archive(t, keep_browser, lambda x: f'opt/{x}', lambda m: 0o755 if m & 0o100 else 0o644)
        for p, (text, mode) in GENERATED.items(): tree.file(p, text.encode(), mode, now)
        for p, v in late.items():
            if isinstance(v, str): tree.link(p, v, now)
            else: tree.file(p, v, 0o644, now)
        for p, mode in EXTRA_DIRS.items(): tree.dir(p, mode, now)
    return tree


# ------------------------------------------------------------------ steps
def run(cmd, **kw):
    r = sp.run([str(c) for c in cmd], capture_output=True, text=True, env={'PATH': '/usr/bin', 'LC_ALL': 'C.UTF-8', 'HOME': '/nonexistent'}, **kw)
    if r.returncode: raise BuildError(f'{Path(str(cmd[0])).name} failed ({r.returncode}): {(r.stdout + r.stderr)[-3000:]}')
    return r.stdout

def check_browser(downloads, work):
    f = downloads / BROWSER
    if not f.is_file(): raise BuildError(f'{f} is missing. Get it and its .asc from https://www.torproject.org/download/')
    if sha256_file(f) != BROWSER_SHA256: raise BuildError(f'{f.name}: wrong sha256')
    key, sig = downloads / 'tor.key', downloads / (BROWSER + '.asc')
    if not key.is_file() or not sig.is_file(): raise BuildError('tor.key or the .asc signature is missing')
    home = work / 'torkey'; home.mkdir(mode=0o700)
    run(['gpg', '--homedir', home, '--batch', '--quiet', '--no-autostart', '--import', key])
    out = run(['gpg', '--homedir', home, '--batch', '--no-autostart', '--status-fd', '1', '--verify', sig, f])
    if not re.search(rf'^\[GNUPG:\] VALIDSIG .*\b{BROWSER_KEY}$', out, re.M): raise BuildError(f'{f.name}: not signed by {BROWSER_KEY}')
    return f

def ntfs_name(name): return name.replace(':', '%3A')

class Pacman:
    """pacman with a configuration, database, root and keyring of its own; it only downloads and verifies."""
    def __init__(self, work, cache):
        for d in ('db', 'root', 'nohooks'): (work / d).mkdir()
        self.db, self.gpg = work / 'db', work / 'keys'; self.gpg.mkdir(mode=0o700)
        conf = work / 'pacman.conf'
        conf.write_text('[options]\nArchitecture = x86_64\nSigLevel = Required DatabaseOptional\nParallelDownloads = 5\n'
                        + ''.join(f'[{r}]\nSigLevel = Required DatabaseOptional\nServer = {MIRROR}\n' for r in ('core', 'extra')))
        self.cmd = ['fakeroot', 'pacman', '--config', conf, '--dbpath', self.db, '--root', work / 'root', '--cachedir', cache, '--gpgdir', self.gpg,
                    '--hookdir', work / 'nohooks', '--logfile', '/dev/null', '--noconfirm', '--noprogressbar']
        for a in (['--init'], ['--populate', 'archlinux']): run(['fakeroot', 'pacman-key', '--gpgdir', self.gpg] + a)
    def close(self): sp.run(['gpgconf', '--homedir', str(self.gpg), '--kill', 'all'], capture_output=True)
    def fetch(self, cache, stored):
        """cache is on a Linux file system (package names have ':', which NTFS refuses); stored keeps the packages for the next build."""
        run(self.cmd + ['-Sy'])
        pkgs, provides = read_db([self.db / 'sync' / f'{r}.db' for r in ('core', 'extra')])
        names = closure(pkgs, provides, PACKAGES, DROP)
        for n in names:
            f = pkgs[n]['FILENAME'][0]
            for x in (f, f + '.sig'):
                if (stored / ntfs_name(x)).is_file(): shutil.copyfile(stored / ntfs_name(x), cache / x)
        have = {p.name for p in cache.iterdir()}
        run(self.cmd + ['-Swdd'] + names)              # -w: download and verify only; -dd: the list is already complete
        out, new = [], 0
        for n in names:
            f = cache / pkgs[n]['FILENAME'][0]
            if sha256_file(f) != pkgs[n]['SHA256SUM'][0]: raise BuildError(f'{f.name}: sha256 differs from the database')
            run(['pacman-key', '--gpgdir', self.gpg, '--verify', str(f) + '.sig', f])     # again, and not only by pacman -Sw
            if f.name not in have:
                new += f.stat().st_size
                for x in (f, Path(str(f) + '.sig')): shutil.copyfile(x, stored / ntfs_name(x.name))
            out.append((n, pkgs[n]['VERSION'][0], f, pkgs[n]['SHA256SUM'][0]))
        return out, new

def make_image(tar, img, entries, slack=64 * 2**20):
    size = int(tar.stat().st_size * 1.12) + slack; size -= size % 4096
    with open(img, 'wb') as f: f.truncate(size)
    run(['mkfs.ext4', '-q', '-F', '-L', 'cachy-tor', '-m', '0', '-O', '^has_journal', '-N', int(entries * 1.2) + 2048, '-E', 'root_owner=0:0', '-d', tar, img])
    run(['e2fsck', '-fn', img])
    return size

def finish_in_vm(img, work):
    """Boots the first image as a cachy session without network and brings back generated.tar through the framed export."""
    images, home, trust, out = work / 'images', work / 'sessions', work / 'trust.json', work / 'export'
    (images / 'base-stage').mkdir(parents=True); os.link(img, images / 'base-stage' / 'base.img')
    trust.write_text(json.dumps({'base-stage': {'sha256': sha256_file(img), 'bytes': img.stat().st_size}}))
    name = 'torimg-build'
    (work / 'm.toml').write_text(f'name = "{name}"\nbase = "base-stage"\ncpus = 2\nmemory = "1024M"\nstorage = "256M"\nos_overlay = "512M"\nnetwork = "none"\n')
    env = dict(os.environ, CACHY_HOME=str(home), CACHY_IMAGES=str(images), CACHY_TRUST=str(trust))
    def cachy(*a):
        r = sp.run([sys.executable, '-I', '-B', str(VM / 'cachy.py'), *a], capture_output=True, text=True, env=env); return r.returncode, r.stdout + r.stderr
    try:
        for a in (['create', str(work / 'm.toml')], ['start', name]):
            rc, o = cachy(*a)
            if rc: raise BuildError(f'offline VM: {o[-2000:]}')
        rc, o = cachy('exec', name, '--', FINISH)
        if rc or 'FINISH_OK' not in o: raise BuildError(f'offline VM, finishing: {o[-3000:]}')
        rc, o = cachy('export', name, 'generated.tar', '--out', str(out))
        if rc: raise BuildError(f'offline VM, export: {o[-2000:]}')
    finally: cachy('destroy', name, '--yes', '--force')
    return out / 'generated.tar'

def is_compressed(folder):
    """NTFS only: new files in a folder with the compression attribute get corrupted (docs/decisions/0006-storage-policy.md)."""
    try: v = os.getxattr(folder, 'system.ntfs_attrib_be')
    except OSError: return False
    return bool(int.from_bytes(v, 'big') & 0x800)

def store(img, dst, digest):
    dst.parent.mkdir(parents=True, exist_ok=True)
    if is_compressed(dst.parent): raise BuildError(f'{dst.parent} is a compressed NTFS folder')
    with open(img, 'rb') as i, open(dst, 'xb') as o:
        shutil.copyfileobj(i, o, 4 << 20); o.flush(); os.fsync(o.fileno()); os.posix_fadvise(o.fileno(), 0, 0, os.POSIX_FADV_DONTNEED)
    if sha256_file(dst) != digest: raise BuildError(f'{dst}: reading it back gives another sha256')

def record(trust, name, rec, replace=False):
    """Adds one record and keeps all others and the file's mode."""
    old = json.loads(trust.read_text()) if trust.exists() else {}
    if name in old and not replace: raise BuildError(f'trust record for {name} already exists')
    mode = stat.S_IMODE(trust.stat().st_mode) if trust.exists() else 0o444
    old[name] = rec; tmp = trust.with_name(trust.name + '.new')
    tmp.write_text(json.dumps(old, indent=1) + '\n'); tmp.chmod(mode); os.replace(tmp, trust)

def main(argv=None):
    a = argparse.ArgumentParser(description=__doc__.split('\n')[0])
    a.add_argument('--store', type=Path, default=Path('/mnt/shared/AI/vm/tor-browser'), help='has downloads/ with Tor Browser; packages go to pkgs/')
    a.add_argument('--images', type=Path, default=Path('/mnt/shared/AI/vm/cachy-m3'))
    a.add_argument('--trust', type=Path, default=VM.parent / 'trust' / 'base-images.json')
    a.add_argument('--force', action='store_true', help=f'replace {NAME} and its record')
    a = a.parse_args(argv)
    if os.geteuid() == 0: raise BuildError('run this as the normal user')
    if not a.store.is_dir() or not a.images.is_dir(): raise BuildError('the shared drive is not mounted (or --store/--images is wrong)')
    out = a.images / NAME; t0 = time.monotonic()
    if out.exists() and not a.force: raise BuildError(f'{out} exists (--force replaces it)')
    stored = a.store / 'pkgs'; stored.mkdir(exist_ok=True)
    if is_compressed(stored): raise BuildError(f'{stored} is a compressed NTFS folder')
    with tempfile.TemporaryDirectory(prefix='torimg-', dir='/var/tmp') as d:
        work = Path(d); print('checking Tor Browser', flush=True)
        browser = check_browser(a.store / 'downloads', work)
        print('packages', flush=True)
        cache = work / 'cache'; cache.mkdir(); pm = Pacman(work, cache)
        try: pkgs, new = pm.fetch(cache, stored)
        finally: pm.close()
        total = sum(p[2].stat().st_size for p in pkgs)
        print(f'{len(pkgs)} packages, {total / 2**20:.1f} MiB in all, {new / 2**20:.1f} MiB downloaded now, all signatures good', flush=True)
        paths = [p[2] for p in pkgs]
        tree = compose(work / 'stage.tar', paths, browser)
        make_image(work / 'stage.tar', work / 'stage.img', len(tree.seen)); (work / 'stage.tar').unlink()
        print('finishing in an offline VM', flush=True)
        gen = finish_in_vm(work / 'stage.img', work); shutil.rmtree(work / 'images'); (work / 'stage.img').unlink()
        tree = compose(work / 'base.tar', paths, browser, gen)
        size = make_image(work / 'base.tar', work / 'base.img', len(tree.seen)); (work / 'base.tar').unlink()
        digest = sha256_file(work / 'base.img')
        if out.exists():                                    # --force: only the files this script writes
            for f in ('base.img', 'base.img.sha256', 'MANIFEST.json'): (out / f).unlink(missing_ok=True)
        store(work / 'base.img', out / 'base.img', digest)
    built = time.strftime('%Y-%m-%dT%H:%M:%S%z')
    (out / 'base.img.sha256').write_text(f'{digest}  base.img\n')
    (out / 'MANIFEST.json').write_text(json.dumps(dict(
        browser={'file': BROWSER, 'sha256': BROWSER_SHA256, 'signed_by': BROWSER_KEY}, mirror=MIRROR, image_sha256=digest, image_bytes=size, built=built,
        packages={n: {'version': v, 'file': f.name, 'sha256': h} for n, v, f, h in pkgs}), indent=1) + '\n')
    record(a.trust, NAME, {'sha256': digest, 'bytes': size, 'source': f'build_tor_image.py: Tor Browser {VERSION} and {len(pkgs)} signed Arch packages', 'recorded': built}, a.force)
    print(f'{out}/base.img: {size / 2**20:.0f} MiB, {len(tree.seen)} entries, files {tree.bytes / 2**20:.0f} MiB, sha256 {digest}, read back the same, '
          f'{time.monotonic() - t0:.0f} s\nrecord added to {a.trust}')

if __name__ == '__main__':
    try: main()
    except BuildError as e: sys.exit(f'build_tor_image: {e}')
