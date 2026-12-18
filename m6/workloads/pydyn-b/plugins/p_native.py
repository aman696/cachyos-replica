import ctypes
def run():
    # load by soname, as a real plugin would: a missing library fails with a recognisable OSError
    for so in ('libxml2.so.16', 'libcurl.so.4'): ctypes.CDLL(so)
    return 'libxml2,libcurl'
