import importlib
def run():
    z = importlib.import_module('zlib'); return len(z.compress(b'x' * 1000))
