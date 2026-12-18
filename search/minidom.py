"""Tiny HTML tree for engine plug-ins and page extraction (stdlib only; runs in the scout VM and in host tests).
Never executes anything: scripts, styles and comments are kept out of text. Tolerates broken HTML."""
from html.parser import HTMLParser

VOID = {'area', 'base', 'br', 'col', 'embed', 'hr', 'img', 'input', 'link', 'meta', 'source', 'track', 'wbr'}
SKIP_TEXT = {'script', 'style', 'noscript', 'template', 'svg', 'head'}
BLOCK = {'p', 'div', 'li', 'ul', 'ol', 'br', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'tr', 'table', 'section', 'article', 'header',
         'footer', 'blockquote', 'pre', 'dd', 'dt', 'hr', 'main', 'aside', 'nav', 'form', 'cite'}
MAX_NODES = 200_000


class Node:
    __slots__ = ('tag', 'attrs', 'children', 'parent')
    def __init__(self, tag, attrs=None, parent=None):
        self.tag, self.attrs, self.children, self.parent = tag, dict(attrs or {}), [], parent

    def get(self, k, default=''):
        v = self.attrs.get(k); return default if v is None else v

    def classes(self): return set(self.get('class').split())

    def iter(self):
        stack = [self]
        while stack:
            n = stack.pop()
            if isinstance(n, Node):
                yield n
                stack.extend(reversed(n.children))

    def find_all(self, tag=None, cls=None, **attrs):
        out = []
        for n in self.iter():
            if n is self: continue
            if tag and n.tag != tag: continue
            if cls and cls not in n.classes(): continue
            if any(n.get(k) != v for k, v in attrs.items()): continue
            out.append(n)
        return out

    def find(self, tag=None, cls=None, **attrs):
        r = self.find_all(tag, cls, **attrs); return r[0] if r else None

    def text(self, sep=' '):
        parts = []
        def walk(n):
            for c in n.children:
                if isinstance(c, str): parts.append(c)
                elif c.tag not in SKIP_TEXT:
                    if c.tag in BLOCK: parts.append('\n')
                    walk(c)
                    if c.tag in BLOCK: parts.append('\n')
        walk(self)
        lines = [' '.join(l.split()) for l in ''.join(parts).split('\n')]
        return '\n'.join(l for l in lines if l) if sep == '\n' else ' '.join(' '.join(lines).split())


class _Builder(HTMLParser):
    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.root = Node('#root'); self.cur = self.root; self.count = 0

    def handle_starttag(self, tag, attrs):
        self.count += 1
        if self.count > MAX_NODES: return
        n = Node(tag, attrs, self.cur); self.cur.children.append(n)
        if tag not in VOID: self.cur = n

    def handle_startendtag(self, tag, attrs):
        self.count += 1
        if self.count <= MAX_NODES: self.cur.children.append(Node(tag, attrs, self.cur))

    def handle_endtag(self, tag):
        n = self.cur
        while n is not self.root and n.tag != tag: n = n.parent
        if n is not self.root: self.cur = n.parent

    def handle_data(self, data):
        if self.count <= MAX_NODES: self.cur.children.append(data)


def parse(html):
    b = _Builder()
    try: b.feed(html); b.close()
    except Exception: pass                      # broken HTML: keep what was parsed
    return b.root
