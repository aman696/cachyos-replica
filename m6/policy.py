"""M6.4: Configuration policy, declarative /etc generation, sanitizers, and secret scanner.

Default is generate, don't copy. Every /etc path maps to one of:
  generated | verified_default | sanitized | modified_no_rule | never
The secret scanner REJECTS (never silently redacts) and NEVER logs raw file contents.
"""
import math, re

GENERATED_FILES = {
    'etc/passwd', 'etc/group', 'etc/shadow', 'etc/gshadow',
    'etc/hostname', 'etc/hosts', 'etc/machine-id', 'etc/fstab',
    'etc/resolv.conf', 'etc/subuid', 'etc/subgid', 'etc/locale.conf',
}
NEVER_EXACT = {
    'etc/sudoers', 'etc/crontab', 'etc/anacrontab', 'etc/ssh/sshd_config',
    'etc/shadow-', 'etc/gshadow-', 'etc/passwd-', 'etc/group-',
}
NEVER_PREFIXES = (
    'etc/pacman.d/', 'etc/ufw/', 'etc/greetd/', 'etc/NetworkManager/',
    'etc/ssh/ssh_host_', 'etc/sudoers.d/', 'etc/cron.', 'etc/systemd/system/',
    'etc/systemd/user/', 'etc/ssl/private/', 'etc/pki/', 'etc/wireguard/',
)
SANITIZED_EXACT = {'etc/pacman.conf', 'etc/makepkg.conf'}
SANITIZED_PREFIXES = ('etc/ld.so.conf.d/', 'etc/profile.d/')

PRIVATE_KEY_RE = re.compile(r'-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----')
TOKEN_RES = [
    ('github_token', re.compile(r'\bgh[pousr]_[A-Za-z0-9]{20,}\b')),
    ('openai_token', re.compile(r'\bsk-(?:proj-)?[A-Za-z0-9_-]{20,}\b')),
    ('anthropic_token', re.compile(r'\bsk-ant-[A-Za-z0-9_-]{20,}\b')),
    ('aws_access_key', re.compile(r'\bAKIA[0-9A-Z]{16}\b')),
    ('google_api_key', re.compile(r'\bAIza[0-9A-Za-z_-]{35}\b')),
    ('slack_token', re.compile(r'\bxox[abprs]-[A-Za-z0-9-]{10,}\b')),
]
SECRET_ASSIGN_RE = re.compile(r'(?i)(?:key|token|secret|password|passwd)\s*[:=]\s*["\']?([A-Za-z0-9+/=_-]{32,})')
EMAIL_RE = re.compile(r'\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b')
LAN_IP_RE = re.compile(r'\b(?:10\.\d{1,3}\.\d{1,3}\.\d{1,3}|192\.168\.\d{1,3}\.\d{1,3}|172\.(?:1[6-9]|2\d|3[01])\.\d{1,3}\.\d{1,3})\b')


def _entropy(s):
    if not s:
        return 0.0
    counts = {}
    for ch in s:
        counts[ch] = counts.get(ch, 0) + 1
    n = len(s)
    return -sum((c / n) * math.log2(c / n) for c in counts.values())


def norm_etc(path):
    p = str(path).lstrip('/')
    return p


def classify_etc(path, backup_state='none', is_root_only=False, is_owned=True):
    """Classify an /etc path into one of the five M6.4 policy classes."""
    p = norm_etc(path)
    if p in GENERATED_FILES:
        return 'generated'
    if not is_owned or is_root_only:
        return 'never'
    if p in NEVER_EXACT or any(p.startswith(px) for px in NEVER_PREFIXES):
        return 'never'
    if p in SANITIZED_EXACT or any(p.startswith(px) for px in SANITIZED_PREFIXES):
        return 'sanitized'
    if backup_state == 'modified':
        return 'modified_no_rule'
    if backup_state in ('unchanged', 'none'):
        return 'verified_default'
    return 'modified_no_rule'


def scan_text(text, host_username=None, host_hostname=None, host_ips=None):
    """Scan sanitized or user-added config text for secrets/host identity.
    Returns a list of rule names that fired (empty list = clean). Never includes file contents."""
    hits = []
    if PRIVATE_KEY_RE.search(text):
        hits.append('private_key')
    for rule, rx in TOKEN_RES:
        if rx.search(text):
            hits.append(rule)
    for m in SECRET_ASSIGN_RE.finditer(text):
        if _entropy(m.group(1)) >= 3.2:
            hits.append('high_entropy_secret')
            break
    if EMAIL_RE.search(text):
        hits.append('email')
    if host_username and len(host_username) >= 2 and re.search(r'\b' + re.escape(host_username) + r'\b', text, re.I):
        hits.append('host_username')
    if host_hostname and len(host_hostname) >= 2 and re.search(r'\b' + re.escape(host_hostname) + r'\b', text, re.I):
        hits.append('host_hostname')
    if LAN_IP_RE.search(text):
        hits.append('lan_ip')
    for ip in (host_ips or ()):
        if ip and ip in text:
            hits.append('host_ip')
            break
    return sorted(set(hits))


