// Tests of screen.js without a browser: node --test --test-force-exit tui/src/gui/page/dev/screen.test.js
'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { getEventListeners } = require('node:events');
const source = fs.readFileSync(path.join(__dirname, '../screen.js'), 'utf8');

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function until(what, ok) {
  for (let i = 0; i < 400; i++) {
    if (ok()) return;
    await sleep(5);
  }
  assert.fail('waited too long: ' + what);
}

// A page with one canvas of 200x100 at (10, 20) in a panel, and a kestrel that notes what it gets.
function page({ streams = [], width = 200, height = 100, dpr = 1 } = {}) {
  const p = { states: [], events: [], batches: [], opened: 0, puts: [], open: 0, mostOpen: 0, onInput: null, channels: [], signals: [] };
  const target = () => {
    const t = new EventTarget();
    t.fire = (type, o = {}) => {
      const e = Object.assign(new Event(type, { cancelable: true }), { ctrlKey: false, shiftKey: false, altKey: false, metaKey: false, buttons: 0, ...o });
      if (o.at !== undefined) Object.defineProperty(e, 'timeStamp', { value: o.at });
      t.dispatchEvent(e);
      return e;
    };
    return t;
  };
  const canvas = p.canvas = Object.assign(target(), {
    width: 300, height: 150, style: {}, tabIndex: -1, parentElement: { clientWidth: width + 16, clientHeight: height + 16 },
    getContext: () => ({ putImageData: (img, a, b, x, y, w, h) => p.puts.push([x, y, w, h]) }),
    getBoundingClientRect: () => ({ left: 10, top: 20, width: 200, height: 100 }),
    setPointerCapture() {}, focus() { p.document.activeElement = canvas; canvas.fire('focus'); }, blur() { p.document.activeElement = null; canvas.fire('blur'); },
  });
  p.window = Object.assign(target(), { devicePixelRatio: dpr });
  p.document = Object.assign(target(), { hidden: false, activeElement: null });
  class Channel {
    constructor() { p.channels.push(this); this.sent = 0; }
    postMessage() { this.sent++; }
    close() {}
  }
  p.window.BroadcastChannel = Channel;
  class Controller extends AbortController {
    constructor() { super(); p.signals.push(this.signal); }
  }
  const context = {
    window: p.window, document: p.document, setTimeout, clearTimeout, AbortController: Controller, performance, BroadcastChannel: Channel,
    getComputedStyle: () => ({ paddingLeft: '8px', paddingRight: '8px', paddingTop: '8px', paddingBottom: '8px' }),
    requestAnimationFrame: (f) => setTimeout(f, 5), cancelAnimationFrame: clearTimeout,
    ImageData: class { constructor(w, h) { this.data = new Uint8ClampedArray(w * h * 4); } },
    fetch: async (url, o) => {
      assert.equal(o.headers['X-Kestrel-Key'], 'KEY');
      if (url === '/api/do') {
        p.mostOpen = Math.max(p.mostOpen, ++p.open);
        const body = JSON.parse(o.body);
        assert.equal(body.do, 'tor_input');
        if (p.onInput) await p.onInput();
        p.batches.push(body.events);
        p.events.push(...body.events);
        p.open--;
        return { ok: true, status: 200 };
      }
      assert.equal(url, '/api/tor');
      const s = streams[Math.min(p.opened++, streams.length - 1)];
      if (typeof s === 'number') return { ok: false, status: s };
      return { ok: true, status: 200, body: new ReadableStream({
        start(c) {
          for (const chunk of s.chunks) c.enqueue(chunk);
          if (s.end) c.close();
          else o.signal.addEventListener('abort', () => { p.aborted = (p.aborted || 0) + 1; c.error(new Error('abort')); });
          p.more = (chunk) => c.enqueue(chunk);
        },
      }) };
    },
  };
  // the arrays of this side, so that both can be compared
  Object.assign(context, { Uint8Array, Uint16Array, Uint32Array, Map, WeakSet, Error, JSON, Math, Object, Date, Promise });
  vm.runInNewContext(source, context);
  p.screen = new p.window.TorScreen(canvas, { key: 'KEY', onState: (s) => p.states.push(s) });
  p.type = (key, code = key, more = {}) => canvas.fire('keydown', { key, code, ...more });
  p.lift = (key, code = key, more = {}) => canvas.fire('keyup', { key, code, ...more });
  p.at = (x, y) => new Uint32Array(p.screen.picture.image.data.buffer)[y * p.screen.picture.w + x];
  p.ready = async () => { p.screen.start(); await until('the screen', () => p.states.some((s) => s.screen === 'on')); };
  return p;
}

