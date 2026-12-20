#!/usr/bin/env python3
"""Lightweight stdlib curses TUI for cachy-ask (~25 MiB RSS, zero external dependencies).

Layout:
  - Top bar:    title, model mode, sticky route/profile, turn count
  - Main pane:  scrollable word-wrapped chat + compact gate/status blocks (PgUp/PgDn or Up/Down)
  - Status bar: live stage + elapsed timer while routing/searching/gating, or keybind hint
  - Input line: editable prompt with slash commands (/help /mode /profile /status /clear /quit)

Runs handle_prompt() on a single background worker thread so the UI stays responsive.
Approval prompts (only on gate PROBLEMS or before creating a builder-* VM) are handled inside the TUI.
"""
import curses, queue, re, textwrap, threading, time
from pathlib import Path

MAX_ENTRIES = 200
MAX_WRAPPED_LINES = 2000


def _mem_available_mb():
    try:
        m = re.search(r'MemAvailable:\s+(\d+)\s+kB', Path('/proc/meminfo').read_text())
        return int(m.group(1)) // 1024 if m else 0
    except OSError:
        return 0


def wrap_entries(entries, width):
    """Word-wrap [(role, text), ...] to terminal width. Returns [(style, line), ...]."""
    w = max(20, int(width) - 2)
    out = []
    for role, text in entries:
        if role == 'user':
            hdr = 'You ›'
            out.append(('user_hdr', hdr))
            for para in str(text).splitlines() or ['']:
                for ln in (textwrap.wrap(para, w) or ['']):
                    out.append(('user', '  ' + ln))
        elif role == 'assistant':
            out.append(('asst_hdr', 'Qwen ›'))
            for para in str(text).splitlines() or ['']:
                for ln in (textwrap.wrap(para, w) or ['']):
                    st = 'warn' if ('[verifier-flag' in ln or 'PROBLEMS' in ln) else 'asst'
                    out.append((st, '  ' + ln))
        elif role == 'meta':
            for para in str(text).splitlines() or ['']:
                for ln in (textwrap.wrap(para, w) or ['']):
                    st = 'warn' if ('PROBLEMS' in ln or 'flagged:' in ln and 'flagged: 0' not in ln) else 'meta'
                    out.append((st, '  ' + ln))
        elif role == 'error':
            for para in str(text).splitlines() or ['']:
                for ln in (textwrap.wrap(para, w) or ['']):
                    out.append(('error', '  ! ' + ln))
        out.append(('sep', ''))
    if len(out) > MAX_WRAPPED_LINES:
        out = out[-MAX_WRAPPED_LINES:]
    return out


def parse_slash(line):
    """Parse /cmd [arg]. Returns (cmd, arg) or (None, '')."""
    s = (line or '').strip()
    if not s.startswith('/'):
        return None, ''
    parts = s[1:].split(None, 1)
    if not parts:
        return 'help', ''
    return parts[0].lower(), (parts[1].strip() if len(parts) > 1 else '')


def clamp_scroll(scroll, total_lines, view_height):
    max_scroll = max(0, total_lines - max(1, view_height))
    return max(0, min(int(scroll), max_scroll))


def _init_colors():
    styles = {k: curses.A_NORMAL for k in ('bar', 'user_hdr', 'user', 'asst_hdr', 'asst', 'meta', 'warn', 'error', 'sep', 'status', 'input', 'prompt')}
    if not curses.has_colors():
        styles['bar'] = curses.A_REVERSE
        styles['status'] = curses.A_REVERSE
        styles['user_hdr'] = curses.A_BOLD
        styles['asst_hdr'] = curses.A_BOLD
        return styles
    curses.start_color()
    try:
        curses.use_default_colors()
        bg = -1
    except curses.error:
        bg = curses.COLOR_BLACK
    curses.init_pair(1, curses.COLOR_BLACK, curses.COLOR_CYAN)     # header bar
    curses.init_pair(2, curses.COLOR_CYAN, bg)                     # user header
    curses.init_pair(3, curses.COLOR_GREEN, bg)                    # assistant header
    curses.init_pair(4, curses.COLOR_YELLOW, bg)                   # warnings / flags
    curses.init_pair(5, curses.COLOR_RED, bg)                      # errors
    curses.init_pair(6, curses.COLOR_WHITE, curses.COLOR_BLUE)     # status bar
    curses.init_pair(7, curses.COLOR_MAGENTA, bg)                  # meta / gate summary
    styles['bar'] = curses.color_pair(1) | curses.A_BOLD
    styles['user_hdr'] = curses.color_pair(2) | curses.A_BOLD
    styles['user'] = curses.A_NORMAL
    styles['asst_hdr'] = curses.color_pair(3) | curses.A_BOLD
    styles['asst'] = curses.A_NORMAL
    styles['meta'] = curses.color_pair(7)
    styles['warn'] = curses.color_pair(4) | curses.A_BOLD
    styles['error'] = curses.color_pair(5) | curses.A_BOLD
    styles['sep'] = curses.A_NORMAL
    styles['status'] = curses.color_pair(6)
    styles['input'] = curses.A_NORMAL
    styles['prompt'] = curses.color_pair(2) | curses.A_BOLD
    return styles


