import importlib
def run():
    d = importlib.import_module('decimal'); return str(d.Decimal(1) / d.Decimal(7))[:8]
