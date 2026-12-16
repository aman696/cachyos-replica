import importlib, sys
for name in open(sys.argv[1]).read().split():
    mod = importlib.import_module('plugins.' + name)
    print(name, mod.run())
