"""Fetches a feed with curl, through WARP only. Every address, also of a redirect, is checked first."""
import os, socket, subprocess, tempfile
from pathlib import Path

from .untrusted import Problem, check_url, clean

CURL = 'curl'
WARP = ('127.0.0.1', 40000)
FEED_CAP = 5_000_000      # bytes of one feed


def port_up(addr):
    try:
        with socket.create_connection(addr, timeout=1):
            return True
    except OSError:
        return False


def fetch(url):
    """(body, final address). Redirects are followed here, not by curl, so that every address is checked."""
    env = {k: v for k, v in os.environ.items() if k in ('PATH', 'HOME', 'LANG')}  # no proxy settings from outside
    with tempfile.TemporaryDirectory(prefix='kestrel-watch-') as d:
        out = Path(d) / 'body'
        for _ in range(6):
            url = check_url(url)
            out.unlink(missing_ok=True)
            cmd = [CURL, '-q', '-sS', '--globoff', '--proto', '=http,https', '--proto-redir', '=http,https', '--noproxy', '',
                   '--proxy', f'socks5h://{WARP[0]}:{WARP[1]}', '--connect-timeout', '15', '--max-time', '40', '--max-filesize', str(FEED_CAP),
                   '-A', 'feed-reader/1.0', '-H', 'Accept: application/atom+xml, application/rss+xml, application/xml;q=0.9, */*;q=0.5',
                   '-o', str(out), '-w', '%{http_code}\t%{redirect_url}', '--', url]
            try:
                r = subprocess.run(cmd, stdin=subprocess.DEVNULL, capture_output=True, timeout=60, env=env)
            except subprocess.TimeoutExpired:
                raise Problem('took too long') from None
            except OSError as e:
                raise Problem(f'cannot run curl: {e.strerror}') from None
            if r.returncode:
                raise Problem('fetch failed: ' + clean(r.stderr.decode('utf-8', 'replace'), 160))
            code, _, to = r.stdout.decode('utf-8', 'replace').partition('\t')
            if code.startswith('3') and to:
                url = to
                continue
            if code != '200':
                raise Problem(f'HTTP {clean(code, 10)}')
            if not out.exists():
                raise Problem('empty reply')
            with out.open('rb') as f:
                body = f.read(FEED_CAP + 1)
            if len(body) > FEED_CAP:
                raise Problem('the feed is too large')
            return body, url
    raise Problem('too many redirects')