def generate_etc(hostname='cachy-guest', sysusers=(), locale='C.UTF-8'):
    """Return fresh declarative identity/machine files (root + optional system users only)."""
    passwd = ['root:x:0:0:root:/root:/bin/bash']
    group = ['root:x:0:']
    shadow = ['root:!:19000:0:99999:7:::']
    gshadow = ['root:!::']
    for name, uid, gid, home, shell in sysusers:
        passwd.append(f'{name}:x:{uid}:{gid}::{home}:{shell}')
        group.append(f'{name}:x:{gid}:')
        shadow.append(f'{name}:!:19000:0:99999:7:::')
        gshadow.append(f'{name}:!::')
    return {
        'etc/passwd': '\n'.join(passwd) + '\n',
        'etc/group': '\n'.join(group) + '\n',
        'etc/shadow': '\n'.join(shadow) + '\n',
        'etc/gshadow': '\n'.join(gshadow) + '\n',
        'etc/hostname': f'{hostname}\n',
        'etc/hosts': f'127.0.0.1 localhost {hostname}\n::1 localhost {hostname}\n',
        'etc/machine-id': '0' * 32 + '\n',
        'etc/fstab': 'proc /proc proc defaults 0 0\nsysfs /sys sysfs defaults 0 0\n',
        'etc/resolv.conf': '# offline guest: no DNS\n',
        'etc/subuid': '',
        'etc/subgid': '',
        'etc/locale.conf': f'LANG={locale}\n',
    }


def sanitize_file(path, content):
    """Apply per-file sanitizer rules for SANITIZED_* allowlisted configs."""
    p = norm_etc(path)
    if p == 'etc/pacman.conf':
        return (
            '[options]\n'
            'HoldPkg = pacman glibc\n'
            'Architecture = auto\n'
            'SigLevel = Required DatabaseOptional\n'
            '[local]\n'
            'Server = file:///var/cache/pacman/pkg\n'
        )
    if p == 'etc/makepkg.conf':
        keep_keys = ('CFLAGS', 'CXXFLAGS', 'LDFLAGS', 'MAKEFLAGS', 'BUILDENV', 'OPTIONS')
        out = []
        skip_cont = False
        for line in content.splitlines():
            s = line.strip()
            if skip_cont:
                if s.endswith('\\') or ('(' in line and ')' not in line):
                    continue
                skip_cont = False
                continue
            if any(s.startswith(k + '=') for k in keep_keys):
                # Reject shell metacharacters/command substitution and multiline arrays.
                if any(tok in line for tok in (';', '$(', '`', '&&', '||', '|', '>', '<')):
                    continue
                if s.endswith('\\') or ('(' in s and ')' not in s):
                    skip_cont = True
                    continue
                out.append(line)
        return '\n'.join(out) + ('\n' if out else '')
    return content


def apply_policy(entries, host_username=None, host_hostname=None, host_ips=None):
    """Apply M6.4 policy to a list of config entry dicts:
    {path, backup_state='none', is_root_only=False, is_owned=True, content=''}
    Returns report dict with classified counts, generated files, accepted, omitted, and rejected (rule names only)."""
    classified = {}
    accepted = {}
    omitted = {}
    rejected = {}
    for e in entries:
        p = norm_etc(e['path'])
        cls = classify_etc(p, e.get('backup_state', 'none'), e.get('is_root_only', False), e.get('is_owned', True))
        classified[p] = cls
        if cls == 'generated':
            continue
        if cls in ('never', 'modified_no_rule'):
            omitted[p] = cls
            continue
        content = e.get('content', '')
        if cls == 'sanitized':
            content = sanitize_file(p, content)
            hits = scan_text(content, host_username=host_username, host_hostname=host_hostname, host_ips=host_ips)
            if hits:
                rejected[p] = hits
                continue
        accepted[p] = content
    return {
        'classified': classified,
        'generated': generate_etc(),
        'accepted': accepted,
        'omitted': omitted,
        'rejected': rejected,
    }
