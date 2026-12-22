"""Untrusted text from feeds: cleaning it, showing it as plain Markdown, and checking addresses. Also the messages to the user."""
import html.parser, ipaddress, re, sys, unicodedata, urllib.parse

class Problem(Exception):
    """A message for the user."""


def say(text):
    print(f'kestrel-watch: {clean(text, 1000)}', file=sys.stderr, flush=True)


def clean(s, cap):
    """One line without control, formatting and other invisible characters."""
    s = ''.join(' ' if c.isspace() else '' if unicodedata.category(c)[0] == 'C' else c for c in str(s))
    s = ' '.join(s.split())
    return s if len(s) <= cap else s[:cap - 1].rstrip() + '…'


class _Text(html.parser.HTMLParser):
    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.out, self.skip = [], 0

    def handle_starttag(self, tag, attrs):
        self.skip += tag in ('script', 'style')
        self.out.append(' ')

    def handle_endtag(self, tag):
        if tag in ('script', 'style') and self.skip:
            self.skip -= 1
        self.out.append(' ')

    def handle_data(self, data):
        if not self.skip:
            self.out.append(data)


def strip_html(s, cap):
    p = _Text()
    try:
        p.feed(str(s)[:20_000])
        p.close()
    except (ValueError, AssertionError):
        return ''
    return clean(''.join(p.out), cap)


def md(s):
    """Markdown shows this text as it is: no links, images, HTML or formatting."""
    s = re.sub(r'(?i)\b[a-z][a-z0-9+.-]*://\S*', '(link)', s)
    s = re.sub(r'(?i)\bwww\.', r'www\\.', s.replace('\\', '\\\\'))
    return re.sub(r'([`*_\[\]<>!#|~&@$])', r'\\\1', s)


def check_url(url):
    """The address with odd characters percent-encoded. http(s) and public hosts only, like url_allowed in tui/src/web/address.rs."""
    url = str(url).strip()
    if len(url) > 2000 or '\\' in url or any(unicodedata.category(c)[0] == 'C' for c in url):
        raise Problem('malformed address')
    try:
        u = urllib.parse.urlsplit(url)
        host = (u.hostname or '').rstrip('.')
        _ = u.port
    except ValueError:
        raise Problem('malformed address') from None
    if u.scheme not in ('http', 'https'):
        raise Problem('only http and https addresses are allowed')
    if '@' in u.netloc or not u.netloc.isascii() or not host:
        raise Problem('malformed address')
    try:
        ip = ipaddress.ip_address(host)
    except ValueError:
        ip = None
    if ip:
        if not ip.is_global or ip.is_multicast or getattr(ip, 'ipv4_mapped', None):
            raise Problem(f'{host} is not a public address')
    else:
        last = host.rsplit('.', 1)[-1]
        if last in ('localhost', 'local', 'lan', 'internal', 'home', 'cachy', 'onion', 'arpa'):
            raise Problem(f'{host} is a local or onion host')
        # curl also reads 127.1 and 0x7f.0.0.1 as addresses
        if not re.fullmatch(r'[a-z0-9_-]+(\.[a-z0-9_-]+)+', host) or re.fullmatch(r'\d+|0x[0-9a-f]*', last):
            raise Problem(f'{host} is not a public host name')
    quote = lambda s: urllib.parse.quote(s, safe="%/:?#[]@!$&'()*+,;=~-._")
    return urllib.parse.urlunsplit((u.scheme, u.netloc, quote(u.path), quote(u.query), quote(u.fragment)))
