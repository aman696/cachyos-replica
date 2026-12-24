// Tests of terminal.js without a browser: node --test --test-force-exit tui/src/gui/page/dev/terminal.test.js
'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const source = fs.readFileSync(path.join(__dirname, '../terminal.js'), 'utf8');

const settle = async () => { for (let i = 0; i < 20; i++) await null; };

// The few elements it needs, a clock that the test moves, and a kestrel that notes what it is asked.
function page({ mode = 'chat', cookie = null, terminals = [] } = {}) {
  const p = { at: 1000, timers: [], asked: [], done: [], answers: {}, hold: false, held: [], cookie, S: { mode, terminals } };
  class Text { constructor(t) { this.data = t; } get length() { return this.data.length; } deleteData(a, n) { this.data = this.data.slice(0, a) + this.data.slice(a + n); } appendData(t) { this.data += t; } }
  class El {
    constructor() { Object.assign(this, { kids: [], attr: {}, hidden: false, on: {}, scrollHeight: 0, clientHeight: 0, scrollTop: 0, classList: { toggle() {} } }); }
    append(...k) { for (const x of k) { if (x instanceof El) x.up = this; this.kids.push(x); } }
    appendChild(k) { this.append(k); return k; }
    replaceChildren(...k) { this.kids = []; this.append(...k); }
    setAttribute(k, v) { this.attr[k] = v; }
    addEventListener(k, f) { this.on[k] = f; }
    contains(e) { for (; e; e = e.up) if (e === this) return true; return false; }
    closest() { for (let e = this; e; e = e.up) if (e.hidden) return e; return null; }
    querySelector() { return this.kids.find(k => k.attr['aria-selected'] === 'true'); }
    focus() { document.activeElement = this; }
    get text() { return this.kids.map(k => k instanceof El ? k.text : k.data ?? k).join(''); }
  }
  const all = Object.fromEntries(['terms', 'term-bar', 'term-open', 'term-tabs', 'term-stop', 'term-out', 'input'].map(id => [id, new El()]));
  const { terms, 'term-bar': bar, 'term-open': open, 'term-tabs': tabs, 'term-stop': stop, 'term-out': out, input } = all;
  terms.append(bar, out);
  bar.append(open, tabs, stop);
  const document = { activeElement: input, hidden: false, getElementById: id => all[id], createTextNode: t => new Text(t), addEventListener() {} };
  const window = {};
  vm.runInNewContext(source, {
    window, document, input, S: p.S, ResizeObserver: class { observe() {} }, performance: { now: () => p.at }, clearTimeout: t => { p.timers = p.timers.filter(x => x !== t); },
    setTimeout: (f, ms) => { const t = { f, when: p.at + ms }; p.timers.push(t); return t; },
    h: (spec, props, ...kids) => { const { role, 'aria-selected': on, ...rest } = props; const e = Object.assign(new El(), rest); e.attr = { role, 'aria-selected': on }; e.append(...kids); return e; },
    vm: () => p.S.mode !== 'chat', kept: (k, v) => { if (v !== undefined) p.cookie = v; return p.cookie; },
    act: async o => { p.done.push(o); return { ok: true }; },
    get: async (what, { id }) => { p.asked.push([p.at, what, id]); if (p.hold) await new Promise(ok => p.held.push(ok)); return p.answers[id]; },
  });
  /** What kestrel says about them: [id, rev, text, code]; with a code it has ended. */
  p.tell = async (...list) => {
    p.S.terminals = list.map(([id, rev, , code]) => ({ id, command: 'cmd' + id, alive: code === undefined, rev }));
    for (const [id, rev, text, code] of list) p.answers[id] = { text, rev, alive: code === undefined, code: code ?? null };
    window.showTerminals(false);
    await settle();
  };
  p.wait = async ms => {
    for (const end = p.at + ms; p.at < end;) {
      p.at += 10;
      for (const t of p.timers.filter(t => t.when <= p.at)) { p.timers = p.timers.filter(x => x !== t); t.f(); }
      await settle();
    }
  };
  p.click = async e => { e.onclick(); await settle(); };
  return Object.assign(p, { terms, open, tabs, stop, out, input, document });
}