const u16 = (...n) => n.flatMap((v) => [v >> 8, v & 255]);
const message = (kind, body) => [kind, ...u16(body.length >>> 16, body.length & 65535), ...body];
const size = (w, h) => message(1, u16(w, h));
const rect = (x, y, w, h, colour) => message(2, [...u16(x, y, w, h), ...Array(w * h).fill([colour & 255, colour >> 8]).flat()]);
const copy = (...n) => message(3, u16(...n));
const bytes = (...m) => Uint8Array.from(m.flat());
const RED = 0xff0000ff, GREEN = 0xff00ff00, BLUE = 0xffff0000, BLACK = 0xff000000;
const small = { chunks: [bytes(size(400, 200))] };

test('draws rectangles and copies, wherever the chunks are cut', async () => {
  const all = bytes(size(40, 20), rect(0, 0, 40, 10, 0xf800), rect(0, 10, 40, 10, 0x07e0), rect(3, 1, 5, 3, 0x001f), message(0, []), copy(4, 2, 5, 3, 3, 1), copy(20, 0, 5, 5, 0, 0));
  for (const step of [1, 2, 3, 7, 64, 1000, all.length]) {
    const chunks = [];
    for (let i = 0; i < all.length; i += step) chunks.push(all.slice(i, i + step));
    const p = page({ streams: [{ chunks }] });
    await p.ready();
    await until('the picture', () => p.puts.length && !p.screen.picture.dirty.length && p.at(20, 1) === RED && p.at(24, 4) === BLUE);
    assert.deepEqual([p.canvas.width, p.canvas.height], [40, 20]);
    // the copy lies partly over what it is made from
    const row = (y) => [2, 3, 4, 8, 9].map((x) => p.at(x, y));
    assert.deepEqual([row(1), row(2), row(4)], [[RED, BLUE, BLUE, RED, RED], [RED, BLUE, BLUE, BLUE, RED], [RED, RED, BLUE, BLUE, RED]], 'step ' + step);
    assert.equal(p.at(0, 19), GREEN);
    p.screen.stop();
  }
});

test('gathers what one frame shows', async () => {
  const p = page({ streams: [{ chunks: [bytes(size(40, 20), rect(0, 0, 40, 4, 1), rect(0, 4, 40, 4, 1), rect(1, 1, 2, 2, 5))] }] });
  await p.ready();
  await until('a frame', () => p.puts.length);
  assert.deepEqual(p.puts, [[0, 0, 40, 8], [1, 1, 2, 2]]);
  p.puts.length = 0;
  p.more(bytes(...Array.from({ length: 300 }, (_, i) => rect(i % 30 + 2, 3, 1, 1, i))));
  await until('a frame', () => p.puts.length);
  await sleep(20);
  assert.ok(p.puts.length <= 200, String(p.puts.length));
  p.screen.stop();
});

