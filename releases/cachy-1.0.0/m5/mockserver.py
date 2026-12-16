"""Scripted mock model server for tests (no tools of its own, loopback only). Usage: mockserver.py PORT"""
import importlib.util, sys, time
from pathlib import Path
s = importlib.util.spec_from_file_location('relay', Path(__file__).resolve().parent.parent / 'm4' / 'relay.py'); R = importlib.util.module_from_spec(s); s.loader.exec_module(R)
mock = R.Mock(); srv = R.serve_mock(mock, int(sys.argv[1]))
print('MOCK_READY', srv.server_address[1], flush=True)
said = 0
while True:
    time.sleep(0.5)
    if len(mock.errors) > said: print('MOCK_ERRORS', mock.errors[said:], flush=True); said = len(mock.errors)
