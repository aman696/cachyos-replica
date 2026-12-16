import importlib
def run():
    b = importlib.import_module('bz2'); return len(b.compress(b'z' * 1000))
