// The screen of the Tor VM on a canvas. kestrel sends ready rectangles (GET /api/tor), pointer and keys go back in small
// batches. What comes from the VM is only ever drawn as pixels. The clipboard is never used.
//
//   const end = startScreen(canvas, key, onState);   // what the page uses; end() stops it, the VM stays; end.connect() after 'off'
//   const s = new TorScreen(canvas, { key, onState }); s.start(); s.pause(); s.resume(); s.stop();
//   onState({ screen: 'connecting' | 'on' | 'off', why: 'closed' | 'key' | 'lost' | 'elsewhere' })
//   onState({ focus: true | false, keys: true if Escape twice ended it }), onState({ size: [w, h] })
(() => {
  'use strict';

  const MAX_W = 2560, MAX_H = 1600, HEAD = 5;
  const SEND_EVERY = 25;      // ms between two batches
  const BATCH = 256, WAITING = 1024;
  const SILENCE = 25000;      // kestrel says something every 10 s
  const TRIES = 8;
  const WHEEL = 60;           // CSS pixels for one step of the wheel
  const TWICE = 400;          // ms between two Escapes that leave the screen

  // RGB565 to the bytes of a canvas, for every possible pixel.
  const little = new Uint8Array(new Uint32Array([1]).buffer)[0] === 1;
  let colours = null;
  function table() {
    if (colours) return colours;
    colours = new Uint32Array(65536);
    for (let p = 0; p < 65536; p++) {
      const r = p >> 11, g = p >> 5 & 63, b = p & 31;
      const R = r << 3 | r >> 2, G = g << 2 | g >> 4, B = b << 3 | b >> 2;
      colours[p] = little ? (255 << 24 | B << 16 | G << 8 | R) >>> 0 : (R << 24 | G << 16 | B << 8 | 255) >>> 0;
    }
    return colours;
  }

  // Cuts the stream into messages, wherever the chunks begin and end.
  class Parser {
    constructor(take) {
      this.take = take;
      this.head = new Uint8Array(HEAD);
      this.have = 0;
      this.body = null;
      this.at = 0;
    }

    push(chunk) {
      let i = 0;
      while (i < chunk.length) {
        if (!this.body) {
          while (this.have < HEAD && i < chunk.length) this.head[this.have++] = chunk[i++];
          if (this.have < HEAD) return;
          const h = this.head, length = h[1] * 0x1000000 + (h[2] << 16 | h[3] << 8 | h[4]);
          if (length > MAX_W * MAX_H * 2 + 8) throw new Error('message too long');
          if (chunk.length - i >= length) {
            this.have = 0;
            this.take(h[0], chunk.subarray(i, i + length));
            i += length;
            continue;
          }
          this.body = new Uint8Array(length);
          this.at = 0;
        }
        const n = Math.min(chunk.length - i, this.body.length - this.at);
        this.body.set(chunk.subarray(i, i + n), this.at);
        this.at += n;
        i += n;
        if (this.at === this.body.length) {
          const body = this.body;
          this.body = null;
          this.have = 0;
          this.take(this.head[0], body);
        }
      }
    }
  }

  // A copy of the screen in memory, and which parts of it the canvas does not show yet.
  class Picture {
    constructor(canvas) {
      this.canvas = canvas;
      this.ctx = canvas.getContext('2d', { alpha: false });
      this.w = this.h = 0;
      this.dirty = [];
    }

    message(kind, b) {
      const u16 = (i) => b[i] << 8 | b[i + 1];
      const need = (ok) => { if (!ok) throw new Error('bad message'); };
      if (kind === 0) return;
      if (kind === 1) {
        need(b.length === 4);
        this.resize(u16(0), u16(2));
        return;
      }
      need((kind === 2 && b.length >= 8) || (kind === 3 && b.length === 12));
      const x = u16(0), y = u16(2), w = u16(4), h = u16(6);
      need(w > 0 && h > 0 && x + w <= this.w && y + h <= this.h);
      if (kind === 2) {
        need(b.length === 8 + w * h * 2);
        this.pixels(x, y, w, h, b);
      } else {
        const fx = u16(8), fy = u16(10);
        need(fx + w <= this.w && fy + h <= this.h);
        this.copy(x, y, w, h, fx, fy);
      }
      this.mark(x, y, w, h);
    }

    resize(w, h) {
      if (w < 1 || h < 1 || w > MAX_W || h > MAX_H) throw new Error('bad size');
      if (w === this.w && h === this.h) return; // the same again after a new connection: keep the picture
      this.w = w;
      this.h = h;
      this.canvas.width = w;
      this.canvas.height = h;
      this.image = new ImageData(w, h);
      this.px = new Uint32Array(this.image.data.buffer);
      this.px.fill(table()[0]);
      this.dirty = [];
    }

    pixels(x, y, w, h, b) {
      const px = this.px, t = table(), width = this.w;
      if (little && (b.byteOffset & 1) === 0) {
        const from = new Uint16Array(b.buffer, b.byteOffset + 8, w * h);
        for (let row = 0, i = 0; row < h; row++) {
          let to = (y + row) * width + x;
          for (const end = to + w; to < end;) px[to++] = t[from[i++]];
        }
        return;
      }
      for (let row = 0, i = 8; row < h; row++) {
        let to = (y + row) * width + x;
        for (const end = to + w; to < end; i += 2) px[to++] = t[b[i] | b[i + 1] << 8];
      }
    }

    copy(x, y, w, h, fx, fy) {
      const width = this.w, down = y > fy; // rows that are still needed must not be written over
      for (let n = 0; n < h; n++) {
        const row = down ? h - 1 - n : n, from = (fy + row) * width + fx;
        this.px.copyWithin((y + row) * width + x, from, from + w);
      }
    }

    mark(x, y, w, h) {
      const last = this.dirty[this.dirty.length - 1];
      if (last && last[0] === x && last[2] === w && last[1] + last[3] === y) {
        last[3] += h; // the next strip of the same rectangle
      } else {
        this.dirty.push([x, y, w, h]);
      }
      if (this.dirty.length > 200) {
        let [l, t, r, u] = [this.w, this.h, 0, 0];
        for (const [a, b, c, d] of this.dirty) [l, t, r, u] = [Math.min(l, a), Math.min(t, b), Math.max(r, a + c), Math.max(u, b + d)];
        this.dirty = [[l, t, r - l, u - t]];
      }
    }

    draw() {
      for (const [x, y, w, h] of this.dirty) this.ctx.putImageData(this.image, 0, 0, x, y, w, h);
      this.dirty = [];
    }
  }

  // X11 keysyms of the keys that are no characters.
  const KEYS = {
    Backspace: 0xff08, Tab: 0xff09, Enter: 0xff0d, Escape: 0xff1b, Delete: 0xffff, Insert: 0xff63, Home: 0xff50, End: 0xff57,
    ArrowLeft: 0xff51, ArrowUp: 0xff52, ArrowRight: 0xff53, ArrowDown: 0xff54, PageUp: 0xff55, PageDown: 0xff56, ContextMenu: 0xff67,
    Shift: 0xffe1, Control: 0xffe3, Alt: 0xffe9,
  };
  for (let n = 1; n <= 12; n++) KEYS['F' + n] = 0xffbd + n;
  const MODIFIERS = { Shift: 'shiftKey', Control: 'ctrlKey', Alt: 'altKey' };

  function keysymOf(char) {
    const c = char.codePointAt(0);
    if ((c >= 0x20 && c <= 0x7e) || (c >= 0xa0 && c <= 0xff)) return c;
    return c >= 0x100 ? 0x1000000 + c : 0;
  }

  // The keysyms that a key stands for: one, or several when a dead key and a letter do not go together.
  function keysyms(e) {
    const k = e.key;
    if (Object.hasOwn(KEYS, k)) return [KEYS[k] + (k in MODIFIERS && e.location === 2 ? 1 : 0)];
    // Dead, Process, AltGraph, CapsLock, media keys: what they lead to comes as a character of its own
    if (!k || /^[A-Z][A-Za-z0-9]+$/.test(k)) return [];
    return [...k].map(keysymOf).filter(Boolean);
  }

  // What the user's own browser needs: tabs, windows, its tools.
  function forBrowser(e) {
    if (e.metaKey || e.key === 'F11' || e.key === 'F12') return true;
    if (e.ctrlKey && !e.altKey) return e.shiftKey ? !(e.key in MODIFIERS) : /^([tnwq0-9+=-]|Tab|PageUp|PageDown)$/i.test(e.key);
    return false;
  }

  class TorScreen {
    constructor(canvas, { key, onState }) {
      this.canvas = canvas;
      this.key = key;
      this.tell = onState || (() => {});
      this.picture = new Picture(canvas);
      this.on = false;         // between start and stop
      this.paused = false;
      this.run = null;         // AbortController of the present connection
      this.held = new Map();   // code of the key -> keysyms that are down
      this.buttons = 0;
      this.pressing = false;   // the press began on the screen, not beside it
      this.told = 0;           // the buttons of the last event in the queue
      this.moves = new WeakSet();
      this.at = [0, 0];
      this.queue = [];
      this.sending = false;
      this.timer = 0;
      this.frame = 0;
      this.wheel = [0, 0];
      this.escape = -Infinity;
      this.touch = null;
      this.focused = false;
      this.ears = [];          // what listen() added: [target, event, handler, options]
    }

    start() {
      if (this.on) return;
      this.on = true;
      this.paused = false;
      this.listen();
      this.fit();
      this.connect();
    }

    stop() {
      if (!this.on) return;
      this.leave();
      this.on = false;
      this.disconnect();
      for (const ear of this.ears.splice(0)) ear[0].removeEventListener(...ear.slice(1));
      if (this.sizes) this.sizes.disconnect();
      if (this.others) this.others.close();
      this.others = null;
      cancelAnimationFrame(this.frame);
      this.frame = 0;
    }

    pause() {
      if (!this.on || this.paused) return;
      this.leave();
      this.paused = true;
      this.disconnect();
    }

    resume() {
      if (!this.on) return;
      this.paused = false;
      this.connect();
    }

    // ---- the stream

    connect() {
      if (!this.on || this.paused || this.run || document.hidden) return;
      if (this.others) this.others.postMessage('mine'); // kestrel has one stream only
      const run = this.run = new AbortController();
      this.keep(run);
    }

    disconnect() {
      if (this.run) this.run.abort();
      this.run = null;
    }

    off(why) {
      this.leave();
      this.disconnect();
      this.tell({ screen: 'off', why });
    }

    async keep(run) {
      let failed = 0;
      this.tell({ screen: 'connecting' });
      while (this.run === run) {
        const began = Date.now();
        const status = await this.read(run);
        if (this.run !== run) return;
        if (status === 401 || status === 409) {
          this.off(status === 409 ? 'closed' : 'key');
          return;
        }
        this.release(); // kestrel has let go of everything, too
        failed = Date.now() - began > 10000 ? 0 : failed + 1;
        if (failed >= TRIES) {
          this.off('lost');
          return;
        }
        this.tell({ screen: 'connecting' }); // now, not only after the wait
        await new Promise((r) => setTimeout(r, Math.min(4000, 250 * 2 ** failed)));
      }
    }

    // One connection. Returns the HTTP status, 0 without an answer.
    async read(run) {
      const once = new AbortController(), end = () => once.abort();
      run.signal.addEventListener('abort', end);
      let status = 0, dog = setTimeout(end, SILENCE);
      try {
        const res = await fetch('/api/tor', { headers: { 'X-Kestrel-Key': this.key }, cache: 'no-store', signal: once.signal });
        status = res.status;
        if (!res.ok) return status;
        const reader = res.body.getReader();
        const parser = new Parser((kind, body) => {
          this.picture.message(kind, body);
          if (kind === 1) {
            this.fit();
            this.tell({ size: [this.picture.w, this.picture.h] });
            this.tell({ screen: 'on' });
          }
        });
        for (;;) {
          const { done, value } = await reader.read();
          if (done || this.run !== run) return status;
          clearTimeout(dog);
          dog = setTimeout(end, SILENCE);
          parser.push(value);
          this.ask();
        }
      } catch {
        return status; // cut off, or not a stream of kestrel
      } finally {
        clearTimeout(dog);
        end();
        run.signal.removeEventListener('abort', end);
      }
    }

    // All that came in since the last frame is drawn at once.
    ask() {
      if (this.frame || !this.picture.dirty.length) return;
      this.frame = requestAnimationFrame(() => {
        this.frame = 0;
        this.picture.draw();
      });
    }

    // As large as the panel allows, and all of it to be seen. Whole device pixels, one for one where it nearly fits.
    fit() {
      const { w, h } = this.picture, box = this.canvas.parentElement;
      if (!w || !box || !box.clientWidth || !box.clientHeight) return;
      const dpr = window.devicePixelRatio || 1, pad = getComputedStyle(box);
      const room = (length, a, b) => Math.floor((length - (parseFloat(a) || 0) - (parseFloat(b) || 0)) * dpr);
      let scale = Math.min(room(box.clientWidth, pad.paddingLeft, pad.paddingRight) / w, room(box.clientHeight, pad.paddingTop, pad.paddingBottom) / h);
      if (scale <= 0) return;
      for (const whole of [1, 2]) if (scale >= whole && scale < whole * 1.04) scale = whole;
      const s = this.canvas.style;
      s.width = Math.round(w * scale) / dpr + 'px';
      s.height = Math.round(h * scale) / dpr + 'px';
      s.imageRendering = Number.isInteger(scale) ? 'pixelated' : 'auto';
    }

    // ---- input

    listen() {
      const c = this.canvas;
      // Taken away one by one in stop(): with one AbortSignal for all of them, some versions of Node warn of a leak.
      const hear = (to, what, f, capture = false) => {
        const ear = [to, what, f.bind(this), { passive: false, capture }];
        this.ears.push(ear);
        to.addEventListener(...ear.slice(1));
      };
      if (c.tabIndex < 0) c.tabIndex = 0;
      c.style.touchAction = 'none';
      hear(c, 'keydown', this.keyDown);
      hear(c, 'keyup', this.keyUp);
      hear(c, 'pointerdown', this.pointer);
      hear(c, 'pointermove', this.pointer);
      hear(c, 'pointerup', this.pointer);
      hear(c, 'pointercancel', this.pointer);
      hear(c, 'wheel', this.roll);
      hear(c, 'contextmenu', (e) => e.preventDefault());
      hear(c, 'focus', () => this.focus(true));
      hear(c, 'blur', () => this.leave());
      // not every click beside the screen moves the focus, for example one on a button that is off
      hear(document, 'pointerdown', (e) => {
        if (e.target === c || !this.focused) return;
        c.blur();
        this.leave(); // also when the browser tells of no blur
      }, true);
      hear(window, 'blur', () => this.leave());
      hear(window, 'focus', () => { if (document.activeElement === c) this.focus(true); });
      hear(window, 'pagehide', () => this.leave());
      hear(window, 'resize', this.fit);
      hear(document, 'visibilitychange', () => {
        if (document.hidden) {
          this.leave();
          this.disconnect();
        } else {
          this.connect();
        }
      });
      if (window.ResizeObserver && c.parentElement) {
        this.sizes = new ResizeObserver(() => this.fit());
        this.sizes.observe(c.parentElement);
      }
      if (window.BroadcastChannel) {
        this.others = new BroadcastChannel('kestrel-tor');
        this.others.onmessage = () => { if (this.run) this.off('elsewhere'); };
      }
    }

    focus(on, keys = false) {
      if (this.focused === on) return;
      this.focused = on;
      this.tell({ focus: on, keys });
    }

    // Nothing stays pressed in the VM.
    leave(keys = false) {
      this.release();
      this.focus(false, keys);
    }

    release() {
      for (const syms of this.held.values()) for (const k of syms) this.put(['k', k, false]);
      this.held.clear();
      this.touch = null;
      this.pressing = false;
      if (this.buttons) {
        this.buttons = 0;
        this.put(['m', ...this.at, 0]);
      }
      this.send();
    }

    // The release of a modifier can happen while another window has the keyboard.
    modifiers(e) {
      for (const [code, syms] of this.held) {
        const name = Object.keys(MODIFIERS).find((m) => syms[0] === KEYS[m] || syms[0] === KEYS[m] + 1);
        if (name && !e[MODIFIERS[name]] && e.key !== name) this.up(code);
      }
    }

    up(code) {
      const syms = this.held.get(code);
      if (!syms) return;
      this.held.delete(code);
      for (const k of syms) this.put(['k', k, false]);
    }

    keyDown(e) {
      if (e.isComposing || !this.run) return; // without a stream the keys belong to the page: Tab goes on
      this.focus(true); // it still has the keyboard when a lost screen is back
      this.modifiers(e);
      if (forBrowser(e)) return;
      e.preventDefault();
      e.stopPropagation();
      if (e.key === 'Escape' && !e.repeat) {
        if (e.timeStamp - this.escape < TWICE) {
          this.escape = -Infinity;
          this.leave(true);
          this.canvas.blur();
          return;
        }
        this.escape = e.timeStamp;
      } else if (e.key !== 'Escape') {
        this.escape = -Infinity;
      }
      const syms = keysyms(e), code = e.code || e.key, old = this.held.get(code);
      // another character from the same key, as Shift changed meanwhile
      if (old && old.join() !== syms.join()) this.up(code);
      if (!syms.length) return;
      if (syms.length > 1) {
        for (const k of syms) this.put(['k', k, true], ['k', k, false]);
        return;
      }
      this.held.set(code, syms);
      this.put(['k', syms[0], true]);
    }

    keyUp(e) {
      this.up(e.code || e.key);
      this.modifiers(e);
      if (!forBrowser(e)) e.preventDefault();
    }

    place(e) {
      const r = this.canvas.getBoundingClientRect(), { w, h } = this.picture;
      const side = (v, from, length, max) => Math.max(0, Math.min(max - 1, Math.floor((v - from) * max / length))) || 0;
      this.at = [side(e.clientX, r.left, r.width, w), side(e.clientY, r.top, r.height, h)];
    }

    pointer(e) {
      if (e.type === 'pointerdown') this.connect(); // a click brings a lost screen back
      if (!this.picture.w) return;
      if (e.pointerType === 'touch') {
        this.finger(e);
        return;
      }
      this.modifiers(e);
      e.preventDefault();
      if (e.type === 'pointerdown') {
        this.canvas.focus({ preventScroll: true });
        this.focus(true);
        this.canvas.setPointerCapture(e.pointerId);
        this.pressing = true;
      }
      // A button that went down beside the screen also goes up there, unseen: it would stay pressed in the VM.
      if (e.type === 'pointercancel' || !e.buttons) this.pressing = false;
      // the browser counts left, right, middle; X left, middle, right
      const b = this.pressing ? e.buttons : 0;
      this.place(e);
      this.buttons = (b & 1) | (b & 4) >> 1 | (b & 2) << 1;
      this.put(['m', ...this.at, this.buttons]);
    }

    // One finger: a tap clicks, a drag turns the wheel.
    finger(e) {
      e.preventDefault();
      const t = this.touch;
      if (e.type === 'pointerdown') {
        if (t) return;
        this.canvas.focus({ preventScroll: true });
        this.focus(true);
        this.canvas.setPointerCapture(e.pointerId);
        this.place(e);
        this.touch = { id: e.pointerId, x: e.clientX, y: e.clientY, moved: false };
        this.wheel = [0, 0];
        this.put(['m', ...this.at, 0]);
        return;
      }
      if (!t || t.id !== e.pointerId) return;
      const dx = t.x - e.clientX, dy = t.y - e.clientY;
      if (e.type === 'pointermove') {
        if (!t.moved && Math.hypot(dx, dy) < 10) return;
        Object.assign(t, { x: e.clientX, y: e.clientY, moved: true });
        this.steps(dx, dy);
        return;
      }
      this.touch = null;
      if (e.type === 'pointerup' && !t.moved) this.put(['m', ...this.at, 1], ['m', ...this.at, 0]);
    }

    roll(e) {
      if (!this.picture.w || e.ctrlKey) return; // Ctrl and the wheel: size of the page in the user's browser
      e.preventDefault();
      this.modifiers(e);
      this.place(e);
      const unit = e.deltaMode === 1 ? 20 : e.deltaMode === 2 ? 600 : 1;
      this.steps(e.deltaX * unit, e.deltaY * unit);
    }

    // Each step of a wheel is a button of its own that goes down and up.
    steps(dx, dy) {
      for (const [i, d, back, on] of [[1, dy, 8, 16], [0, dx, 32, 64]]) {
        if (d * this.wheel[i] < 0) this.wheel[i] = 0;
        this.wheel[i] += d;
        const n = Math.trunc(this.wheel[i] / WHEEL);
        this.wheel[i] -= n * WHEEL;
        for (let k = Math.min(Math.abs(n), 10); k > 0; k--) {
          this.put(['m', ...this.at, this.buttons | (n < 0 ? back : on)], ['m', ...this.at, this.buttons]);
        }
      }
    }

    put(...events) {
      for (const e of events) {
        const last = this.queue[this.queue.length - 1];
        // a mere move: no button goes down or up with it
        const move = e[0] === 'm' && e[3] === this.told;
        if (e[0] === 'm') this.told = e[3];
        if (move) this.moves.add(e);
        if (move && last && this.moves.has(last)) {
          this.queue[this.queue.length - 1] = e; // only where the pointer is now matters
        } else if (this.queue.length < WAITING || (e[0] === 'k' ? !e[2] : e[3] === 0)) {
          this.queue.push(e);
        }
      }
      if (!this.timer && !this.sending) this.timer = setTimeout(() => this.send(), SEND_EVERY);
    }

    // One request at a time: they must arrive in order.
    async send() {
      if (this.sending) return;
      clearTimeout(this.timer);
      this.timer = 0;
      if (!this.queue.length) return;
      if (!this.run) {
        this.queue = []; // nobody listens, and kestrel has let go of everything
        return;
      }
      this.sending = true;
      const began = Date.now(), body = JSON.stringify({ do: 'tor_input', events: this.queue.splice(0, BATCH) });
      try {
        await fetch('/api/do', {
          method: 'POST', headers: { 'X-Kestrel-Key': this.key, 'Content-Type': 'application/json' }, body, keepalive: true, cache: 'no-store',
        });
      } catch { /* the stream ends as well then, and starts again */ }
      this.sending = false;
      if (this.queue.length && !this.timer) this.timer = setTimeout(() => this.send(), Math.max(0, SEND_EVERY - (Date.now() - began)));
    }
  }

  window.TorScreen = TorScreen;
  window.startScreen = (canvas, key, onState) => {
    const screen = new TorScreen(canvas, { key, onState });
    screen.start();
    return Object.assign(() => screen.stop(), { connect: () => screen.connect() });
  };
})();
