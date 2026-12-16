"""Independent host reference for the fixture's outputs (never runs project code)."""
def fnv1a32(b, h=2166136261):
    for x in b: h = ((h ^ x) * 16777619) & 0xffffffff
    return h
def tally(data): return f'{data.count(b"\n")} {len(data.split())} {len(data)} {fnv1a32(data):08x}'
def unique(data): return str(len({w[:256] for w in data.split()}))
