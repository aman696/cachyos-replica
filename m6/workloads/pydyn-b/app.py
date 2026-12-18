import importlib, sys
lines = []
for name in open(sys.argv[1]).read().split():
    mod = importlib.import_module('plugins.' + name)
    lines.append(f'{name} {mod.run()}')
    print(lines[-1])
open('result.txt', 'w').write('\n'.join(lines) + '\n')