test('a broken stream is dropped and tried again', async () => {
  for (const bad of [
    rect(0, 0, 41, 1, 1), rect(39, 19, 2, 1, 1), copy(0, 0, 5, 5, 36, 0), size(0, 5), size(2561, 5), message(1, [1]), message(2, u16(0, 0, 2, 2)), message(9, u16(0, 0, 1, 1)),
    [2, 255, 255, 255, 255, 0],
  ]) {
    const p = page({ streams: [{ chunks: [bytes(size(40, 20), bad)] }, { chunks: [bytes(size(40, 20), rect(0, 0, 40, 20, 0xf800))] }] });
    p.screen.start();
    await until('the second try', () => p.opened === 2 && p.puts.length);
    assert.equal(p.at(39, 19), RED);
    p.screen.stop();
  }
});

test('says when there is nothing to see', async () => {
  for (const [status, why] of [[409, 'closed'], [401, 'key']]) {
    const p = page({ streams: [status] });
    p.screen.start();
    await until('off', () => p.states.at(-1)?.screen === 'off');
    assert.equal(p.states.at(-1).why, why);
    await sleep(400);
    assert.equal(p.opened, 1, 'no more tries');
    p.screen.stop();
  }
});

test('another tab takes the screen, and a click takes it back', async () => {
  const p = page({ streams: [small] });
  await p.ready();
  assert.equal(p.channels[0].sent, 1);
  p.channels[0].onmessage();
  assert.deepEqual({ ...p.states.at(-1) }, { screen: 'off', why: 'elsewhere' });
  await sleep(300);
  assert.equal(p.opened, 1);
  p.canvas.fire('pointerdown', { clientX: 10, clientY: 20, buttons: 1, pointerId: 1 });
  assert.equal(p.channels[0].sent, 2);
  await until('the screen', () => p.opened === 2);
  p.screen.stop();
});

test('pause, resume, hidden tab and stop', async () => {
  const p = page({ streams: [small] });
  await p.ready();
  p.screen.pause();
  await until('the end', () => p.aborted === 1);
  p.screen.resume();
  await until('the second stream', () => p.opened === 2);
  p.document.hidden = true;
  p.document.fire('visibilitychange');
  await until('the end', () => p.aborted === 2);
  p.document.hidden = false;
  p.document.fire('visibilitychange');
  await until('the third stream', () => p.opened === 3);
  p.screen.stop();
  await until('the end', () => p.aborted === 3);
  p.type('a');
  p.document.fire('visibilitychange');
  await sleep(350);
  assert.deepEqual([p.opened, p.events.length], [3, 0], 'nothing after stop');
});

test('startScreen gives back what ends it, and what connects again', async () => {
  const p = page({ streams: [small] });
  const end = p.window.startScreen(p.canvas, 'KEY');
  await until('the stream', () => p.opened === 1);
  end.connect();
  assert.equal(p.opened, 1, 'one stream is enough');
  p.channels[0].onmessage();
  end.connect();
  await until('the second stream', () => p.opened === 2);
  end();
  await until('the end', () => p.aborted === 2);
  end.connect();
  await sleep(20);
  assert.equal(p.opened, 2, 'nothing after the end');
});

// Counted here, because only some versions of Node warn (a signal with more than 10 listeners).
test('few listeners on a signal, and none left after stop', async () => {
  const p = page({ streams: [{ chunks: small.chunks, end: true }, small] });
  const types = ['keydown', 'keyup', 'pointerdown', 'pointermove', 'pointerup', 'pointercancel', 'wheel', 'contextmenu', 'focus', 'blur', 'pagehide', 'resize', 'visibilitychange'];
  const count = () => [p.canvas, p.window, p.document].flatMap((t) => types.map((type) => getEventListeners(t, type).length)).reduce((a, b) => a + b);
  const most = () => Math.max(...p.signals.map((s) => getEventListeners(s, 'abort').length));
  for (const round of [1, 2]) {
    p.screen.start();
    await until('the stream', () => p.opened === round + 1);
    assert.ok(most() <= 2, String(most()));
    assert.equal(count(), 16);
    p.screen.stop();
    assert.equal(count(), 0);
    await until('the end', () => p.aborted === round);
    assert.ok(most() <= 1, String(most()));
  }
});

