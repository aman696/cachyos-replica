"""Manifests: trusted image records and the strict check of a session's TOML file."""
import json, os, re, tomllib
from pathlib import Path

from .files import size_bytes
from .settings import NAME_RE, TRUST, VM_ROOT, CachyError

MANIFEST_KEYS = {'name', 'base', 'disks', 'cpus', 'memory', 'storage', 'os_overlay', 'model', 'tool_profile', 'network', 'serve', 'services', 'import', 'env', 'setup'}
NETWORK_MODES = ('none', 'internet', 'tor')
TOOL_PROFILE_MODES = ('pi', 'scout', 'tor-window')
SEALED_PROFILE = 'tor-window'      # nothing but the served port leaves the guest: no exports, no history, no logs of addresses
PROXY_VARS = {'http_proxy', 'https_proxy', 'all_proxy', 'no_proxy', 'ftp_proxy'}

def trusted():
    return json.loads(TRUST.read_text())

def image_path(rec):
    d = VM_ROOT / rec
    imgs = sorted(d.glob('*.img'))
    if len(imgs) != 1: raise CachyError(f'trusted image {rec}: expected one .img in {d}')
    return imgs[0]

def load_manifest(path, name_override=None):
    try: m = tomllib.loads(Path(path).read_text())
    except (OSError, tomllib.TOMLDecodeError) as e: raise CachyError(f'manifest: {e}')
    extra = set(m) - MANIFEST_KEYS
    if extra: raise CachyError(f'manifest: unknown key(s) {sorted(extra)}')
    if name_override: m['name'] = name_override
    out = {}
    out['name'] = m.get('name')
    if not isinstance(out['name'], str) or not NAME_RE.fullmatch(out['name']): raise CachyError('manifest: name must match [a-z0-9][a-z0-9-]{0,23}')
    t = trusted()
    out['base'] = m.get('base')
    if out['base'] not in t or not out['base'].startswith('base-'): raise CachyError(f'manifest: base must be a trusted base image ({", ".join(k for k in t if k.startswith("base-"))})')
    out['disks'] = m.get('disks', [])
    if not isinstance(out['disks'], list) or len(out['disks']) > 4 or any(d not in t or d.startswith('base-') or len(d) > 17 for d in out['disks']):
        raise CachyError('manifest: disks must be a list of up to 4 trusted non-base images')
    ncpu = os.cpu_count() or 1
    out['cpus'] = m.get('cpus', 2)
    if not isinstance(out['cpus'], int) or isinstance(out['cpus'], bool) or not 1 <= out['cpus'] <= max(1, ncpu - 1):
        raise CachyError(f'manifest: cpus must be 1..{max(1, ncpu - 1)} (one host core stays free)')
    memtotal = int(re.search(r'MemTotal:\s+(\d+)', Path('/proc/meminfo').read_text()).group(1)) * 1024
    out['memory'] = m.get('memory', '1536M'); mb = size_bytes(out['memory'], 'memory')
    if not 256 * 2**20 <= mb <= memtotal // 2: raise CachyError(f'manifest: memory must be 256M..{memtotal // 2 // 2**20}M (half of host RAM)')
    out['storage'] = m.get('storage', '2G'); sb = size_bytes(out['storage'], 'storage')
    if not 64 * 2**20 <= sb <= 64 * 2**30: raise CachyError('manifest: storage must be 64M..64G')
    out['os_overlay'] = m.get('os_overlay', '1024M'); ob = size_bytes(out['os_overlay'], 'os_overlay')
    if not 64 * 2**20 <= ob <= 4 * 2**30: raise CachyError('manifest: os_overlay must be 64M..4G')
    out['model'] = m.get('model', False)
    if not isinstance(out['model'], bool): raise CachyError('manifest: model must be true or false')
    out['tool_profile'] = m.get('tool_profile', 'pi')
    if out['tool_profile'] not in TOOL_PROFILE_MODES: raise CachyError('manifest: tool_profile must be "pi", "scout" or "tor-window"')
    if out['model'] and out['tool_profile'] == 'pi' and not any(d.startswith('pi-') for d in out['disks']): raise CachyError('manifest: model = true needs a pi-* disk')
    out['network'] = m.get('network', 'none')
    if out['network'] not in NETWORK_MODES: raise CachyError('manifest: network must be "none", "internet" (Cloudflare WARP) or "tor"')
    out['serve'] = m.get('serve', 0)       # one guest port the host (and listed sessions) may reach, e.g. SearXNG 8888
    if not isinstance(out['serve'], int) or isinstance(out['serve'], bool) or not (out['serve'] == 0 or 1024 <= out['serve'] <= 65535):
        raise CachyError('manifest: serve must be a port 1024..65535')
    out['services'] = m.get('services', [])  # other sessions whose served port this session reaches as http://<name>.cachy/
    if not isinstance(out['services'], list) or len(out['services']) > 4 or not all(isinstance(x, str) and NAME_RE.fullmatch(x) for x in out['services']):
        raise CachyError('manifest: services must be a list of up to 4 session names')
    if out['services'] and out['network'] == 'none': raise CachyError('manifest: services need network = "internet" or "tor"')
    imp = m.get('import', {})
    if not isinstance(imp, dict) or set(imp) - {'files', 'to'}: raise CachyError('manifest: [import] takes files and to')
    out['import_files'] = imp.get('files', [])
    if not isinstance(out['import_files'], list) or not all(isinstance(x, str) for x in out['import_files']): raise CachyError('manifest: import.files must be a list of paths')
    out['import_to'] = imp.get('to', '/workspace/import')
    if not isinstance(out['import_to'], str) or not re.fullmatch(r'/workspace(/[A-Za-z0-9._+@-]+)*', out['import_to']) or '/..' in out['import_to']:
        raise CachyError('manifest: import.to must be a path under /workspace')
    env = m.get('env', {})
    if not isinstance(env, dict) or len(env) > 64 or not all(isinstance(k, str) and re.fullmatch(r'[A-Z_][A-Z0-9_]{0,63}', k) and isinstance(v, str) and len(v) <= 4096 for k, v in env.items()):
        raise CachyError('manifest: env must be a table of UPPER_CASE = "string"')
    if set(env) & {'PATH', 'HOME', 'LD_PRELOAD', 'LD_LIBRARY_PATH'}: raise CachyError('manifest: env may not set PATH, HOME or LD_*')
    if any(k.lower() in PROXY_VARS for k in env): raise CachyError('manifest: env may not set proxy variables (the network mode sets them)')
    out['env'] = env
    setup = m.get('setup', [])
    if not isinstance(setup, list) or len(setup) > 64 or not all(isinstance(x, str) and len(x) <= 4096 for x in setup): raise CachyError('manifest: setup must be a list of shell commands')
    out['setup'] = setup
    if out['tool_profile'] == SEALED_PROFILE and (out['network'] != 'tor' or out['model'] or out['disks'] or out['services'] or out['import_files']):
        raise CachyError('manifest: tool_profile "tor-window" needs network = "tor" and allows no model, disks, services or imports')
    return out
