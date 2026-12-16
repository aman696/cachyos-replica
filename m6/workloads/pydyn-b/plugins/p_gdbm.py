import importlib, tempfile, os
def run():
    g = importlib.import_module('dbm.gnu'); p = os.path.join(tempfile.mkdtemp(), 'db')
    with g.open(p, 'c') as d: d[b'k'] = b'v'; return 'ok'