class _StatusWriter:
    """Thread-safe stderr interceptor forwarding compact lines to the TUI event queue."""

    def __init__(self, ev_q):
        self.ev_q = ev_q
        self._buf = ''

    def write(self, s):
        self._buf += str(s)
        while '\n' in self._buf:
            line, self._buf = self._buf.split('\n', 1)
            line = line.strip()
            if line:
                self.ev_q.put(('status_line', line))
        return len(s)

    def flush(self):
        pass


class AskTUI:
    """Curses application loop wrapping ask.handle_prompt()."""

    def __init__(self, handle_fn, model_label='offline', use_minicheck=True,
                 js_fallback=False, profile_override=None, force_net=None, strict_confirm=False):
        self.handle_fn = handle_fn
        self.model_label = model_label
        self.use_minicheck = use_minicheck
        self.js_fallback = js_fallback
        self.profile_override = profile_override
        self.force_net = force_net          # None/'tor'/'internet'/'none'
        self.strict_confirm = strict_confirm
        self.entries = []
        self.history = []                   # rolling LLM context turns
        self.input_hist = []
        self.last_route = 'auto'
        self.scroll = 0                     # lines scrolled UP from bottom
        self.busy = False
        self.busy_stage = ''
        self.busy_t0 = 0.0
        self.pending_confirm = None         # (summary, threading.Event, result_holder)
        self.ev_q = queue.Queue()
        self.entries.append(('meta', 'cachy-ask TUI ready. Type any task — Qwen auto-routes direct / web / dark (Tor) / code. (/help for commands)'))

    def _add(self, role, text):
        self.entries.append((role, text))
        if len(self.entries) > MAX_ENTRIES:
            self.entries = self.entries[-MAX_ENTRIES:]

    def _run_slash(self, cmd, arg):
        if cmd in ('quit', 'exit', 'q'):
            return 'quit'
        if cmd == 'help':
            self._add('meta', '\n'.join([
                'Commands:',
                '  /mode auto|direct|web|dark   sticky route override',
                '  /profile plain|short|deep    sticky search depth override',
                '  /status                      show active flags & free RAM',
                '  /clear                       clear screen and chat memory',
                '  /quit                        exit (stops Qwen if cachy-ask started it)',
                'Keys: PgUp/PgDn scroll · Up/Down history · Ctrl-C/Ctrl-D exit',
            ]))
        elif cmd == 'clear':
            self.entries.clear()
            self.history.clear()
            self.scroll = 0
            self._add('meta', 'Cleared chat display and conversation memory.')
        elif cmd == 'mode':
            m = {'auto': None, 'direct': 'none', 'web': 'internet', 'dark': 'tor'}
            if arg in m:
                self.force_net = m[arg]
                self._add('meta', f'Mode set to: {arg}')
            else:
                self._add('error', 'Usage: /mode auto|direct|web|dark')
        elif cmd == 'profile':
            if arg in ('auto', 'none', ''):
                self.profile_override = None
                self._add('meta', 'Profile set to: auto')
            elif arg in ('plain', 'short', 'deep'):
                self.profile_override = arg
                self._add('meta', f'Profile set to: {arg}')
            else:
                self._add('error', 'Usage: /profile auto|plain|short|deep')
        elif cmd == 'status':
            mode_lbl = {None: 'auto', 'none': 'direct', 'internet': 'web', 'tor': 'dark'}[self.force_net]
            self._add('meta', (
                f'model={self.model_label} | mode={mode_lbl} | profile={self.profile_override or "auto"} | '
                f'minicheck={"on" if self.use_minicheck else "off"} | js-fallback={"on" if self.js_fallback else "off"} | '
                f'strict-confirm={"on" if self.strict_confirm else "off"} | turns={len(self.history)} | '
                f'MemAvailable={_mem_available_mb()} MiB'
            ))
        else:
            self._add('error', f'Unknown command "/{cmd}". Try /help.')
        return None

    def _start_task(self, prompt):
        self.busy = True
        self.busy_stage = 'Routing prompt...'
        self.busy_t0 = time.monotonic()
        self.scroll = 0
        self._add('user', prompt)
        hist_copy = list(self.history)

        def confirm_cb(summary, gate_res):
            ev = threading.Event()
            holder = {'ok': False}
            self.ev_q.put(('confirm', (summary, ev, holder)))
            ev.wait()
            return holder['ok']

        def worker():
            import sys
            old_err = sys.stderr
            sys.stderr = _StatusWriter(self.ev_q)
            try:
                res = self.handle_fn(
                    prompt,
                    confirm_fn=confirm_cb,
                    force_net=self.force_net,
                    profile_override=self.profile_override,
                    use_minicheck=self.use_minicheck,
                    js_fallback=self.js_fallback,
                    history=hist_copy,
                    seamless_read=not self.strict_confirm,
                )
                self.ev_q.put(('done', (prompt, res)))
            except Exception as e:
                self.ev_q.put(('error', f'{type(e).__name__}: {e}'))
            finally:
                sys.stderr = old_err

        threading.Thread(target=worker, daemon=True).start()

    def _drain_events(self):
        while True:
            try:
                kind, payload = self.ev_q.get_nowait()
            except queue.Empty:
                break
            if kind == 'status_line':
                self.busy_stage = payload[:120]
                if payload.startswith('--- Gate') or payload.startswith('Notes kept:') or payload.startswith('Top sites:') or payload.startswith('Full review:') or payload.startswith('cachy-ask: routing'):
                    self._add('meta', payload)
            elif kind == 'confirm':
                summary, ev, holder = payload
                self.pending_confirm = (summary, ev, holder)
                self.busy_stage = 'Approval needed: press y to approve, n to cancel'
            elif kind == 'done':
                prompt, res = payload
                self.busy = False
                self.busy_stage = ''
                self.last_route = (res.get('decision') or {}).get('route', 'auto')
                ans = str(res.get('answer') or '')
                self._add('assistant', ans)
                self.history.append({'user': prompt, 'assistant': ans})
                if len(self.history) > 12:
                    self.history = self.history[-12:]
                self.scroll = 0
            elif kind == 'error':
                self.busy = False
                self.busy_stage = ''
                self._add('error', payload)
                self.scroll = 0

    def _draw(self, stdscr, styles, buf, cursor):
        h, w = stdscr.getmaxyx()
        if h < 5 or w < 24:
            stdscr.erase()
            stdscr.addstr(0, 0, 'Terminal too small')
            stdscr.refresh()
            return
        stdscr.erase()
        mode_lbl = {None: 'auto', 'none': 'direct', 'internet': 'web', 'tor': 'dark'}[self.force_net]
        hdr = f' cachy-ask · {self.model_label} · mode:{mode_lbl} · prof:{self.profile_override or "auto"} · last:{self.last_route} · turns:{len(self.history)} '
        stdscr.addnstr(0, 0, hdr.ljust(w), w, styles['bar'])

        view_h = h - 3
        wrapped = wrap_entries(self.entries, w)
        self.scroll = clamp_scroll(self.scroll, len(wrapped), view_h)
        end = len(wrapped) - self.scroll
        start = max(0, end - view_h)
        for row, (st, line) in enumerate(wrapped[start:end], start=1):
            stdscr.addnstr(row, 0, line, w - 1, styles.get(st, curses.A_NORMAL))

        if self.pending_confirm:
            stxt = ' APPROVE? Press [y] to approve or [n] to cancel '
        elif self.busy:
            spin = '|/-\\'[int(time.monotonic() * 8) % 4]
            dt = int(time.monotonic() - self.busy_t0)
            stxt = f' {spin} [{dt}s] {self.busy_stage or "Working..."} '
        else:
            sc_hint = f' · +{self.scroll}↑' if self.scroll else ''
            stxt = f' Ready{sc_hint} · PgUp/PgDn scroll · Up/Down hist · /help · Ctrl-D quit '
        stdscr.addnstr(h - 2, 0, stxt.ljust(w), w, styles['status'])

        prompt_s = 'y/N> ' if self.pending_confirm else 'ask> '
        stdscr.addnstr(h - 1, 0, prompt_s, w - 1, styles['prompt'])
        avail = max(1, w - len(prompt_s) - 1)
        vis_start = max(0, cursor - avail + 1)
        stdscr.addnstr(h - 1, len(prompt_s), buf[vis_start:vis_start + avail], avail, styles['input'])
        try:
            curses.curs_set(1)
            stdscr.move(h - 1, min(w - 1, len(prompt_s) + cursor - vis_start))
        except curses.error:
            pass
        stdscr.refresh()

    def _loop(self, stdscr):
        curses.noecho()
        stdscr.keypad(True)
        stdscr.timeout(100)
        styles = _init_colors()
        buf = ''
        cursor = 0
        hidx = None
        while True:
            self._drain_events()
            self._draw(stdscr, styles, buf, cursor)
            ch = stdscr.getch()
            if ch == -1:
                continue
            if ch == 3:                                  # Ctrl-C
                break
            if ch == 4 and not buf and not self.busy:    # Ctrl-D on empty input
                break
            if self.pending_confirm:
                if ch in (ord('y'), ord('Y'), ord('n'), ord('N'), 27):
                    _s, ev, holder = self.pending_confirm
                    holder['ok'] = ch in (ord('y'), ord('Y'))
                    self.pending_confirm = None
                    ev.set()
                continue
            h, _w = stdscr.getmaxyx()
            view_h = max(1, h - 3)
            if ch == curses.KEY_PPAGE:
                self.scroll += max(1, view_h - 2)
            elif ch == curses.KEY_NPAGE:
                self.scroll = max(0, self.scroll - max(1, view_h - 2))
            elif ch == curses.KEY_UP:
                if self.input_hist:
                    hidx = len(self.input_hist) - 1 if hidx is None else max(0, hidx - 1)
                    buf = self.input_hist[hidx]; cursor = len(buf)
            elif ch == curses.KEY_DOWN:
                if hidx is not None:
                    hidx += 1
                    if hidx >= len(self.input_hist):
                        hidx = None; buf = ''; cursor = 0
                    else:
                        buf = self.input_hist[hidx]; cursor = len(buf)
            elif ch == curses.KEY_LEFT:
                cursor = max(0, cursor - 1)
            elif ch == curses.KEY_RIGHT:
                cursor = min(len(buf), cursor + 1)
            elif ch in (curses.KEY_HOME, 1):             # Home / Ctrl-A
                cursor = 0
            elif ch in (curses.KEY_END, 5):              # End / Ctrl-E
                cursor = len(buf)
            elif ch in (curses.KEY_BACKSPACE, 127, 8):
                if cursor > 0:
                    buf = buf[:cursor - 1] + buf[cursor:]; cursor -= 1
            elif ch == curses.KEY_DC:
                if cursor < len(buf):
                    buf = buf[:cursor] + buf[cursor + 1:]
            elif ch in (10, 13, curses.KEY_ENTER):
                line = buf.strip()
                buf = ''; cursor = 0; hidx = None
                if not line:
                    continue
                if self.busy:
                    self._add('meta', 'Still working on the current task — please wait.')
                    continue
                cmd, arg = parse_slash(line)
                if cmd is not None:
                    if self._run_slash(cmd, arg) == 'quit':
                        break
                    continue
                self.input_hist.append(line)
                if len(self.input_hist) > 100:
                    self.input_hist = self.input_hist[-100:]
                self._start_task(line)
            elif ch == curses.KEY_RESIZE:
                continue
            elif 32 <= ch <= 126:
                buf = buf[:cursor] + chr(ch) + buf[cursor:]
                cursor += 1

    def run(self):
        curses.wrapper(self._loop)
