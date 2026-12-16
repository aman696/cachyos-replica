import importlib
def run():
    l = importlib.import_module('lzma'); return len(l.compress(b'y' * 1000))
