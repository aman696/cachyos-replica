import importlib
def run():
    s = importlib.import_module('sqlite3'); c = s.connect(':memory:'); return c.execute('select 6*7').fetchone()[0]
