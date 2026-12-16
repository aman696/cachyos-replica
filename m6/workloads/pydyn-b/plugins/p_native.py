import ctypes, glob
def run():
    out = []
    for pat in ('/usr/lib/libxml2.so.[0-9]*', '/usr/lib/libcurl.so.[0-9]*'):
        lib = ctypes.CDLL(sorted(glob.glob(pat))[0]); out.append(pat.split('/')[-1].split('.')[0])
    return ','.join(out)