test('says at once that the stream dropped, and when it is live again', async () => {
  const p = page({ streams: [{ chunks: small.chunks, end: true }, small] });
  p.screen.start();
  await until('the end of the first', () => p.states.filter((s) => s.screen).length === 3);
  assert.equal(p.opened, 1, 'before the next try');
  await until('the second', () => p.opened === 2 && p.states.at(-1).screen === 'on');
  assert.deepEqual(p.states.map((s) => s.screen).filter(Boolean), ['connecting', 'on', 'connecting', 'on']);
  p.screen.stop();
});

test('fits into the panel with whole device pixels', async () => {
  for (const [o, want, look] of [
    [{ width: 200, height: 100 }, ['200px', '100px'], 'auto'], [{ width: 200, height: 50 }, ['100px', '50px'], 'auto'], [{ width: 410, height: 900 }, ['400px', '200px'], 'pixelated'],
    [{ width: 200, height: 100, dpr: 2 }, ['200px', '100px'], 'pixelated'], [{ width: 405, height: 300, dpr: 2 }, ['400px', '200px'], 'pixelated'],
  ]) {
    const p = page({ streams: [small], ...o });
    await p.ready();
    assert.deepEqual([p.canvas.style.width, p.canvas.style.height, p.canvas.style.imageRendering], [...want, look]);
    p.screen.stop();
  }
});

test('pointer: places, buttons, wheel, and moves in one event', async () => {
  const p = page({ streams: [small] });
  await p.ready();
  const mouse = (type, clientX, clientY, buttons = 0) => p.canvas.fire(type, { clientX, clientY, buttons, pointerId: 1, pointerType: 'mouse' });
  for (let i = 0; i < 100; i++) mouse('pointermove', 10 + i, 20);
  await until('a move', () => p.events.length);
  assert.deepEqual(p.events, [['m', 198, 0, 0]]);
  p.events.length = 0;
  mouse('pointerdown', 110, 70, 1);
  mouse('pointermove', 5000, 5000, 1);
  mouse('pointermove', -50, -50, 3);
  mouse('pointermove', -50, -50, 4);
  mouse('pointerup', 110, 70, 0);
  await until('the events', () => p.events.length >= 5);
  assert.deepEqual(p.events, [['m', 200, 100, 1], ['m', 399, 199, 1], ['m', 0, 0, 5], ['m', 0, 0, 2], ['m', 200, 100, 0]]);
  p.events.length = 0;
  const roll = (deltaX, deltaY, more = {}) => p.canvas.fire('wheel', { clientX: 10, clientY: 20, deltaX, deltaY, deltaMode: 0, ...more });
  roll(0, 30);
  roll(0, 30);
  roll(0, -3, { deltaMode: 1 });
  roll(60, 0);
  assert.equal(roll(0, 600, { ctrlKey: true }).defaultPrevented, false);
  await until('the wheel', () => p.events.length >= 6);
  assert.deepEqual(p.events.map((e) => e[3]), [16, 0, 8, 0, 64, 0]);
  p.screen.stop();
});

test('touch: a tap clicks, a drag scrolls', async () => {
  const p = page({ streams: [small] });
  await p.ready();
  const finger = (type, clientX, clientY, pointerId = 1) => p.canvas.fire(type, { clientX, clientY, buttons: 1, pointerId, pointerType: 'touch' });
  finger('pointerdown', 60, 45);
  finger('pointerdown', 90, 45, 2);
  finger('pointermove', 62, 46);
  finger('pointerup', 62, 46);
  await until('a click', () => p.events.length >= 3);
  assert.deepEqual(p.events, [['m', 100, 50, 0], ['m', 100, 50, 1], ['m', 100, 50, 0]]);
  p.events.length = 0;
  finger('pointerdown', 60, 100);
  finger('pointermove', 60, 30);
  finger('pointerup', 60, 30);
  await until('the wheel', () => p.events.length >= 3);
  assert.deepEqual(p.events.map((e) => e[3]), [0, 16, 0]);
  p.screen.stop();
});

