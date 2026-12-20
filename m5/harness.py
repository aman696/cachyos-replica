"""Minimal deterministic host harness orchestrator (CaMeL privilege-separated state machine).

Enforces the phase contract across cachyos-replica + deepscout:
  init -> researching (quarantined scout VM) -> awaiting_approval (gate.py) -> approved (human ONLY)
       -> building (privileged offline builder VM, network=none) -> verified | stalled

Never skips human approval between untrusted research output and offline code execution.
"""
import hashlib, json, time
from pathlib import Path

STATES = ('init', 'researching', 'awaiting_approval', 'approved', 'building', 'verified', 'stalled')


class HarnessError(Exception):
    pass


class TaskLedger:
    """Persistent external state ledger stored on the host Linux disk (never inside untrusted guest)."""

    def __init__(self, path):
        self.path = Path(path)
        self.data = json.loads(self.path.read_text('utf-8')) if self.path.is_file() else None

    def init(self, name, goal, subquestions=None):
        if not name or not goal:
            raise HarnessError('name and goal are required')
        now = time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime())
        self.data = {
            'version': 1,
            'name': str(name),
            'goal': str(goal),
            'state': 'init',
            'subquestions': [{'q': str(q), 'status': 'open'} for q in (subquestions or [])],
            'gate_ok': False,
            'clean_sha256': {},
            'approved_by': None,
            'approved_at': None,
            'builder_network': 'none',
            'history': [{'state': 'init', 't': now, 'note': 'created'}],
        }
        self._save()
        return self.data

    def _save(self):
        self.path.parent.mkdir(parents=True, exist_ok=True)
        tmp = self.path.with_name(self.path.name + '.tmp')
        tmp.write_text(json.dumps(self.data, indent=2, ensure_ascii=False), 'utf-8')
        tmp.replace(self.path)

    def _transition(self, new_state, note=''):
        if new_state not in STATES:
            raise HarnessError(f'unknown state: {new_state}')
        now = time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime())
        self.data['state'] = new_state
        self.data['history'].append({'state': new_state, 't': now, 'note': str(note)[:200]})
        self._save()

    def start_research(self, network='tor'):
        if network not in ('tor', 'internet'):
            raise HarnessError(f'invalid scout network mode: {network}')
        if self.data['state'] not in ('init', 'stalled'):
            raise HarnessError(f'cannot start research from state {self.data["state"]}')
        self.data['scout_network'] = network
        self._transition('researching', f'scout network={network}')

    def record_gate(self, gate_res):
        if self.data['state'] != 'researching':
            raise HarnessError(f'cannot record gate from state {self.data["state"]}')
        self.data['gate_ok'] = bool(gate_res.get('ok'))
        self.data['clean_sha256'] = dict(gate_res.get('clean_sha256') or {})
        self.data['notes_count'] = int(gate_res.get('notes') or 0)
        self.data['refused_notes'] = int(gate_res.get('refused_notes') or 0)
        self._transition('awaiting_approval', f'gate ok={self.data["gate_ok"]} notes={self.data["notes_count"]}')

    def approve(self, approved_by, clean_dir):
        """Explicit human approval only; verifies gate_ok and SHA-256 of clean dossier files before allowing build."""
        if not approved_by or str(approved_by).strip().lower() in ('agent', 'model', 'auto', 'qwen', 'scout'):
            raise HarnessError('approval requires a human reviewer, never the agent or model')
        if self.data['state'] != 'awaiting_approval':
            raise HarnessError(f'cannot approve from state {self.data["state"]}')
        if not self.data.get('gate_ok'):
            raise HarnessError('cannot approve a failed gate run (gate_ok=False)')
        cdir = Path(clean_dir).resolve()
        want = self.data.get('clean_sha256') or {}
        if not want:
            raise HarnessError('missing clean_sha256 record from gate')
        import os as _os
        for fname, hwant in want.items():
            if not fname or fname.startswith('/') or '/' in fname or '\\' in fname or fname in ('.', '..'):
                raise HarnessError(f'unsafe filename in clean_sha256: {fname}')
            p = cdir / fname
            if p.is_symlink() or not p.is_file():
                raise HarnessError(f'missing or symlinked clean file: {fname}')
            fd = _os.open(p, _os.O_RDONLY | _os.O_NOFOLLOW)
            with _os.fdopen(fd, 'rb') as f:
                hgot = hashlib.sha256(f.read()).hexdigest()
            if hgot != hwant:
                raise HarnessError(f'clean file tampered after gate: {fname}')
        self.data['approved_by'] = str(approved_by).strip()
        self.data['approved_at'] = time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime())
        self._transition('approved', f'approved by {self.data["approved_by"]}')

    def start_build(self, network='none'):
        if network != 'none':
            raise HarnessError('CaMeL invariant violated: builder VM must run with network="none"')
        if self.data['state'] != 'approved':
            raise HarnessError(f'cannot start offline build without approval (state={self.data["state"]})')
        self.data['builder_network'] = 'none'
        self._transition('building', 'offline builder started')

    def finish(self, verified, note=''):
        if self.data['state'] != 'building':
            raise HarnessError(f'cannot finish from state {self.data["state"]}')
        self._transition('verified' if verified else 'stalled', note)

    def render_status(self):
        d = self.data
        lines = [f'[{d["name"]}] state={d["state"]} notes={d.get("notes_count", 0)} gate_ok={d["gate_ok"]} builder_net={d["builder_network"]}']
        for sq in d.get('subquestions', [])[:6]:
            mark = {'answered': '[x]', 'partial': '[~]', 'open': '[ ]'}.get(sq['status'], '[ ]')
            lines.append(f'  {mark} {sq["q"][:100]}')
        return '\n'.join(lines)
