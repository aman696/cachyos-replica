import ctypes, subprocess, zlib
lib = ctypes.CDLL('./libfast.so'); lib.tri.restype = ctypes.c_long
assert lib.tri(100) == 5050
out = subprocess.run(['./crc', 'cachy'], capture_output=True, text=True, check=True).stdout.split()
assert int(out[0]) == zlib.crc32(b'cachy'), out
print('PYC OK', lib.tri(100), out[0])