test('keys as X11 names, also from other layouts', async () => {
  const p = page({ streams: [small] });
  await p.ready();
  const sym = async (key, more) => {
    p.events.length = 0;
    p.type(key, 'Key?', more);
    p.lift(key, 'Key?', more);
    await until(key, () => p.events.length >= 2);
    return p.events.filter((e) => e[2]).map((e) => e[1].toString(16)).join();
  };
  for (const [key, want] of [
    ['a', '61'], ['A', '41'], [' ', '20'], ['ü', 'fc'], ['€', '10020ac'], ['ж', '1000436'], ['😀', '101f600'], ['Enter', 'ff0d'], ['F1', 'ffbe'], ['F10', 'ffc7'],
    ['Delete', 'ffff'], ['ArrowUp', 'ff52'], ['´x', 'b4,78'], ['é', 'e9'], ['@', '40'],
  ]) assert.equal(await sym(key), want, key);
  p.events.length = 0;
  for (const none of ['Dead', 'Process', 'AltGraph', 'CapsLock', 'AudioVolumeUp', 'Unidentified', 'toString']) if (none !== 'toString') p.type(none);
  p.canvas.fire('keydown', { key: 'a', code: 'KeyA', isComposing: true });
  await sleep(60);
  assert.deepEqual(p.events, []);
  p.screen.stop();
});

test('what the browser needs stays with it', async () => {
  const p = page({ streams: [small] });
  await p.ready();
  for (const [key, more] of [['t', { ctrlKey: true }], ['Tab', { ctrlKey: true }], ['1', { ctrlKey: true }], ['P', { ctrlKey: true, shiftKey: true }], ['F12', {}], ['l', { metaKey: true }]]) {
    assert.equal(p.type(key, key, more).defaultPrevented, false, key);
  }
  for (const [key, more] of [['l', { ctrlKey: true }], ['F5', {}], ['Tab', {}], ['s', { altKey: true }]]) assert.equal(p.type(key, key, more).defaultPrevented, true, key);
  await until('the others', () => p.events.length >= 4);
  assert.deepEqual(p.events.map((e) => e[1]), [0x6c, 0xffc2, 0xff09, 0x73]);
  p.screen.stop();
});

test('nothing stays pressed', async () => {
  const p = page({ streams: [small] });
  await p.ready();
  const down = () => { const d = new Set(); for (const [k, s, on] of p.events) if (k === 'k') on ? d.add(s) : d.delete(s); return [...d]; };
  p.canvas.focus();
  p.type('Shift', 'ShiftLeft', { shiftKey: true });
  p.type('A', 'KeyA', { shiftKey: true });
  p.canvas.fire('pointerdown', { clientX: 10, clientY: 20, buttons: 1, pointerId: 1, shiftKey: true });
  await until('the keys', () => p.events.length >= 3);
  assert.equal(down().length, 2);
  p.window.fire('blur');
  await until('the end', () => down().length === 0);
  await until('the button', () => p.events.filter((e) => e[0] === 'm').at(-1)[3] === 0);
  assert.deepEqual({ ...p.states.at(-1) }, { focus: false, keys: false });
  // Shift went up before the letter: the same key goes up that went down
  p.events.length = 0;
  p.type('A', 'KeyA', { shiftKey: true });
  p.lift('a', 'KeyA');
  await until('A up', () => p.events.length >= 2);
  assert.deepEqual(p.events, [['k', 65, true], ['k', 65, false]]);
  // the release of Control got lost: the next event shows it
  p.events.length = 0;
  p.type('Control', 'ControlRight', { ctrlKey: true, location: 2 });
  p.type('x', 'KeyX');
  p.lift('x', 'KeyX');
  await until('Control up', () => p.events.length >= 4);
  assert.deepEqual(p.events, [['k', 0xffe4, true], ['k', 0xffe4, false], ['k', 0x78, true], ['k', 0x78, false]]);
  p.screen.stop();
});

