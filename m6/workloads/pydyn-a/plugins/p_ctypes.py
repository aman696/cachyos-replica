import importlib
def run():
    c = importlib.import_module('ctypes'); return c.sizeof(c.c_long)