test('it is there only with a terminal, and asks for the output only while it is open', async () => {
  const p = page();
  await p.tell();
  assert.equal(p.terms.hidden, true);
  await p.tell([1, 1, 'a']);
  await p.tell([1, 2, 'ab']);
  assert.deepEqual([p.terms.hidden, p.out.hidden, p.stop.hidden, p.open.text], [false, true, true, 'Terminal: cmd1, running']);
  assert.equal(p.asked.length, 0);
  await p.click(p.open);
  assert.deepEqual([p.out.text, p.cookie, p.stop.hidden], ['ab', 'open', false]);
  await p.click(p.open);
  await p.tell([1, 3, 'abc']);
  await p.wait(1000);
  assert.deepEqual([p.asked.length, p.cookie], [1, 'closed']);
});

test('at most 4 requests a second, one at a time, and none without a change', async () => {
  const p = page({ cookie: 'open' });
  for (let rev = 1; rev <= 100; rev++) { await p.tell([1, rev, 'x'.repeat(rev)]); await p.wait(20); }
  assert.ok(p.asked.length >= 8 && p.asked.every(([at], i) => !i || at - p.asked[i - 1][0] >= 250), JSON.stringify(p.asked));
  await p.wait(300);
  assert.equal(p.out.text.length, 100);
  const n = p.asked.length;
  await p.tell([1, 100, 'x']);
  await p.wait(2000);
  assert.equal(p.asked.length, n);
  p.hold = true;
  for (let rev = 101; rev < 150; rev++) { await p.tell([1, rev, 'y']); await p.wait(20); }
  assert.equal(p.asked.length, n + 1);
  p.hold = false;
  p.held[0]();
  await p.wait(300);
  assert.equal(p.out.text, 'y');
});

test('output and commands go in as text', async () => {
  const p = page({ cookie: 'open' }), evil = '<img src=x onerror=alert(1)>';
  await p.tell([1, 1, evil]);
  assert.equal(p.out.kids.length, 1);
  assert.equal(p.out.kids[0].data, evil);
  assert.doesNotMatch(source, /innerHTML|outerHTML|insertAdjacentHTML|DOMParser|document\.write/);
});

test('Stop ends the terminal that is shown, once, and not right after it came up', async () => {
  const p = page();
  await p.tell([1, 1, 'a'], [2, 1, 'b']);
  await p.click(p.open);
  await p.wait(100);
  await p.click(p.stop);
  assert.deepEqual(p.done, []);
  await p.wait(500);
  await p.click(p.tabs.kids[0]);
  await p.click(p.stop);                 // means the other one since a moment
  assert.deepEqual(p.done, []);
  await p.wait(500);
  await p.click(p.stop);
  await p.click(p.stop);
  assert.equal(JSON.stringify(p.done), '[{"do":"terminal_kill","id":1}]');
  await p.tell([1, 2, 'a', 3], [2, 1, 'b']);
  await p.wait(300);
  assert.deepEqual([p.stop.hidden, p.tabs.text], [true, 'cmd1, ended, exit code 3cmd2, running']);
});

test('text that fell away at the top or was written over', async () => {
  const p = page({ cookie: 'open' }), lines = (a, b) => Array.from({ length: b - a }, (_, i) => `line ${a + i}\n`).join('');
  let rev = 0;
  for (const t of [lines(0, 100), lines(40, 160), lines(40, 160) + '10 %', lines(40, 160) + '99 %', '$ ', '', lines(0, 3)]) {
    await p.tell([1, ++rev, t]);
    await p.wait(300);
    assert.equal(p.out.text, t || 'Nothing printed yet.');
  }
});

test('Esc in it closes it and goes no further; nothing in VM modes', async () => {
  const p = page({ cookie: 'open' });
  await p.tell([1, 1, 'a']);
  p.out.focus();
  let went = true;
  p.terms.onkeydown({ key: 'Escape', target: p.out, preventDefault() {}, stopPropagation() { went = false; } });
  assert.deepEqual([went, p.out.hidden, p.document.activeElement === p.open], [false, true, true]);
  const v = page({ mode: 'dark', cookie: 'open' });
  await v.tell([1, 1, 'a']);
  await v.wait(500);
  assert.deepEqual([v.terms.hidden, v.asked.length], [true, 0]);
});
