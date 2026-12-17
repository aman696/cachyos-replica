import ctypes, subprocess, zlib
lib = ctypes.CDLL('./libfast.so'); lib.tri.restype = ctypes.c_long
assert lib.tri(100) == 5050
out = subprocess.run(['./crc', 'cachy'], capture_output=True, text=True, check=True).stdout.split()
assert int(out[0]) == zlib.crc32(b'cachy'), out
open('result.txt', 'w').write(f'tri {lib.tri(100)}\ncrc {out[0]}\nsqrt {out[1]}\n')
print('PYC OK', lib.tri(100), out[0])