test('a click beside the screen lets go of everything', async () => {
  const p = page({ streams: [small] });
  await p.ready();
  p.canvas.fire('pointerdown', { clientX: 10, clientY: 20, buttons: 1, pointerId: 1 });
  p.type('Control', 'ControlLeft', { ctrlKey: true });
  await until('both', () => p.events.length === 2);
  p.document.fire('pointerdown');
  await until('the end', () => p.events.length === 4);
  assert.deepEqual(p.events.slice(2), [['k', 0xffe3, false], ['m', 0, 0, 0]]);
  assert.deepEqual({ ...p.states.at(-1) }, { focus: false, keys: false });
  // the mouse button is still down when the pointer comes back over the screen
  p.canvas.fire('pointermove', { clientX: 110, clientY: 70, buttons: 1, pointerId: 1 });
  await until('the move', () => p.events.length === 5);
  assert.deepEqual(p.events.at(-1), ['m', 200, 100, 0]);
  p.screen.stop();
});

test('without a stream the keys belong to the page, and the focus comes back with it', async () => {
  const p = page({ streams: [small] });
  await p.ready();
  p.canvas.focus();
  p.channels[0].onmessage();
  assert.equal(p.type('Tab').defaultPrevented, false);
  assert.equal(p.states.at(-1).screen, 'off');
  p.screen.connect();
  assert.equal(p.type('Tab').defaultPrevented, true);
  assert.equal(p.states.at(-1).focus, true);
  p.screen.stop();
});

test('Escape twice leaves the screen', async () => {
  const p = page({ streams: [small] });
  await p.ready();
  p.canvas.focus();
  p.type('Escape', 'Escape', { at: 1000 });
  p.lift('Escape');
  p.type('Escape', 'Escape', { at: 1900 });
  p.lift('Escape');
  p.type('a', 'KeyA', { at: 1950 });
  p.lift('a', 'KeyA');
  p.type('Escape', 'Escape', { at: 2000 });
  assert.equal(p.states.at(-1).focus, true, 'too slow, or something in between');
  p.type('Escape', 'Escape', { at: 2100, repeat: true });
  assert.equal(p.states.at(-1).focus, true, 'held down');
  p.lift('Escape');
  p.type('Escape', 'Escape', { at: 2300 });
  assert.deepEqual({ ...p.states.at(-1) }, { focus: false, keys: true });
  await until('the keys', () => p.events.length >= 9);
  assert.equal(p.events.at(-1)[2], false);
  p.screen.stop();
});

test('one batch at a time, in order, and at most about 40 a second', async () => {
  const p = page({ streams: [small] });
  await p.ready();
  p.onInput = () => sleep(10);
  const t0 = Date.now();
  let sent = 0;
  while (Date.now() - t0 < 500) {
    const key = String.fromCharCode(97 + sent++ % 26);
    p.type(key, 'Key');
    p.lift(key, 'Key');
    await sleep(2);
  }
  await until('all', () => p.events.length === sent * 2);
  assert.deepEqual(p.events.filter((e) => e[2]).map((e) => e[1]), Array.from({ length: sent }, (_, i) => 97 + i % 26));
  assert.equal(p.mostOpen, 1);
  assert.ok(p.batches.length <= 24, String(p.batches.length));
  // far too much at once: no batch over the limit, and all keys go up
  p.events.length = p.batches.length = 0;
  for (let i = 0; i < 3000; i++) p.type('b', 'KeyB');
  p.lift('b', 'KeyB');
  await until('the end', () => p.events.at(-1)?.[2] === false);
  assert.ok(p.batches.every((b) => b.length <= 256) && p.events.length <= 1025);
  p.screen.stop();
});
