"""The model relay with a gate: nothing is forwarded unless the engine on the backend port passes verification."""
import json
from pathlib import Path

from .files import _load
from .settings import HERE

def make_gated_relay():
    R = _load('relay', HERE / 'relay' / 'relay.py'); G = _load('engine_gate', HERE / 'relay' / 'engine_gate.py')
    mock_path = str(HERE / 'mockserver.py')
    class GatedRelay(R.HostRelay):
        """Every forwarded request first re-checks the engine on the backend port: a Strata server with --offline and no MCP,
        or this repo's scripted mock server. Anything else gets 503 and nothing is forwarded."""
        def __init__(self, sock, port, log, logf, tool_profile='coding'):
            super().__init__(sock, port, log, tool_profile=tool_profile); self.logf = logf
        def gate(self):
            pid = G.listener_pid(self.backend_port)
            if pid is not None:
                try:
                    c = [a.decode() for a in Path(f'/proc/{pid}/cmdline').read_bytes().split(b'\0') if a]
                    if c[1:4] == ['-I', '-B', mock_path]: return True, 'test mock server'
                except (OSError, IndexError): pass
            ok, d = G.verify_port(self.backend_port, pid=pid)
            return ok, '; '.join(d.get('problems', [])) or 'verified offline Strata engine'
        def _serve(self, f, raw, rid=None):
            ok, why = self.gate()
            if not ok:
                self.logf('relay gate refused:', why); self.log.append({'status': 503, 'denied': 'engine gate: ' + why})
                self._reply(f, 503, 'application/json', json.dumps({'error': {'message': 'relay: model engine failed verification: ' + why}}).encode(), rid=rid); return
            super()._serve(f, raw, rid=rid)
    return GatedRelay
