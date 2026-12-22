"""M6.5: Content-addressed layers, incremental generation, invalidation, and LRU garbage collection."""
import contextlib, fcntl, hashlib, json, os, re, time
from pathlib import Path

BUILDER_VERSION = 'm6.5-v1'
DEFAULT_BUDGET_BYTES = 30 * 2**30
LAYER_REF_RE = re.compile(r'^[a-z0-9][a-z0-9-]{0,23}@[0-9a-f]{16,64}$')


class LayerConflictError(Exception):
    pass


def layer_key(packages, mtree_hashes=None, builder_version=BUILDER_VERSION):
    """Deterministic content-addressed key from sorted pkg=ver-rel, file mtree hashes, and builder version."""
    pkg_lines = sorted(f'{k}={v}' for k, v in packages.items())
    mt_lines = sorted(f'{p}:{h}' for p, h in (mtree_hashes or {}).items())
    payload = json.dumps({'builder': builder_version, 'packages': pkg_lines, 'mtree': mt_lines}, separators=(',', ':'))
    full = hashlib.sha256(payload.encode('utf-8')).hexdigest()
    return full[:16], full


def check_conflicts(layer_files):
    """Raise LayerConflictError if the same regular file path appears in two different layers.
    Shared directories (trailing '/') are harmless."""
    import posixpath
    owner = {}
    for layer_name, files in layer_files.items():
        for raw in files:
            s = str(raw)
            if s.endswith('/'):
                continue
            p = posixpath.normpath('/' + s.lstrip('/'))
            prev = owner.get(p)
            if prev is not None and prev != layer_name:
                raise LayerConflictError(f'file conflict: {p} in both {prev} and {layer_name}')
            owner[p] = layer_name
    return True


def invalidate_layers(trust_records, new_packages):
    """After an inventory update (e.g. pacman -Syu), mark only layers whose package versions changed as stale."""
    stale, valid = [], []
    for ref, rec in sorted(trust_records.items()):
        pkgs = rec.get('packages') or {}
        changed = [p for p, ver in pkgs.items() if new_packages.get(p) != ver]
        if changed:
            stale.append({'ref': ref, 'changed': sorted(changed)})
        else:
            valid.append(ref)
    return {'valid': valid, 'stale': stale}


class LayerStore:
    """Manages content-addressed layer images and their trust records on btrfs /home."""

    def __init__(self, store_dir, trust_path):
        self.store_dir = Path(store_dir)
        self.trust_path = Path(trust_path)

    def load_trust(self):
        if not self.trust_path.is_file():
            return {}
        return json.loads(self.trust_path.read_text())

    @contextlib.contextmanager
    def _locked(self):
        """Hold the trust-file lock for a whole load-change-write, so concurrent VM boots, builds and GC never lose a
        record. Not re-entrant: inside it, write with _write_trust(), not save_trust()."""
        self.trust_path.parent.mkdir(parents=True, exist_ok=True)
        with open(self.trust_path.with_name(self.trust_path.name + '.lock'), 'a+') as lf:
            fcntl.flock(lf.fileno(), fcntl.LOCK_EX)
            yield

    def _write_trust(self, data):
        tmp = self.trust_path.with_name(self.trust_path.name + f'.tmp{os.getpid()}')
        with open(tmp, 'w') as f:
            f.write(json.dumps(data, indent=1, sort_keys=True) + '\n')
            f.flush(); os.fsync(f.fileno())
        os.replace(tmp, self.trust_path)

    def save_trust(self, data):
        with self._locked():
            self._write_trust(data)

    def touch(self, refs):
        """Update last_used timestamps for layers attached at VM boot (true LRU for gc-layers)."""
        if not refs:
            return
        now = time.time()
        with self._locked():
            trust = self.load_trust()
            changed = False
            for r in refs:
                if r in trust:
                    trust[r]['last_used'] = now
                    changed = True
            if changed:
                self._write_trust(trust)

    def plan(self, groups, mtree_by_layer=None, builder_version=BUILDER_VERSION):
        """Given {layer_name: {pkg: ver-rel}}, return reuse/build plan without rebuilding unchanged layers."""
        trust = self.load_trust()
        mt = mtree_by_layer or {}
        out = []
        for name, pkgs in groups.items():
            short_key, full_sha = layer_key(pkgs, mt.get(name), builder_version=builder_version)
            ref = f'{name}@{short_key}'
            rec = trust.get(ref)
            img = self.store_dir / f'{short_key}.img'
            reuse = bool(rec and rec.get('key_sha256') == full_sha and img.is_file())
            out.append({
                'name': name, 'key': short_key, 'key_sha256': full_sha, 'ref': ref,
                'action': 'reuse' if reuse else 'build', 'packages': dict(sorted(pkgs.items())),
                'image': str(img),
            })
        return out

    def record(self, name, key, key_sha256, image_path, packages):
        """Record a built layer image (sha256 + package map) into trust/layers.json."""
        p = Path(image_path)
        h = hashlib.sha256()
        with open(p, 'rb') as f:
            for c in iter(lambda: f.read(1 << 20), b''):
                h.update(c)
        ref = f'{name}@{key}'
        rec = {
            'name': name,
            'key': key,
            'key_sha256': key_sha256,
            'image_sha256': h.hexdigest(),
            'image_bytes': p.stat().st_size,
            'packages': dict(sorted(packages.items())),
            'created': time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime()),
            'last_used': time.time(),
        }
        with self._locked():
            trust = self.load_trust()
            trust[ref] = rec
            self._write_trust(trust)
        return ref

    def manifest_refs(self, planned):
        return [x['ref'] for x in planned]

    def gc(self, referenced_refs, budget_bytes=DEFAULT_BUDGET_BYTES, dry_run=False):
        """LRU garbage collection: keep total size <= budget_bytes, NEVER deleting referenced layers.
        Layer images are content-addressed, so several refs (names) can share one image file: an image is deleted
        only when none of its refs is referenced, and its size counts once. referenced_refs must be given (an empty
        list means nothing is in use); None is refused so a caller cannot forget to say what is in use."""
        if referenced_refs is None:
            raise ValueError('gc: referenced_refs is required (pass [] if no session uses any layer)')
        with self._locked():
            return self._gc_locked(referenced_refs, budget_bytes, dry_run)

    def _gc_locked(self, referenced_refs, budget_bytes, dry_run):
        trust = self.load_trust()
        pinned = set(referenced_refs)
        by_key = {}
        for ref, rec in trust.items():
            by_key.setdefault(rec['key'], []).append(ref)
        def size(key):
            img = self.store_dir / f'{key}.img'
            return img.stat().st_size if img.is_file() else max(int(trust[r].get('image_bytes') or 0) for r in by_key[key])
        total = sum(size(k) for k in by_key)
        candidates = sorted((max(float(trust[r].get('last_used') or 0.0) for r in refs), key)
                            for key, refs in by_key.items() if not pinned & set(refs))   # oldest first
        removed = []
        for _, key in candidates:
            if total <= budget_bytes:
                break
            total -= size(key)
            removed += sorted(by_key[key])
            if not dry_run:
                img = self.store_dir / f'{key}.img'
                if img.is_file():
                    img.unlink()
                for r in by_key[key]:
                    trust.pop(r, None)
        if removed and not dry_run:
            self._write_trust(trust)
        return {'removed': removed, 'remaining_bytes': total}
