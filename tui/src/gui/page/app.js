// The page of `kestrel gui`. Contract: docs/superpowers/specs/2026-12-24-kestrel-gui-design.md
// Everything from outside goes in as text. Only `html` fields of the server (built by html.rs) go in as HTML: see `fromServer`.
'use strict';

const $ = id => document.getElementById(id);

/** h('button.btn', {onclick}, 'text', child…): strings become text, never HTML. */
function h(spec, props, ...kids) {
  const [tag, ...cls] = spec.split('.');
  const e = document.createElement(tag || 'div');
  if (cls.length) e.className = cls.join(' ');
  for (const [k, v] of Object.entries(props || {})) {
    if (v == null || v === false) continue;
    if (k in e && !k.startsWith('aria') && k !== 'role') e[k] = v; else e.setAttribute(k, v);
  }
  if (tag === 'button') e.type = 'button';
  e.append(...kids.filter(k => k != null && k !== false));
  return e;
}

function icon(name) {
  const s = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  const u = document.createElementNS('http://www.w3.org/2000/svg', 'use');
  u.setAttribute('href', '#i-' + name);
  s.setAttribute('aria-hidden', 'true');
  s.append(u);
  return s;
}
const iconBtn = (name, label, onclick, more) => h('button.icon', { 'aria-label': label, title: label, onclick, ...more }, icon(name));
const plural = (n, one, many = one + 's') => `${n} ${n === 1 ? one : many}`;
const kept = (k, v) => { try { if (v === undefined) return localStorage.getItem(k); localStorage.setItem(k, v); } catch { /* private window */ } return null; };

function setTheme(t) {
  kept('theme', t);
  if (t === 'auto') delete document.documentElement.dataset.theme; else document.documentElement.dataset.theme = t;
}
setTheme(kept('theme') || 'auto');
for (const m of document.querySelectorAll('.mark')) m.append($('bird').content.cloneNode(true));

// ---------------------------------------------------------------- server

const S = { artifacts: [] };      // the state of kestrel, as it was last told
let key = sessionStorage.getItem('key');
let ended = false;

async function api(path, opt = {}) {
  let r;
  try {
    r = await fetch('/api/' + path, { ...opt, headers: { 'X-Kestrel-Key': key || '', ...opt.headers } });
  } catch {
    throw new Error('kestrel does not answer. Is it still running?');
  }
  const body = await r.json().catch(() => ({}));
  if (!r.ok) throw Object.assign(new Error(cap(body.error || `kestrel said no (${r.status})`).replace(/([^.?!])$/, '$1.')), { status: r.status });
  return body;
}
const get = (what, args = {}) => api('get?' + new URLSearchParams({ what, ...args }));
const post = o => api('do', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(o) });

/** One action; a refusal or a remark is said above the input. */
async function act(o) {
  try { const r = await post(o); if (r.text) say(r.text); return r; } catch (e) { say(e.message, true); return null; }
}
const run = text => act({ do: 'send', text });

let sayTimer = 0;
function say(text, bad = false) {
  clearTimeout(sayTimer);
  $('say').textContent = text;
  $('say').classList.toggle('bad', bad);
  if (text && !bad) sayTimer = setTimeout(() => say(''), 4000);
}

async function copy(text, what, btn) {
  try {
    await navigator.clipboard.writeText(text);
    if (btn) { const old = btn.textContent; btn.textContent = 'Copied'; setTimeout(() => { btn.textContent = old; }, 1500); }
    say(`Copied ${what}.`);
  } catch { say('The browser did not allow copying. Select the text and press Ctrl+C.', true); }
}

function gate(title, text, cmd, retry) {
  $('gate').hidden = !title;
  $('app').inert = !!title;
  if (!title) return;
  closeMenu();
  for (const d of [$('ask'), $('box')]) if (d.open) d.close('gate');
  $('gate-title').textContent = title;
  $('gate-text').textContent = text;
  $('gate-cmd').textContent = cmd || '';
  $('gate-cmd').hidden = !cmd;
  $('gate-btn').hidden = !retry;
  document.title = 'kestrel';
}
const stopped = retry => gate('kestrel has stopped', 'Start it again in a terminal:', 'kestrel gui', retry);
const noKey = why => gate('This page has no key', `${why} Press Enter in the terminal where kestrel runs and open the new address, or start kestrel again:`, 'kestrel gui');

async function login() {
  const m = /^#([ck])=([\w-]+)$/.exec(location.hash);
  if (location.hash) history.replaceState(null, '', location.pathname + location.search);
  if (m && m[1] === 'k') key = m[2];
  if (m && m[1] === 'c') {
    try {
      key = (await api('login', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ code: m[2] }) })).key;
    } catch (e) {
      if (!e.status) return stopped(true);
      if (!key) return noKey('The link works only once and for 2 minutes.');
    }
  }
  if (!key) return noKey('kestrel can run commands on this laptop, so the page needs a key.');
  sessionStorage.setItem('key', key);
  listen();
}

let listening = null;
async function listen() {
  listening?.abort();
  const mine = listening = new AbortController();
  for (let tries = 0; !ended && listening === mine;) {
    try {
      const r = await fetch('/api/events', { headers: { 'X-Kestrel-Key': key }, signal: mine.signal });
      if (r.status === 401) {
        sessionStorage.removeItem('key');
        return noKey('The key is not right, it may be from an earlier start.');
      }
      if (!r.ok) throw new Error(r.status);
      await readEvents(r.body.getReader(), () => { tries = 0; });
    } catch { /* gone, or never there */ }
    if (ended || listening !== mine) return;
    if (S.stopping) return stopped(false);
    if (++tries > 6) return stopped(true);
    $('offline').hidden = false;
    $('offline').textContent = 'The connection to kestrel is gone. Trying again…';
    await new Promise(ok => setTimeout(ok, Math.min(8000, 250 * 2 ** tries)));
  }
}

/** Messages can be split anywhere, also inside a character. */
async function readEvents(reader, good) {
  const dec = new TextDecoder();
  let buf = '';
  for (;;) {
    const { done, value } = await reader.read();
    if (done) return;
    buf += dec.decode(value, { stream: true });
    let end;
    while ((end = /\r?\n\r?\n/.exec(buf))) {
      const data = buf.slice(0, end.index).split(/\r?\n/).filter(l => l.startsWith('data:')).map(l => l.slice(5).trimStart()).join('\n');
      buf = buf.slice(end.index + end[0].length);
      if (!data) continue;
      good();
      try { onMessage(JSON.parse(data)); } catch (e) { console.error('message from kestrel', e); }
    }
  }
}

// Each tab holds one connection and a browser allows about six. A tab that nobody sees lets go of it, but not while its
// title has something to tell.
let asleep = 0;
function sleepSoon() {
  clearTimeout(asleep);
  asleep = 0;
  if (document.hidden && !S.busy && !S.confirm && key && !ended) asleep = setTimeout(() => { listening?.abort(); listening = null; }, 60000);
}
document.addEventListener('visibilitychange', () => { sleepSoon(); if (!document.hidden && !listening && key && !ended && $('gate').hidden) listen(); });

let wantOpen = null;              // an `open` whose artifact is not in the list yet
function onMessage(m) {
  if (m.t === 'bye') { ended = true; return stopped(false); }
  if (m.t === 'open') { wantOpen = m.artifact; return openWanted(); }
  if (m.t === 'blocks') { readScroll(); setBlocks(m.from, m.blocks); return render({}); }
  if (m.t !== 'state') return;
  const { t, blocks, ...changed } = m;
  if (blocks) { gate(null); if ($('app').hidden) { $('app').hidden = false; fit(); input.focus(); } $('offline').hidden = true; }
  Object.assign(S, changed);
  if ('busy_secs' in changed || changed.busy) busyFrom = Date.now() - (S.busy_secs || 0) * 1000;
  if (blocks) setBlocks(0, blocks);
  render(changed, !!blocks);
}

const vm = () => S.mode !== 'chat';
const allTools = () => !vm() && S.tools === 'full';
const usable = () => !S.busy && !S.stopping;
let busyFrom = 0, busyTimer = 0;

function render(changed, first) {
  if (first || 'mode' in changed || 'tools' in changed) { document.body.classList.toggle('vm', vm()); document.body.classList.toggle('limited', !allTools()); showTab(tab); }
  layout();
  renderTop();
  renderWorking();
  if (first || 'confirm' in changed) renderConfirm();
  if (first || 'artifacts' in changed || 'mode' in changed || 'tor' in changed || 'tor_ready' in changed) { renderPanel(); openWanted(); showTor(); }
  if (!first && changed.busy === false) {
    refreshSide();
    const b = slots.at(-1)?.b;
    $('live').textContent = b?.k === 'answer' ? 'The answer is ready.' : b?.k === 'error' ? b.text : 'Finished.';
  } else if (first) refreshSide();
  if (S.stopping) { $('offline').hidden = false; $('offline').textContent = 'kestrel is closing…'; }
  title();
  if (document.hidden && ('busy' in changed || 'confirm' in changed || first)) sleepSoon();
  toBottom();
}

function title() {
  document.title = S.confirm ? 'Your OK is needed: kestrel' : S.switching ? 'Starting a model: kestrel' : S.busy ? 'Working: kestrel' : 'kestrel';
}

// ---------------------------------------------------------------- chat

let slots = [];                   // one per block: {b, el, id}
let nextId = 1;
const log = $('log');
const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);

function setBlocks(from, list) {
  if (from > slots.length) return;           // right after connecting a change can come twice; the next message repairs it
  if (from === 0 && slots.length && list.length) {
    // The oldest blocks fall away in a long chat: the rest keeps its elements.
    const d = slots.findIndex(s => same(s.b, list[0]));
    if (d > 0 && d + list.length >= slots.length) slots.splice(0, d);
    else if (d < 0 && slots[0].b.k !== list[0].k) follow = true;     // another chat
  }
  list.forEach((b, i) => {
    const s = slots[from + i];
    if (!s) slots[from + i] = { b, id: nextId++ };
    else if (s.b.k !== b.k) slots[from + i] = { b, id: nextId++ };
    else if (!same(s.b, b)) { const old = s.b; s.b = b; if (s.el) update(s, old); }
  });
  slots.length = from + list.length;
}

const WORK = new Set(['stage', 'step', 'log', 'thinking']);
const groups = new Map();         // first slot id -> fold of steps
const cards = new Map();          // id of the user slot -> row of cards
const cardAt = new Map();         // artifact id -> id of the user slot, for those without a step

/** What stands in the chat, in order. Elements that stay are not moved, so the reader's place and selection stay, too. */
function layout() {
  const want = [], live = new Set();
  let turn = 0, made = [];
  const lastTurn = slots.findLast(s => s.b.k === 'user')?.id || 0;
  const inSteps = new Set(slots.map(s => s.b.artifact).filter(Boolean));
  const shown = S.artifacts.filter(a => a.path && a.kind !== 'webpage');
  for (const a of shown) if (!cardAt.has(a.id)) cardAt.set(a.id, lastTurn);
  const endTurn = () => {
    const ids = new Set([...made, ...shown.filter(a => !inSteps.has(a.id) && cardAt.get(a.id) === turn).map(a => a.id)]);
    const list = shown.filter(a => ids.has(a.id));
    const pages = turn === lastTurn ? webpages() : [];
    if (list.length || pages.length) { want.push(cardRow(turn, list, pages)); live.add(turn); }
    made = [];
  };
  for (let i = 0; i < slots.length;) {
    const s = slots[i];
    if (s.b.k === 'user') { endTurn(); turn = s.id; }
    let end = i + 1;
    if (WORK.has(s.b.k)) {
      while (end < slots.length && WORK.has(slots[end].b.k)) end++;
      const part = slots.slice(i, end);
      for (const p of part) if (p.b.artifact) made.push(p.b.artifact);
      if (part.length > 1) {
        const next = slots.slice(end).find(x => x.b.k === 'answer' || x.b.k === 'user');
        want.push(workGroup(part, end === slots.length && S.busy, next?.b.k === 'answer'));
        live.add(s.id);
        i = end;
        continue;
      }
    }
    want.push(s.el || view(s));
    if (s.b.k === 'answer') s.el.classList.toggle('live', !!S.busy && end === slots.length);
    i = end;
  }
  endTurn();
  for (const m of [groups, cards]) for (const id of m.keys()) if (!live.has(id)) m.delete(id);
  for (const id of cardAt.keys()) if (!S.artifacts.some(a => a.id === id)) cardAt.delete(id);
  const keep = new Set(want);
  for (const c of [...log.children]) if (!keep.has(c)) c.remove();
  let at = log.firstChild;
  for (const e of want) if (e === at) at = at.nextSibling; else log.insertBefore(e, at);
  const undoable = slots.findLast(s => s.b.k === 'diff');
  for (const s of slots) if (s.b.k === 'diff') s.el.querySelector('.undo').hidden = !(s === undoable && S.undo > 0 && allTools());
  hello();
}

/** A fold whose content exists only while it is open. */
function fold(cls, fill) {
  const body = h('div.in');
  const sum = h('summary');
  const d = h('details.' + cls, {}, sum, body);
  d.set = open => { d.open = open; if (open) fill(body); else body.replaceChildren(); };
  sum.onclick = e => { e.preventDefault(); d.touched = true; d.set(!d.open); };
  return d;
}

function workGroup(part, running, answered) {
  const id = part[0].id;
  let g = groups.get(id);
  if (!g) {
    g = fold('work', body => {
      const rows = g.slots.map(s => s.el || view(s));
      for (const c of [...body.children]) if (!rows.includes(c)) c.remove();
      rows.forEach((r, i) => { if (body.children[i] !== r) body.insertBefore(r, body.children[i] || null); });
    });
    groups.set(id, g);
  }
  g.slots = part;
  const n = k => part.filter(s => s.b.k === k).length;
  const failed = part.filter(s => s.b.ok === false || s.b.state === 'failed').length;
  const secs = part.reduce((t, s) => t + (s.b.secs || 0), 0);
  const text = [n('stage') && plural(n('stage'), 'stage'), n('step') && plural(n('step'), 'step'), failed && `${failed} failed`, secs >= 1 && `${Math.round(secs)} s of thinking`].filter(Boolean).join(', ') || 'Progress';
  g.firstChild.replaceChildren(running ? 'Working: ' + text : text);
  g.classList.toggle('running', running);
  const open = g.touched ? g.open : !answered || holdsSelection(g);
  if (open !== g.open || open) g.set(open);
  if (!open) for (const s of part) s.el = null;
  return g;
}

function holdsSelection(e) {
  const s = getSelection();
  return !!s && !s.isCollapsed && e.contains(s.anchorNode);
}

function view(s) {
  const b = s.b;
  switch (b.k) {
    case 'user': s.el = h('div.user', {}, b.text); break;
    case 'stage': case 'step': case 'log': s.el = h('div'); update(s); break;
    case 'thinking': {
      const f = fold('think', body => { if (body.firstChild) grow(body.firstChild, s.b.text); else body.append(document.createTextNode(s.b.text)); });
      s.el = f;
      if (allThinking) f.set(true);
      update(s);
      break;
    }
    case 'answer': s.el = h('article.answer', {}, h('div.md')); update(s); break;
    case 'diff': s.el = h('section.diff'); update(s); break;
    case 'error': s.el = h('div.error', {}, b.text); break;
    default: s.el = h('div.note', {}, b.text); if (/\S {2,}\S/.test(b.text)) s.el.classList.add('columns');
  }
  return s.el;
}

const STAGE = { running: 'running', done: 'done', failed: 'failed', stopped: 'stopped' };
function update(s, old) {
  const { b, el } = s;
  if (b.k === 'stage') {
    const st = STAGE[b.state] || 'running';
    el.className = 'step stage ' + st;
    el.replaceChildren(h('span', {}, b.label), h('i', {}, st === 'done' ? '' : st));
  } else if (b.k === 'step') {
    el.className = 'step' + (b.ok === false ? ' failed' : '');
    el.title = b.text;
    el.replaceChildren(h('span', {}, b.text), h('i', {}, b.ok === false ? 'failed' : ''));
  } else if (b.k === 'log') {
    el.className = 'step log';
    el.replaceChildren(h('span', {}, b.text));
  } else if (b.k === 'thinking') {
    el.firstChild.textContent = b.secs == null ? 'Thinking…' : `Thought for ${Math.max(1, Math.round(b.secs))} s`;
    if (el.open) el.set(true);
  } else if (b.k === 'answer') {
    if (b.html !== old?.html || !!b.md !== !!old?.md) morph(el.firstChild, fromServer(b.html, b.md != null));
    if (b.md != null && !el.querySelector('.after')) el.append(h('div.after', {}, h('button.btn', { onclick: e => copy(s.b.md, 'the answer', e.currentTarget) }, 'Copy answer')));
  } else if (b.k === 'diff') diffView(el, b.text);
  else el.textContent = b.text;
}

function grow(node, text) {
  if (text.startsWith(node.data)) { if (text.length > node.data.length) node.appendData(text.slice(node.data.length)); } else node.data = text;
}

/** HTML of html.rs, with a bar on code blocks, a frame for wide tables, and addresses that can be used by keyboard. */
function fromServer(html, done) {
  const t = document.createElement('template');
  t.innerHTML = html;
  const root = t.content;
  for (const pre of root.querySelectorAll('pre')) {
    const lang = (pre.dataset.lang || '').toLowerCase();
    const box = h('div.code'), code = pre.querySelector('code') || pre;
    pre.replaceWith(box);
    const canShow = ['html', 'svg', 'markdown', 'md', 'htm'].includes(lang);
    box.append(h('div.bar', {}, h('span', {}, lang || 'text'), done && canShow && h('button.btn.preview', { 'data-act': 'preview', 'data-lang': lang }, 'Preview'), h('button.btn', { 'data-act': 'code' }, 'Copy')), pre);
    pre.tabIndex = 0;
    if (done) paint(code, lang);
  }
  for (const tb of root.querySelectorAll('table')) {
    let box = tb.closest('.table');
    if (!box) { box = h('div.table'); tb.replaceWith(box); box.append(tb); }
    box.tabIndex = 0;
  }
  for (const a of root.querySelectorAll('.address')) { a.setAttribute('role', 'button'); a.tabIndex = 0; a.dataset.act = 'address'; a.title = 'Show this page, or copy its address'; }
  return root;
}

/** Makes `old` equal to `neu` and touches only what differs, so a selection in a growing answer stays. */
function morph(old, neu) {
  let a = old.firstChild, b = neu.firstChild;
  while (b) {
    const nb = b.nextSibling;
    if (!a) old.append(b);
    else {
      const na = a.nextSibling;
      if (a.nodeName !== b.nodeName || (a.nodeType === 1 && !sameTag(a, b))) a.replaceWith(b);
      else if (a.nodeType === 3) grow(a, b.data);
      else if (!a.isEqualNode(b)) morph(a, b);
      a = na;
    }
    b = nb;
  }
  while (a) { const na = a.nextSibling; a.remove(); a = na; }
}
const sameTag = (a, b) => a.attributes.length === b.attributes.length && [...b.attributes].every(x => a.getAttribute(x.name) === x.value);

const WORDS = 'if else elif for while do done then fi case esac switch break continue return function fn def class struct enum impl trait pub let mut const var static import from use include in of not and or new try except catch finally with as async await yield lambda match void int float double char bool long unsigned true false null None True False self this echo export local';
const HASH = /^(py|python|sh|bash|zsh|fish|shell|console|yaml|yml|toml|rb|ruby|make|makefile|cmake|conf|ini|r|perl|dockerfile|julia)$/;
const MARKUP = /^(html|htm|xml|svg|vue)$/;
const TEXT = /^(|text|txt|markdown|md|csv|log|output|diff)$/;
const STR = /("(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'|`(?:\\.|[^`\\])*`)/.source;

/** Quiet colours for comments, strings, numbers and key words. Not a parser. */
function paint(el, lang) {
  const text = el.textContent;
  if (TEXT.test(lang) || text.length > 60000 || el.childElementCount) return;
  const rest = `\\b(\\d[\\w.]*)\\b|\\b(${WORDS.replaceAll(' ', '|')})\\b`;
  const re = MARKUP.test(lang) ? new RegExp(`(<!--[\\s\\S]*?-->|/\\*[\\s\\S]*?\\*/)|${STR}|(&\\w+;)|(</?[\\w-]+|/?>)`, 'g')
    : new RegExp(`(${HASH.test(lang) ? '(?<![\\w$])#.*' : '//.*|/\\*[\\s\\S]*?\\*/|^\\s*#\\w+'})|${STR}|${rest}`, 'gm');
  const out = [];
  let at = 0;
  for (const m of text.matchAll(re)) {
    out.push(text.slice(at, m.index), h('span.' + (m[1] ? 'c-note' : m[2] ? 'c-str' : m[3] ? 'c-num' : 'c-key'), {}, m[0]));
    at = m.index + m[0].length;
  }
  out.push(text.slice(at));
  el.replaceChildren(...out.filter(x => x !== ''));
}

function diffView(el, text) {
  const lines = text.replace(/\n$/, '').split('\n');
  const names = lines.filter(l => l.startsWith('+++ ')).map(l => l.slice(4).replace(/^b\//, '').split('\t')[0]);
  const plus = lines.filter(l => l[0] === '+' && !l.startsWith('+++ ')).length;
  const minus = lines.filter(l => l[0] === '-' && !l.startsWith('--- ')).length;
  const cls = l => /^(---|\+\+\+) /.test(l) ? 'name' : l[0] === '+' ? 'add' : l[0] === '-' ? 'del' : l[0] === '@' ? 'at' : 'ctx';
  el.replaceChildren(
    h('div.bar', {}, h('span', {}, names.length ? names.join(', ') : 'Changes'), h('span.add', { 'aria-label': plural(plus, 'line') + ' added' }, '+' + plus), h('span.del', { 'aria-label': plural(minus, 'line') + ' removed' }, '−' + minus),
      h('span.gap'), h('button.btn.undo', { onclick: () => run('/undo') }, 'Undo last change')),
    h('pre', { tabIndex: 0 }, ...lines.filter(l => names.length !== 1 || !/^(---|\+\+\+) /.test(l)).map(l => h('div.' + cls(l), {}, l || ' '))));
}

const KIND = { html: 'Web page', svg: 'Drawing', image: 'Picture', pdf: 'PDF', markdown: 'Document', code: 'Code', text: 'Text', csv: 'Table', audio: 'Sound', video: 'Video', server: 'Running site', webpage: 'Page' };
const size = n => n < 1000 ? plural(n, 'byte') : n < 1e6 ? `${Math.round(n / 1000)} KB` : `${(n / 1e6).toFixed(1)} MB`;

function cardRow(turn, list, pages) {
  let row = cards.get(turn);
  if (!row) cards.set(turn, row = h('div.cards'));
  const now = JSON.stringify([list, pages.length, S.mode]);
  if (row.now === now) return row;
  row.now = now;
  row.replaceChildren(...list.map(a => h('button.card', { onclick: () => openArtifact(a.id, true) },
    h('b', {}, a.name), h('span', {}, `${KIND[a.kind] || a.kind}${a.versions > 1 ? `, version ${a.versions}` : ''}${a.size ? `, ${size(a.size)}` : ''}`), h('i', {}, 'Open'))));
  if (pages.length) row.append(h('button.card', { onclick: () => openPages() }, h('b', {}, plural(pages.length, 'page') + ' read'), h('span', {}, 'As text, the way the VM saw them'), h('i', {}, 'Show list')));
  return row;
}

const HELLO = {
  chat: ['What should Qwen do?', 'It can read and change files, run commands and search the web on this laptop.', ['What takes the most space in my home folder?', 'Make a web page that shows how an RC low-pass filter works', 'Search the web: which news is there about KiCad?']],
  vm: ['What should Qwen find out?', 'It searches from a throwaway virtual machine. It cannot see this laptop, and nothing is saved to memory.', ['Which newspapers run a SecureDrop page?', 'How do onion services work?']],
};
function hello() {
  const show = !slots.some(s => s.b.k === 'user' || s.b.k === 'answer');
  const kind = show ? vm() ? 'vm' : 'chat' : '';
  const el = $('hello');
  if (el.dataset.kind === kind) return;
  el.dataset.kind = kind;
  if (!show) return el.replaceChildren();
  const [head, text, ideas] = HELLO[kind];
  const mark = h('span.mark.big', { 'aria-hidden': 'true' });
  mark.append($('bird').content.cloneNode(true));
  el.replaceChildren(mark, h('h1', {}, head), h('p', {}, text), h('ul', {}, ...ideas.map(t => h('li', {}, h('button', { onclick: () => setInput(t) }, t)))));
}

log.addEventListener('click', e => useInChat(e, e.target));
log.addEventListener('keydown', e => { if ((e.key === 'Enter' || e.key === ' ') && e.target.dataset?.act === 'address') { e.preventDefault(); useInChat(e, e.target); } });
async function useInChat(e, target) {
  const b = target.closest?.('[data-act]');
  if (!b) return;
  if (b.dataset.act === 'address') return useAddress(b.textContent.trim(), b);
  const code = b.closest('.code').querySelector('pre').textContent;
  if (b.dataset.act === 'code') return copy(code.replace(/\n$/, ''), 'the code', b);
  const r = await act({ do: 'snippet', lang: b.dataset.lang, text: code });
  if (r) { wantOpen = r.id; openWanted(true); }
}
/** Never a link: the normal browser would open it from the user's real address. */
function useAddress(address, el) {
  const a = webpages().find(p => p.path === address);
  const items = [a && { name: 'Show the text', note: 'As the VM read it', run: () => openArtifact(a.id, true) },
    torReady() && { name: 'Open in Tor', note: 'In a Tor Browser of its own, inside a throwaway VM', run: () => openInTor(address) },
    { name: 'Copy address', run: () => copy(address, 'the address') }].filter(Boolean);
  if (items.length > 1 && !$('box').open) openMenu(el, items); else items.at(-1).run();
}
const torReady = () => vm() && S.tor_ready === true;
let wantTor = false;              // opened by the user here, but not in the state yet
function showTor() { if (wantTor && S.tor) { wantTor = false; art = 'tor'; showPanel(true); } }
async function openInTor(url) {
  if (!await question('Open in Tor?', `${url}\n\nThis opens the real page in a Tor Browser in its own throwaway VM. It starts without pictures and scripts. If you turn pictures on, nothing filters them. Qwen does not see this window, and nothing of it is saved.`, 'Open in Tor')) return;
  showPanel(true);                  // for its size
  wantTor = !!await torOpen(url, false, false);
  showTor();
}
function torOpen(url, pictures, scripts) {
  const st = $('stage');
  return act({ do: 'tor_open', url, pictures, scripts, width: Math.max(640, st.clientWidth - 16), height: Math.max(480, st.clientHeight - 16) });
}

let allThinking = false;
function toggleThinking() {
  allThinking = !allThinking;
  for (const s of slots) if (s.b.k === 'thinking') {
    if (!s.el || !s.el.isConnected) { if (!allThinking) continue; const g = [...groups.values()].find(x => x.slots.includes(s)); if (g) { g.touched = true; g.set(true); } }
    s.el?.set(allThinking);
  }
  say(allThinking ? 'Thinking is shown.' : 'Thinking is hidden.');
  toBottom();
}

// ---------------------------------------------------------------- scrolling

const scroller = $('scroll');
let follow = true, lastTop = 0;
const below = () => scroller.scrollHeight - scroller.clientHeight - scroller.scrollTop;
/** Also called before a message changes the chat: the scroll event can come after it. */
function readScroll() {
  if (below() < 8) follow = true;
  else if (scroller.scrollTop < lastTop - 1) follow = false;
  lastTop = scroller.scrollTop;
}
scroller.addEventListener('scroll', () => {
  readScroll();
  $('jump').hidden = follow || below() < 80;
}, { passive: true });
function toBottom() {
  if (follow) { scroller.scrollTop = scroller.scrollHeight; lastTop = scroller.scrollTop; }
  $('jump').hidden = follow || below() < 80;
}
$('jump').onclick = () => { follow = true; toBottom(); $('input').focus(); };
new ResizeObserver(() => { fit(); toBottom(); }).observe(scroller);

// ---------------------------------------------------------------- top bar and status

const MODES = {
  chat: ['Laptop', 'full access to this laptop', 'Files, commands, the web and deep research. Never the dark web.'],
  auto: ['VM', 'no access to this laptop', 'Picks web or dark web for each question, in a throwaway VM.'],
  direct: ['VM, no search', 'no access to this laptop', 'Answers from what the model knows. Searches nothing.'],
  web: ['VM, web', 'no access to this laptop', 'Researches the normal web from a throwaway VM.'],
  dark: ['Dark web VM', 'no access to this laptop', 'Researches the dark web through Tor, in a throwaway VM.'],
};
const THINK = { auto: 'Picks by question', off: 'Answers at once', low: 'A short look first', normal: 'For most work', high: 'For hard questions, takes longer' };
const DEPTH = { auto: 'Picks by question', plain: 'One quick search', short: 'A few sources', deep: 'Many sources and a second look, takes minutes' };
const cap = s => s ? s[0].toUpperCase() + s.slice(1) : '';

function renderTop() {
  const m = MODES[S.mode] || [S.mode, '', ''];
  $('mode-name').textContent = m[0];
  $('mode-note').textContent = vm() ? m[1] : S.tools === 'full' ? m[1] : 'with limited tools';
  $('mode-icon').setAttribute('href', vm() ? '#i-vm' : '#i-laptop');
  $('model-name').textContent = S.switching ? `starting ${S.switching}…` : S.no_model ? 'none' : S.model;
  $('think-name').textContent = cap(S.think);
  $('depth-name').textContent = cap(S.profile);
  $('model-btn').title = 'Model: ' + (S.no_model ? 'none' : S.model);
  $('think-btn').title = 'Thinking: ' + S.think;
  $('depth-btn').title = 'Research depth: ' + S.profile;
  const n = S.artifacts.length;
  $('made-n').textContent = n || '';
  $('panel-btn').setAttribute('aria-label', vm() ? `Pages read: ${n}` : `What Qwen made: ${plural(n, 'file')}`);
  $('panel-btn').title = (vm() ? 'Pages read' : 'What Qwen made') + ' (Alt+P)';
  $('input').placeholder = vm() ? 'Ask, and Qwen searches from the VM' : S.tools === 'full' ? 'Ask, or say what to do on this laptop' : 'Ask anything';
  $('attach').hidden = !allTools();
  const c = S.context;
  $('st-ctx').hidden = !c?.limit;
  if (c?.limit) {
    const k = v => v < 1000 ? v : Math.round(v / 1000) + 'k';
    $('ctx').value = c.used / c.limit;
    $('ctx-text').textContent = `Context ${k(c.used)} of ${k(c.limit)}`;
    $('st-ctx').title = 'How much of this chat the model still has in view. "Compact" in the menu makes room.';
  }
  $('st-speed').textContent = S.speed ? `${Math.round(S.speed)} tokens/s` : '';
  $('st-desk').textContent = S.computer_use ? 'Computer use on' : '';
  $('st-tools').textContent = { readonly: 'Only reads files', web: 'Web only, no files', none: 'No tools' }[S.tools] || '';
  $('st-warn').textContent = S.switching ? '' : S.no_model ? 'No model is running. Choose one at the top.' : S.engine_ok === false ? 'The model does not answer.' : '';
}

function renderWorking() {
  const on = !!S.busy;
  $('working').hidden = !on;
  $('stop').hidden = !on || !!S.switching;
  $('send').hidden = on && !S.switching;
  $('send').disabled = on;
  $('working-stop').hidden = !S.switching;
  $('working-stop').textContent = 'Cancel';
  clearInterval(busyTimer);
  if (!on) return;
  const tick = () => {
    const s = Math.max(0, Math.floor((Date.now() - busyFrom) / 1000));
    const time = s < 60 ? `${s} s` : `${Math.floor(s / 60)} min ${s % 60} s`;
    $('working-text').textContent = S.switching ? `Starting ${S.switching}, ${time}. The chat stays.` : S.confirm ? 'Waiting for your OK' : `Working, ${time}`;
  };
  tick();
  busyTimer = setInterval(tick, 1000);
}
$('stop').onclick = $('working-stop').onclick = () => act({ do: 'stop' });

// ---------------------------------------------------------------- menus

let menuBtn = null;
/** items: {name, note, on, run, off, head, bad} */
function openMenu(btn, items) {
  const again = menuBtn === btn;
  closeMenu();
  if (again) return;
  menuBtn = btn;
  btn.setAttribute('aria-expanded', 'true');
  fillMenu(items);
}
function fillMenu(all) {
  const items = all.filter(Boolean);
  const m = $('menu');
  const radio = items.some(i => 'on' in i);
  m.replaceChildren(...items.map(i => i.head ? h('div.head', {}, i.head) : h('button' + (i.on ? '.on' : '') + (i.bad ? '.bad' : ''), {
    role: radio ? 'menuitemradio' : 'menuitem', 'aria-checked': radio ? String(!!i.on) : null, 'aria-disabled': i.off ? 'true' : null, tabIndex: -1,
    onclick: () => { if (i.off) return; const b = menuBtn; closeMenu(); b?.focus(); i.run(); },
  }, h('b', {}, i.name), i.note && h('span', {}, i.note))));
  m.hidden = false;
  const r = menuBtn.getBoundingClientRect(), up = r.bottom > innerHeight * 0.6;      // low on the page it opens upwards
  m.style.top = up ? '' : r.bottom + 6 + 'px';
  m.style.bottom = up ? innerHeight - r.top + 6 + 'px' : '';
  m.style.left = Math.max(8, Math.min(r.left, innerWidth - m.offsetWidth - 8)) + 'px';
  m.style.maxHeight = (up ? r.top : innerHeight - r.bottom) - 20 + 'px';
  (m.querySelector('.on') || m.querySelector('button'))?.focus();
}
function closeMenu() {
  if (!menuBtn) return;
  menuBtn.setAttribute('aria-expanded', 'false');
  menuBtn = null;
  $('menu').hidden = true;
}
$('menu').addEventListener('keydown', e => {
  const all = [...$('menu').querySelectorAll('button')], at = all.indexOf(document.activeElement);
  const to = { ArrowDown: at + 1, ArrowUp: at - 1, Home: 0, End: all.length - 1 }[e.key];
  if (to !== undefined) { e.preventDefault(); all.at(to % all.length)?.focus(); }
  if (e.key === 'Tab') { const b = menuBtn; closeMenu(); b?.focus(); }
});
document.addEventListener('pointerdown', e => { if (menuBtn && !$('menu').contains(e.target) && !menuBtn.contains(e.target)) closeMenu(); });
addEventListener('blur', () => { if (document.activeElement?.tagName === 'IFRAME') closeMenu(); });

const wait = () => S.busy && { head: 'Qwen is working. Stop it or wait to change this.' };
const choices = (cmd, now, set) => Object.entries(set).map(([k, note]) => ({ name: cap(k), note, on: k === now, off: S.busy, run: () => k !== now && run(`/${cmd} ${k}`) }));

$('mode-btn').onclick = () => openMenu($('mode-btn'), [wait(),
  ...Object.entries(MODES).map(([k, m]) => ({ name: k === 'auto' ? 'VM, picks by itself' : m[0], note: k === 'chat' ? 'Full access to this laptop: files, commands, the web, deep research. Never the dark web.' : m[2], on: S.mode === k, off: S.busy || (k !== 'chat' && S.tools !== 'full'), run: () => setMode(k) })),
  S.tools !== 'full' && { head: 'Started with --tools, which works in laptop mode only.' }]);
$('think-btn').onclick = () => openMenu($('think-btn'), [wait(), vm() && { head: 'Used in laptop mode only. The VM has its own setting.' }, ...choices('think', S.think, THINK)]);
$('depth-btn').onclick = () => openMenu($('depth-btn'), [wait(), { head: 'How deep Qwen researches' }, ...choices('profile', S.profile, DEPTH)]);
$('model-btn').onclick = async () => {
  openMenu($('model-btn'), [{ head: 'Reading the list…' }]);
  if (!menuBtn) return;
  let d;
  try { d = await get('models'); } catch (e) { d = { models: [], skipped: [], error: e.message }; }
  if (menuBtn !== $('model-btn')) return;
  fillMenu([wait(), d.error && { head: d.error },
    ...d.models.map(m => ({ name: m.name + (m.name === d.default ? ' (default)' : ''), note: [m.description, m.server && 'Laptop mode only.'].filter(Boolean).join(' '), on: !S.no_model && m.name === S.model, off: S.busy || (m.server && ['auto', 'direct', 'dark'].includes(S.mode)), run: () => (S.no_model || m.name !== S.model) && run('/model ' + m.name) })),
    ...(d.skipped || []).map(m => ({ name: m.name, note: 'Cannot be used: ' + m.why, off: true })),
    { head: 'Changing takes a while. The chat stays.' }]);
};

$('more-btn').onclick = () => openMenu($('more-btn'), [
  { name: 'Copy the last answer', run: copyLast },
  !vm() && { name: 'Hand over to a cloud AI', note: 'This chat as one text, without what looks like a password', off: S.busy, run: handoff },
  { name: 'Compact', note: 'Sum up the older part of this chat to make room', off: S.busy, run: () => run('/compact') },
  !vm() && { name: 'Show the last file changes', off: S.busy, run: () => run('/diff') },
  { name: allThinking ? 'Hide all thinking' : 'Show all thinking', run: toggleThinking },
  { name: 'Status', run: status },
  { name: 'Commands and keys', run: help },
  { name: 'Colours: ' + { auto: 'as the system', light: 'light', dark: 'dark' }[kept('theme') || 'auto'], note: 'Click to change', run: () => { const o = ['auto', 'light', 'dark']; setTheme(o[(o.indexOf(kept('theme') || 'auto') + 1) % 3]); $('more-btn').click(); } },
  { name: 'Quit kestrel', bad: true, run: quit }]);

async function setMode(to) {
  const from = S.mode;
  if (to === from) return;
  if ((from === 'chat') !== (to === 'chat')) {
    const ok = await question(to === 'chat' ? 'Go back to the laptop?' : 'Leave the laptop?',
      to === 'chat' ? 'This starts a new chat. What was found in the VM does not come along, because Qwen can run commands here.' : 'This starts a new chat. What was said here does not come along, and Qwen cannot see this laptop from the VM.',
      'Start a new chat');
    if (!ok) return;
    // From the laptop, /mode web stays there, because laptop mode searches the web itself. So first into the VM.
    if (from === 'chat' && to === 'web' && (!await run('/mode auto') || !await until(() => S.mode === 'auto'))) return;
  }
  run('/mode ' + to);
}
async function until(ok) {
  for (let i = 0; i < 40 && !ok(); i++) await new Promise(r => setTimeout(r, 50));
  return ok();
}

function copyLast() {
  const a = slots.findLast(s => s.b.k === 'answer' && s.b.md);
  if (a) copy(a.b.md, 'the last answer'); else say('There is no answer to copy yet.', true);
}
async function handoff() {
  const q = await question('Hand over to a cloud AI', 'kestrel copies this chat as one text and saves it. Passwords and keys that it recognises are left out. Read it before you paste it somewhere.', 'Copy the text', { ask: 'What should the other AI answer? (optional)' });
  if (q !== null) run(('/handoff ' + q).trim());
}
async function status() {
  try {
    const { text } = await get('status');
    dialog('Status', [h('dl', {}, ...text.split(' | ').flatMap(p => { const i = p.indexOf('='); return i < 0 ? [h('dt', {}, p), h('dd')] : [h('dt', {}, p.slice(0, i)), h('dd', {}, p.slice(i + 1))]; }))]);
  } catch (e) { say(e.message, true); }
}
async function quit() {
  if (await question('Quit kestrel?', 'This stops kestrel and the model that it started. Closing only this tab leaves it running.', 'Quit')) act({ do: 'quit' });
}
function help() {
  const keys = [['Enter', 'Send'], ['Shift+Enter, Alt+Enter', 'New line'], ['Esc', 'Stop, or close what is open'], ['Up in an empty box', 'Earlier questions'], ['PgUp, PgDn', 'Scroll the chat'], ['Alt+N', 'New chat'], ['Alt+S', 'Sidebar'], ['Alt+P', 'Side panel'], ['Alt+T', 'Show or hide thinking']];
  dialog('Commands and keys', [h('h3', {}, 'Keys'), h('dl', {}, ...keys.flatMap(([k, t]) => [h('dt', {}, k), h('dd', {}, t)])),
    h('h3', {}, 'Commands'), h('dl', {}, ...COMMANDS.flatMap(c => [h('dt', {}, '/' + c[0] + (c[1] ? ' ' + c[1] : '')), h('dd', {}, c[2])])),
    h('p', {}, '@path puts a file into the question. @path:10-20 takes only these lines.')], [], 'wide');
}

// ---------------------------------------------------------------- dialogs

function dialog(head, body, foot = [], cls = '') {
  const d = $('box');
  if (d.open) d.close();
  d.className = cls;
  $('box-title').textContent = head;
  $('box-body').replaceChildren(...body);
  $('box-foot').replaceChildren(...foot, h('button.btn', { onclick: () => d.close() }, foot.length ? 'Cancel' : 'Close'));
  if (!S.confirm) d.showModal();
  return d;
}
/** With `ask`: the text or null. Else true or false. */
function question(head, text, yes, { ask, need } = {}) {
  return new Promise(done => {
    const input = ask && h('input', { type: 'text', 'aria-label': ask, placeholder: ask });
    let result = ask ? null : false;
    const ok = () => { if (need && !input.value.trim()) return input.focus(); result = ask ? input.value.trim() : true; d.close(); };
    const d = dialog(head, [h('p', {}, text), input].filter(Boolean), [h('button.btn.main', { onclick: ok }, yes)]);
    if (input) { input.onkeydown = e => { if (e.key === 'Enter') { e.preventDefault(); ok(); } }; input.focus(); }
    d.addEventListener('close', () => done(result), { once: true });
  });
}
$('box').addEventListener('click', e => { if (e.target === $('box')) $('box').close(); });

// The question of kestrel. It must be read and answered on purpose: nothing that was typed for the input may answer it.
const ask = $('ask');
let askId = null, askFrom = 0, askTimer = 0;
const QUIET = 800;

function renderConfirm() {
  const c = S.confirm;
  if (!c) { askId = null; clearTimeout(askTimer); if (ask.open) { ask.close(); $('input').focus(); } return; }
  if (c.id === askId && ask.open) return;
  askId = c.id;
  closeMenu();
  closePicker();
  if ($('box').open) $('box').close();
  // "why\ntool\n  name: value…": each value in its own box, so its line breaks can be shown and cannot pose as another line.
  const lines = c.text.replace(/\s+$/, '').split('\n');
  const args = lines.slice(2).map(l => /^ {2}([\w.-]{1,60}): (.*)$/.exec(l));
  const tool = lines.length > 2 && /^[\w.:-]+$/.test(lines[1]) && args.every(Boolean);
  $('ask-why').textContent = tool ? lines[0] : c.text;
  $('ask-args').replaceChildren(...(tool ? [h('p.tool', {}, 'Tool: ', h('b', {}, lines[1])), ...args.map(a => h('div', {}, h('b', {}, a[1]), h('pre', {}, unquote(a[2]))))] : []));
  $('ask-err').textContent = '';
  $('ask-no').disabled = false;
  if (!ask.open) ask.showModal();
  ask.querySelector('.body').scrollTop = 0;
  $('ask-no').focus();
  arm();
}
/** Only the breaks and quotes of a JSON text; every other code stays visible as it came. */
const unquote = v => /^".*"$/.test(v) ? v.slice(1, -1).replace(/\\([nt"\\/])/g, (_, c) => ({ n: '\n', t: '\t' }[c] || c)) : v;
function arm() {
  askFrom = Date.now();
  $('ask-yes').disabled = true;
  clearTimeout(askTimer);
  askTimer = setTimeout(() => { $('ask-yes').disabled = false; }, QUIET);
}
async function answer(yes) {
  if (askId === null || (yes && $('ask-yes').disabled)) return;
  const id = askId;
  $('ask-yes').disabled = $('ask-no').disabled = true;
  try { await post({ do: 'confirm', id, yes }); } catch (e) {
    if (askId !== id) return;
    $('ask-err').textContent = e.message;
    $('ask-no').disabled = false;
    $('ask-no').focus();
    arm();
  }
}
ask.addEventListener('keydown', e => {
  if (e.key === 'Escape') { e.preventDefault(); if (!e.repeat) answer(false); return; }
  if (['Tab', 'Shift', 'ArrowUp', 'ArrowDown', 'PageUp', 'PageDown', 'Home', 'End'].includes(e.key)) return;
  // Typing that was meant for the input: ignored, and the time starts again.
  const early = Date.now() - askFrom < QUIET;
  if (early || e.repeat || (e.key === 'Enter' && document.activeElement !== $('ask-no'))) e.preventDefault();
  if (early) arm();
});
ask.addEventListener('keyup', e => { if (e.key === ' ' && Date.now() - askFrom < QUIET) e.preventDefault(); });
ask.addEventListener('cancel', e => { e.preventDefault(); answer(false); });
ask.addEventListener('close', () => { if (S.confirm && askId !== null && $('gate').hidden) { askId = null; renderConfirm(); } });
$('ask-no').onclick = () => answer(false);
$('ask-yes').onclick = () => answer(true);

// ---------------------------------------------------------------- input

const input = $('input');
let files = [];                   // {name, image, upload, token, url, state}
let sent = JSON.parse(sessionStorage.getItem('sent') || '[]');
let back = -1;                    // place in the earlier questions
let sending = false;

function fit() {
  input.style.height = 'auto';
  input.style.height = Math.min(input.scrollHeight, innerHeight * 0.4) + 'px';
}
function setInput(t) {
  input.value = t;
  input.setSelectionRange(t.length, t.length);
  fit();
  input.focus();
  sessionStorage.setItem('draft', t);
}
input.addEventListener('input', () => { back = -1; fit(); sessionStorage.setItem('draft', input.value); if ($('say').classList.contains('bad')) say(''); pick(); });
input.addEventListener('click', pick);
input.addEventListener('blur', () => setTimeout(() => { if (document.activeElement !== input) closePicker(); }, 150));

$('composer').addEventListener('submit', e => { e.preventDefault(); submit(); });
$('composer').addEventListener('pointerdown', e => { if (e.target === e.currentTarget || e.target.className === 'row') { e.preventDefault(); input.focus(); } });

async function submit() {
  const text = input.value.trim();
  if (sending || (!text && !files.length)) return;
  if (S.busy) return say(S.switching ? 'Send it when the model is ready. Your text stays here.' : 'Qwen is still working. Your text stays here.');
  if (files.some(f => f.state === 'loading')) return say('A file is still on its way.');
  if (/^\/(quit|exit|q)$/i.test(text)) { setInput(''); return quit(); }
  const pic = files.find(f => f.image), rest = files.filter(f => !f.image).map(f => f.token).join(' ');
  if (pic && /^\/\w/.test(text)) return say('A command cannot take a picture. Remove one of them.', true);
  const whole = [text, rest].filter(Boolean).join(' ');
  sending = true;
  $('send').disabled = true;
  try {
    const r = await post(pic ? { do: 'see', image: pic.upload, question: whole } : { do: 'send', text: whole });
    if (text) { sent = [...sent.filter(t => t !== text), text].slice(-50); sessionStorage.setItem('sent', JSON.stringify(sent)); }
    if (input.value.trim() === text) setInput('');
    for (const f of files) if (f.url) URL.revokeObjectURL(f.url);
    files = [];
    showFiles();
    follow = true;
    toBottom();
    say(r.text || '');
  } catch (e) { say(`Not sent: ${e.message} Your text is still here.`, true); }
  sending = false;
  $('send').disabled = !!S.busy;
}

input.addEventListener('keydown', e => {
  if (e.isComposing) return;
  if (!$('picker').hidden && pickKey(e)) return;
  if (e.key === 'Enter') {
    if (e.altKey) { e.preventDefault(); input.setRangeText('\n', input.selectionStart, input.selectionEnd, 'end'); input.dispatchEvent(new Event('input')); }
    else if (!e.shiftKey) { e.preventDefault(); if (!e.repeat) submit(); }
  } else if ((e.key === 'ArrowUp' || e.key === 'ArrowDown') && !e.shiftKey && (back >= 0 || (e.key === 'ArrowUp' && !input.value))) {
    const from = sent.length ? sent : slots.filter(s => s.b.k === 'user').map(s => s.b.text);
    const to = back + (e.key === 'ArrowUp' ? 1 : -1);
    if (to >= from.length) return;
    e.preventDefault();
    setInput(to < 0 ? '' : from[from.length - 1 - to]);
    back = to;
  } else if (e.key === 'PageUp' || e.key === 'PageDown') { e.preventDefault(); scroller.scrollBy({ top: scroller.clientHeight * (e.key === 'PageUp' ? -0.85 : 0.85) }); }
});

// name, argument, what it does, what the page does itself ('fill': put it into the input), works in the VM modes
const COMMANDS = [
  ['mode', '', 'Laptop or VM: where Qwen works', () => $('mode-btn').click(), 1],
  ['model', '', 'Choose another model, the chat stays', () => $('model-btn').click(), 1],
  ['think', '', 'How much Qwen thinks', () => $('think-btn').click(), 1],
  ['profile', '', 'How deep research goes', () => $('depth-btn').click(), 1],
  ['clear', '', 'Start a new chat', () => newChat(), 1],
  ['resume', 'WORDS', 'Go on with a saved chat', () => openSide('chats')],
  ['open', '', 'Open the last result again'],
  ['copy', '', 'Copy the last answer', () => copyLast(), 1],
  ['copy code', '', 'Copy the last code block of the last answer'],
  ['see', 'QUESTION', 'Show Qwen the picture on the clipboard', 'fill'],
  ['diff', '', 'What the last turn changed in files'],
  ['undo', '', 'Take back the file changes of the last turn'],
  ['handoff', 'QUESTION', 'This chat as one text for a cloud AI', () => handoff()],
  ['memory', '', 'Saved notes', () => openSide('notes')],
  ['dossier', '', 'Kept answers with their sources', () => openSide('dossiers')],
  ['dossier save', 'NAME', 'Keep the last answer', () => saveDossier()],
  ['schedule', '', 'Tasks that run by themselves, and their results', () => openSide('tasks')],
  ['compact', '', 'Sum up the older part of this chat to make room', null, 1],
  ['status', '', 'Settings and free memory', () => status(), 1],
  ['help', '', 'All commands and keys', () => help(), 1],
  ['quit', '', 'Stop kestrel and the model', () => quit(), 1],
];

let picks = [], picked = 0, pickNo = 0, pickSpan = null;
async function pick() {
  const no = ++pickNo, at = input.selectionStart, before = input.value.slice(0, at);
  if (/^\/[\w ]*$/.test(before) && at === input.value.length) {
    const q = before.slice(1).toLowerCase();
    const list = COMMANDS.filter(c => c[0].startsWith(q) && (c[4] || !vm()));
    return showPicks(list.map(c => ({ name: '/' + c[0], arg: c[1], note: c[2], use: () => useCommand(c) })), 'Commands');
  }
  const m = /(?:^|\s)@([^\s"]*|"[^"\n]*)$/.exec(before);
  if (!m || !allTools()) return closePicker();
  await new Promise(r => setTimeout(r, 90));
  if (no !== pickNo) return;
  let d;
  try { d = await get('files', { q: m[1].replace(/^"/, '') }); } catch { return closePicker(); }
  if (no !== pickNo) return;
  pickSpan = [at - m[1].length - 1, at];
  showPicks(d.files.map(f => ({ name: f.path, use: () => { input.setRangeText(f.token + ' ', ...pickSpan, 'end'); setInput(input.value); } })), d.partial ? 'Files (not all)' : 'Files');
}
function useCommand(c) {
  if (c[3] === 'fill') return setInput(`/${c[0]} `);
  setInput('');
  if (c[3]) c[3](); else run('/' + c[0]);
}
function showPicks(list, head) {
  picks = list;
  picked = 0;
  if (!list.length) return closePicker();
  $('picker').replaceChildren(h('div.head', {}, head), ...list.map((p, i) => h('div.opt', { id: 'opt-' + i, role: 'option', onpointerdown: e => { e.preventDefault(); picked = i; usePick(); } }, h('b', {}, p.name), p.arg && h('i', {}, p.arg), p.note && h('span', {}, p.note))));
  $('picker').setAttribute('aria-label', head);
  $('picker').hidden = false;
  markPick();
}
function markPick() {
  [...$('picker').querySelectorAll('.opt')].forEach((o, i) => { o.setAttribute('aria-selected', String(i === picked)); if (i === picked) o.scrollIntoView({ block: 'nearest' }); });
  input.setAttribute('aria-activedescendant', 'opt-' + picked);
}
function usePick() { const p = picks[picked]; closePicker(); p.use(); }
function closePicker() { pickNo++; $('picker').hidden = true; $('picker').replaceChildren(); picks = []; input.removeAttribute('aria-activedescendant'); }
function pickKey(e) {
  if (e.key === 'ArrowDown' || e.key === 'ArrowUp') picked = (picked + (e.key === 'ArrowDown' ? 1 : -1) + picks.length) % picks.length;
  else if (e.key === 'Tab' && !e.shiftKey || (e.key === 'Enter' && !e.shiftKey && !e.altKey)) { e.preventDefault(); usePick(); return true; }
  else if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); closePicker(); return true; }
  else return false;
  e.preventDefault();
  markPick();
  return true;
}

async function addFiles(list) {
  if (!list.length) return;
  if (!allTools()) return say('Files work in laptop mode with all tools only.', true);
  for (const f of list) {
    if (f.size > 20 * 2 ** 20) { say(`${f.name} is larger than 20 MB.`, true); continue; }
    if (f.type.startsWith('image/')) { for (const o of files.filter(x => x.image)) dropFile(o); }
    const it = { name: f.name || 'picture.png', image: f.type.startsWith('image/'), state: 'loading' };
    if (it.image) it.url = URL.createObjectURL(f);
    files.push(it);
    showFiles();
    try {
      const r = await api('upload?' + new URLSearchParams({ name: it.name }), { method: 'POST', headers: { 'Content-Type': 'application/octet-stream' }, body: f });
      Object.assign(it, { upload: r.upload, token: r.token, image: r.image, state: 'ready' });
    } catch (e) { dropFile(it); say(`${it.name}: ${e.message}`, true); }
    showFiles();
  }
  input.focus();
}
function dropFile(it) { if (it.url) URL.revokeObjectURL(it.url); files = files.filter(f => f !== it); showFiles(); }
function showFiles() {
  $('files').replaceChildren(...files.map(f => h('span.file', {}, f.url && h('img', { src: f.url, alt: '' }), h('span', {}, f.name + (f.state === 'loading' ? ' …' : '')), iconBtn('close', 'Remove ' + f.name, () => { dropFile(f); input.focus(); }))));
}
$('attach').onclick = () => $('file').click();
$('file').onchange = () => { addFiles([...$('file').files]); $('file').value = ''; };
document.addEventListener('paste', e => { const l = [...e.clipboardData?.files || []]; if (l.length && !ask.open) { e.preventDefault(); addFiles(l); } });
const hasFiles = e => e.dataTransfer?.types.includes('Files');
document.addEventListener('dragover', e => { if (hasFiles(e)) { e.preventDefault(); $('drop').hidden = !allTools(); } });
document.addEventListener('dragleave', e => { if (!e.relatedTarget) $('drop').hidden = true; });
document.addEventListener('drop', e => { $('drop').hidden = true; if (hasFiles(e)) { e.preventDefault(); if (!ask.open) addFiles([...e.dataTransfer.files]); } });

document.addEventListener('keydown', e => {
  if (ask.open || $('box').open || !$('gate').hidden || e.target.id === 'tor-screen') return;
  if (e.key === 'Escape') {
    if (menuBtn) { const b = menuBtn; closeMenu(); b.focus(); }
    else if (!$('shade').hidden) toggleSide(false);
    else if (S.busy) act({ do: 'stop' });
    else if (document.body.classList.contains('full')) setFull(false);
    else if (covers() && !$('panel').hidden) showPanel(false);
    return;
  }
  const f = e.altKey && !e.ctrlKey && !e.metaKey && { n: newChat, s: () => toggleSide(), p: () => togglePanel(), t: toggleThinking }[e.key.toLowerCase()];
  if (f) { e.preventDefault(); return f(); }
  if (e.key === '/' && !e.ctrlKey && !e.altKey && !/^(INPUT|TEXTAREA)$/.test(e.target.tagName)) { e.preventDefault(); if (!input.value) setInput('/'); input.focus(); pick(); }
});

// ---------------------------------------------------------------- sidebar

let tab = kept('tab') || 'chats';
const list = $('side-list');
const covers = () => innerWidth < 900;
const isDrawer = () => innerWidth < ($('panel').hidden ? 900 : 1240);
let drawerOpen = false;

function fitWindow() {
  const d = isDrawer();
  if (!d) drawerOpen = false;
  document.body.classList.toggle('drawer', d);
  const open = d ? drawerOpen : kept('side') !== 'off';
  $('side').hidden = !open;
  $('shade').hidden = !(d && open);
  $('side-btn').setAttribute('aria-expanded', String(open));
}
function toggleSide(open = $('side').hidden) {
  if (isDrawer()) drawerOpen = open; else kept('side', open ? 'on' : 'off');
  fitWindow();
  if (open) { refreshSide(); if (isDrawer()) $('new').focus(); } else input.focus();
}
function openSide(t) { toggleSide(true); showTab(t); (t === 'chats' ? $('chat-search') : $('tab-' + t)).focus(); }
const leaveDrawer = () => { if (drawerOpen) toggleSide(false); };
$('side-btn').onclick = () => toggleSide();
$('shade').onclick = () => toggleSide(false);
addEventListener('resize', () => { fitWindow(); closeMenu(); });

function showTab(t) {
  tab = t;
  kept('tab', t);
  for (const b of $('side-tabs').children) { const on = b.dataset.tab === t; b.setAttribute('aria-selected', String(on)); b.tabIndex = on ? 0 : -1; }
  list.setAttribute('aria-labelledby', 'tab-' + t);
  $('chat-search').hidden = t !== 'chats' || !allTools();
  refreshSide();
}
$('side-tabs').onclick = e => { const b = e.target.closest('[data-tab]'); if (b) showTab(b.dataset.tab); };
$('side-tabs').onkeydown = e => {
  const all = [...$('side-tabs').children], d = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
  if (d) { const b = all[(all.findIndex(x => x.dataset.tab === tab) + d + all.length) % all.length]; showTab(b.dataset.tab); b.focus(); }
};

let sideNo = 0;
async function refreshSide() {
  if (!S.mode) return;
  const no = ++sideNo;
  if (allTools()) get('schedule').then(d => { const n = d.inbox.length; $('inbox-n').textContent = n; $('inbox-n').hidden = !n; $('inbox-n').title = plural(n, 'new result'); }).catch(() => {});
  else $('inbox-n').hidden = true;
  if ($('side').hidden) return;
  if (vm()) return list.replaceChildren(h('p.empty', {}, 'Saved chats, notes, dossiers and tasks belong to laptop mode. This chat is not saved.'));
  let kids;
  try { kids = await SIDE[tab](); } catch (e) { kids = [h('p.empty', {}, e.message)]; }
  if (no !== sideNo) return;
  const had = list.contains(document.activeElement) && document.activeElement.dataset.k;
  list.replaceChildren(...kids);
  if (had) [...list.querySelectorAll('[data-k]')].find(b => b.dataset.k === had)?.focus();
}
/** Times of saved chats are UTC. */
function when(t) {
  const d = typeof t === 'number' ? new Date(t * 1000) : new Date(t.replace(' ', 'T') + (/Z|[+-]\d\d:?\d\d$/.test(t) ? '' : 'Z'));
  if (isNaN(d)) return String(t);
  const days = Math.round((new Date().setHours(0, 0, 0, 0) - new Date(d).setHours(0, 0, 0, 0)) / 864e5);
  const time = d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', hour12: false });
  return days === 0 ? `Today ${time}` : days === 1 ? `Yesterday ${time}` : d.toLocaleDateString('en-GB', { day: 'numeric', month: 'short', year: days > 300 ? 'numeric' : undefined });
}
const entry = (head, note, onclick) => h('button.entry', { onclick, 'data-k': head + note, title: head }, h('b', {}, head), note && h('span', {}, note));

const SIDE = {
  async chats() {
    const q = $('chat-search').value.trim();
    const { chats } = await get('chats', { q });
    if (!chats.length) return [h('p.empty', {}, q ? `No chat has "${q}".` : 'No saved chats yet. Every chat in laptop mode is kept here.')];
    return chats.map(c => entry(c.title || 'Without a title', `${when(c.time)}, ${plural(c.turns, 'turn')}`, async () => {
      if (S.busy) return say('Qwen is still working. Stop it first, then open another chat.');
      if (await act({ do: 'resume', name: c.name })) { follow = true; leaveDrawer(); input.focus(); }
    }));
  },
  async notes() {
    const { notes, folder } = await get('notes');
    if (!notes.length) return [h('p.empty', {}, 'No notes yet. Tell Qwen "remember that…" and it writes one.')];
    return [...notes.map(n => entry(n.name, n.about, () => reader(n.name, () => get('note', { name: n.name }), [forgetBtn(n.name)]))), folder && h('p.empty', {}, 'Kept in ' + folder)].filter(Boolean);
  },
  async dossiers() {
    const { dossiers } = await get('dossiers');
    return [h('button.btn.wide', { onclick: saveDossier }, 'Save the last answer'),
      ...dossiers.map(d => entry(d.name, d.about, () => reader(d.name, () => get('dossier', { name: d.name })))),
      ...(dossiers.length ? [] : [h('p.empty', {}, 'No dossiers yet. A dossier is an answer kept with its sources.')])];
  },
  async tasks() {
    const { tasks, inbox } = await get('schedule');
    const cmd = (c, name) => async () => { if (await act({ do: 'schedule', cmd: c, name })) refreshSide(); };
    return [inbox.length && h('h3', {}, 'New results'), ...inbox.map(r => entry(r.name, when(r.time), () => reader(r.name, () => get('run', { name: r.file }), [], refreshSide))),
      tasks.length && h('h3', {}, 'Tasks'),
      ...tasks.map(t => h('div.job' + (t.paused ? '.paused' : ''), {}, h('b', {}, t.name), h('span', {}, t.when), h('span', {}, [t.state, t.tools && `tools: ${t.tools}`].filter(Boolean).join(', ')),
        h('div', {}, h('button.btn', { onclick: cmd(t.paused ? 'resume' : 'pause', t.name), 'data-k': 'p' + t.name }, t.paused ? 'Resume' : 'Pause'), h('button.btn', { onclick: () => { if (S.busy) return say('Qwen is still working. Run the task afterwards.'); leaveDrawer(); cmd('run', t.name)(); }, 'data-k': 'r' + t.name }, 'Run now'),
          h('button.btn.bad', { onclick: async () => { if (await question(`Delete the task ${t.name}?`, 'It will not run again. Its saved results stay.', 'Delete')) cmd('delete', t.name)(); } }, 'Delete')))),
      !tasks.length && h('p.empty', {}, 'No tasks yet. Ask Qwen, for example: "every morning at 8, look for new KiCad releases".')].filter(Boolean);
  },
};
let searchTimer = 0;
$('chat-search').oninput = () => { clearTimeout(searchTimer); searchTimer = setTimeout(refreshSide, 200); };
$('chat-search').onkeydown = e => { if (e.key === 'ArrowDown') { e.preventDefault(); list.querySelector('button')?.focus(); } };
list.onkeydown = e => {
  const d = { ArrowDown: 1, ArrowUp: -1 }[e.key], all = [...list.querySelectorAll('button')];
  if (d) { e.preventDefault(); (all[all.indexOf(document.activeElement) + d] || (d < 0 && !$('chat-search').hidden ? $('chat-search') : null))?.focus(); }
};

async function reader(head, load, buttons = [], after) {
  try {
    const { html } = await load();
    const md = h('div.md');
    md.append(fromServer(html, true));
    for (const b of md.querySelectorAll('.preview')) b.remove();
    md.onclick = e => { const b = e.target.closest('[data-act]'); if (b?.dataset.act === 'code') copy(b.closest('.code').querySelector('pre').textContent, 'the code', b); if (b?.dataset.act === 'address') useAddress(b.textContent.trim(), b); };
    dialog(head, [md], buttons, 'wide');
    if (buttons.length) $('box-foot').lastChild.textContent = 'Close';
    after?.();
  } catch (e) { say(e.message, true); }
}
function forgetBtn(name) {
  const b = h('button.btn.bad', {}, 'Forget this note');
  b.onclick = async () => {
    if (!b.sure) { b.sure = true; b.textContent = 'Really forget it? It cannot come back'; return; }
    $('box').close();
    if (await act({ do: 'note_forget', name })) refreshSide();
  };
  return b;
}
async function saveDossier() {
  const name = await question('Save the last answer', 'It is kept as a dossier, with its question and sources.', 'Save', { ask: 'Name, for example lora-range', need: true });
  if (name && await act({ do: 'dossier_save', name })) refreshSide();
}
async function newChat() {
  if (!usable()) return say('Qwen is still working. Stop it first.');
  if (vm() && S.turns > 0 && !await question('Start a new chat?', 'Chats with the VM are not saved. This one is gone afterwards.', 'Start a new chat')) return;
  if (await act({ do: 'new' })) { follow = true; leaveDrawer(); input.focus(); }
}
$('new').onclick = newChat;

// ---------------------------------------------------------------- side panel

const SANDBOX = 'allow-scripts allow-forms allow-modals allow-pointer-lock allow-downloads';
const BINARY = new Set(['image', 'pdf', 'audio', 'video', 'server']);
const PLAIN = new Set(['code', 'text']);
const webpages = () => S.artifacts.filter(a => a.kind === 'webpage');
const made = () => S.artifacts.filter(a => a.kind !== 'webpage');
let art = null;                   // id of what is shown, 'pages' for the list of web pages
let codeView = false, reloads = 0, filter = '';
const oldVersion = new Map();     // artifact id -> the version that the user went back to

function openWanted(byUser) {
  if (!wantOpen || !S.artifacts.some(a => a.id === wantOpen)) return;
  const id = wantOpen;
  wantOpen = null;
  // On a narrow window the panel covers the input: not while the user writes. The card in the chat is there.
  if (!byUser && covers() && input.value && document.activeElement === input) return say('Ready. Open it from its card.');
  openArtifact(id);
}
function openArtifact(id, focus) {
  if (id !== art) codeView = false;
  art = id;
  oldVersion.delete(id);
  showPanel(true, focus);
}
function openPages() { art = 'pages'; showPanel(true, true); }
function togglePanel() { showPanel($('panel').hidden, true); }
function showPanel(open, focus) {
  $('panel').hidden = !open;
  $('grip').hidden = !open;
  document.body.classList.toggle('paneled', open);
  if (!open) { setFull(false); leaveScreen(); $('stage').replaceChildren(); stageKey = ''; if (covers() || focus) input.focus(); }
  fitWindow();
  renderPanel();
  if (open && focus) ($('art-tabs').querySelector('[aria-selected=true]') || $('panel-close')).focus({ preventScroll: true });
}
function setFull(on) {
  document.body.classList.toggle('full', on);
  $('full').setAttribute('aria-pressed', String(on));
  $('chat').inert = on;
}
$('panel-btn').onclick = togglePanel;
$('panel-close').onclick = () => showPanel(false, true);
$('full').onclick = () => setFull(!document.body.classList.contains('full'));

let barKey = '', stageKey = '', tabsKey = '';
function renderPanel() {
  $('panel-btn').setAttribute('aria-expanded', String(!$('panel').hidden));
  if ($('panel').hidden) return;
  const pages = webpages(), files = made();
  let a = S.artifacts.find(x => x.id === art);
  const tor = vm() && S.tor;
  if (!a && !(art === 'pages' && pages.length) && !(art === 'tor' && tor)) { a = files.at(-1); art = a ? a.id : pages.length || vm() ? 'pages' : null; codeView = false; }
  $('panel').setAttribute('aria-label', vm() ? 'Pages read' : 'What Qwen made');

  const inPages = art === 'pages' || a?.kind === 'webpage';
  const tabs = JSON.stringify([files.map(f => [f.id, f.name]), pages.length, vm(), art, !!tor]);
  if (tabs !== tabsKey) {
    tabsKey = tabs;
    const had = $('art-tabs').contains(document.activeElement);
    const t = (on, name, id, tip) => h('button', { role: 'tab', 'aria-selected': String(on), tabIndex: on ? 0 : -1, title: tip, onclick: () => { if (id === 'pages') openPages(); else if (id === 'tor') { art = 'tor'; showPanel(true, true); } else openArtifact(id, true); } }, name);
    $('art-tabs').replaceChildren(...files.map(f => t(f.id === art, f.name, f.id, f.path || 'From the chat')), ...(pages.length || vm() ? [t(inPages, `Pages read${pages.length ? ` (${pages.length})` : ''}`, 'pages')] : []), ...(tor ? [t(art === 'tor', 'Tor window', 'tor')] : []));
    const on = $('art-tabs').querySelector('[aria-selected=true]');
    on?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
    if (had) on?.focus();
  }

  const version = a ? Math.min(oldVersion.get(a.id) || a.versions, a.versions) : 0;
  const code = !!a && !BINARY.has(a.kind) && (codeView || PLAIN.has(a.kind));
  const inTor = art === 'tor' && tor;
  const bar = JSON.stringify([art, a?.versions, version, code, pages.length, a?.path, torReady(), inTor && [tor.url, tor.pictures, tor.scripts, tor.state === 'error']]);
  if (bar !== barKey) {
    barKey = bar;
    const f = document.activeElement, had = $('art-bar').contains(f) && (f.getAttribute('aria-label') || f.textContent);
    $('art-bar').replaceChildren(...(inTor ? torBar(tor) : a ? barOf(a, version, code, pages) : []));
    if (had) [...$('art-bar').querySelectorAll('button')].find(b => !b.disabled && (b.getAttribute('aria-label') || b.textContent) === had)?.focus();
  }

  const hint = inTor ? (tor.state === 'ready' ? torNote || 'Click the screen to type there. Press Esc twice to leave it.' : '') : inPages && pages.length ? 'Text of the page as the VM read it. No pictures, scripts or links. Marked: used in the answer.'
    : a?.net && !code ? 'This page loads things from the internet; the preview has none. Open in browser to see it whole.' : '';
  $('art-hint').hidden = !hint;
  $('art-hint').textContent = hint;

  const stage = JSON.stringify([art, version, version === a?.versions && a.rev, code, reloads, a ? S.preview : pages.map(p => p.id), inTor && [tor.state, tor.text]]);
  if (stage !== stageKey) { stageKey = stage; leaveScreen(); if (inTor) torStage(tor); else fillStage(a, version, code, pages, stage); }
}

// The Tor window. screen.js draws it: `startScreen(canvas, key)` begins to read /api/tor and gives back what ends it.
// The canvas exists only while it is seen, so a hidden panel asks for no pictures.
let endScreen = null, torNote = '';
const SCREEN_OFF = {
  lost: 'The screen of the Tor VM is not connected. Click it to try again.',
  elsewhere: 'Another tab shows the Tor window now. Click the screen to bring it back here.',
  key: 'The key of this page is not valid any more. Open the address that kestrel printed in the terminal.',
};
function onScreen(s) {
  if (s.keys) $('art-bar').querySelector('button')?.focus();     // Esc twice
  const note = s.screen ? SCREEN_OFF[s.why] || '' : torNote;
  if (note !== torNote) { torNote = note; renderPanel(); }
}
function leaveScreen() { endScreen?.(); endScreen = null; }
function torBar(tor) {
  const flip = (name, k) => h('label.switch', {}, h('input', { type: 'checkbox', checked: !!tor[k], disabled: tor.state === 'error', onchange: () => act({ do: 'tor_set', pictures: !!tor.pictures, scripts: !!tor.scripts, [k]: !tor[k] }) }), name);
  return [h('span.where', { title: tor.url }, tor.url || ''), h('span.gap'), flip('Pictures', 'pictures'), flip('Scripts', 'scripts'),
    h('button.btn', { onclick: () => act({ do: 'tor_close' }) }, 'Close the Tor window')];
}
function torStage(tor) {
  const st = $('stage');
  st.className = 'tor';
  torNote = '';
  if (tor.state === 'ready' && window.startScreen) {
    const c = h('canvas', { id: 'tor-screen', tabIndex: 0, 'aria-label': 'Screen of the Tor Browser', 'aria-describedby': 'art-hint' });
    st.replaceChildren(c);
    endScreen = window.startScreen(c, key, onScreen) || null;
  } else if (tor.state === 'error') {
    st.replaceChildren(h('p.error', { role: 'alert' }, tor.text || 'The Tor window does not work.'),
      h('button.btn', { onclick: () => torOpen(tor.url, tor.pictures, tor.scripts) }, 'Try again'));
  } else st.replaceChildren(h('p.empty', { role: 'status' }, tor.text || (tor.state === 'starting' ? 'Starting the Tor VM. This takes a while.' : 'The Tor window is ready.')));
}

function barOf(a, version, code, pages) {
  const seg = (name, on, set) => h('button', { 'aria-pressed': String(on), onclick: () => { codeView = set; renderPanel(); } }, name);
  const step = (l, r, text, go, at, max) => h('span.stepper', {}, iconBtn('left', l, () => go(-1), { disabled: at <= 1 }), h('span', {}, text), iconBtn('right', r, () => go(1), { disabled: at >= max }));
  const both = !BINARY.has(a.kind) && !PLAIN.has(a.kind);
  const copyText = async e => { const b = e.currentTarget; try { copy((await get('source', { artifact: a.id, version })).text, 'the text', b); } catch (x) { say(x.message, true); } };
  if (a.kind === 'webpage') {
    const at = pages.findIndex(p => p.id === a.id) + 1;
    return [h('button.btn', { onclick: openPages }, 'All pages'), step('Page before', 'Next page', `${at} of ${pages.length}`, d => openArtifact(pages[at - 1 + d].id), at, pages.length),
      h('span.seg', {}, seg('Page', !code, false), seg('Text', code, true)), h('span.gap'), torReady() && h('button.btn', { onclick: () => openInTor(a.path) }, 'Open in Tor'), h('button.btn', { onclick: e => copy(a.path, 'the address', e.currentTarget) }, 'Copy address')].filter(Boolean);
  }
  const go = d => { const v = version + d; if (v >= a.versions) oldVersion.delete(a.id); else oldVersion.set(a.id, v); renderPanel(); };
  return [both && h('span.seg', {}, seg(a.kind === 'csv' ? 'Table' : 'Preview', !code, false), seg('Code', code, true)),
    a.versions > 1 && step('Older version', 'Newer version', `Version ${version} of ${a.versions}`, go, version, a.versions),
    h('span.gap'), !BINARY.has(a.kind) && h('button.btn', { onclick: copyText }, 'Copy'),
    !code && a.kind !== 'csv' && iconBtn('reload', 'Reload', () => { reloads++; renderPanel(); }),
    h('button.btn', { onclick: () => act({ do: 'open_outside', artifact: a.id }) }, icon('out'), ['html', 'svg', 'server', 'markdown', 'pdf'].includes(a.kind) ? 'Open in browser' : 'Open in its app')].filter(Boolean);
}

/** Only what is shown exists: a preview that is left stops, and its memory is free again. */
async function fillStage(a, version, code, pages, key) {
  const st = $('stage'), put = (...k) => { if (stageKey === key) st.replaceChildren(...k); };
  st.className = code || a?.kind === 'csv' ? 'text' : a ? a.kind : 'list';
  if (!a) return art === 'pages' && pages.length ? pageList(pages) : put(h('p.empty', {}, vm() ? 'No pages yet. When Qwen researches in the VM, the pages it read are listed here.' : 'Nothing here yet. When Qwen makes a web page, a drawing or a file, you see it here.'));
  if (code || a.kind === 'csv') {
    st.replaceChildren();
    try {
      const d = await get('source', { artifact: a.id, version });
      put(...(code ? codeOf(d.text, a.kind === 'webpage' ? 'text' : d.lang) : csvOf(d.text)));
    } catch (e) { put(h('p.empty', {}, e.message)); }
    return;
  }
  if (a.size > 32 * 2 ** 20 && a.kind !== 'server') return put(h('p.empty', {}, 'Too large for the panel. Open it outside.'));
  const src = a.kind === 'server' ? a.url : `${S.preview}/${a.id}/${version}/`;
  if (a.kind === 'image') return put(h('img', { src: `${src}?r=${a.rev || 0}-${reloads}`, alt: a.name, onerror: () => put(h('p.empty', {}, 'This picture cannot be shown here. Open it outside.')) }));
  if (a.kind === 'audio' || a.kind === 'video') return put(h(a.kind, { src, controls: true, preload: 'metadata' }));
  const f = h('iframe', { title: a.name, referrerPolicy: 'no-referrer' });
  if (a.kind === 'webpage') f.setAttribute('sandbox', '');
  else if (a.kind !== 'pdf') f.setAttribute('sandbox', SANDBOX + (a.kind === 'server' ? ' allow-same-origin allow-popups' : ''));
  f.src = src;
  put(f);
}

function codeOf(text, lang) {
  const all = text.replace(/\n$/, '').split('\n'), max = 5000;
  const src = h('pre.src', {}, all.slice(0, max).join('\n'));
  paint(src, (lang || '').toLowerCase());
  if (lang === 'text') return [h('pre.src.prose', { tabIndex: 0 }, text)];
  return [h('div.lines', { tabIndex: 0 }, h('pre.nums', { 'aria-hidden': 'true' }, all.slice(0, max).map((_, i) => i + 1).join('\n')), src), all.length > max && h('p.empty', {}, `Only the first ${max} of ${all.length} lines are shown.`)].filter(Boolean);
}

function csvOf(text) {
  const head = text.slice(0, text.search(/\r?\n|$/));
  const sep = [',', ';', '\t'].map(c => [head.split(c).length, c]).sort((x, y) => y[0] - x[0])[0][1];
  const rows = [[]];
  let cell = '', quoted = false;
  for (let i = 0; i < text.length && rows.length <= 1002; i++) {
    const c = text[i];
    if (quoted) { if (c !== '"') cell += c; else if (text[i + 1] === '"') { cell += c; i++; } else quoted = false; }
    else if (c === '"' && !cell) quoted = true;
    else if (c === sep) { rows.at(-1).push(cell); cell = ''; }
    else if (c === '\n') { rows.at(-1).push(cell.replace(/\r$/, '')); cell = ''; rows.push([]); }
    else cell += c;
  }
  if (cell || rows.at(-1).length) rows.at(-1).push(cell);
  if (!rows.at(-1).length) rows.pop();
  const more = rows.length > 1001, body = rows.slice(1, 1001);
  const td = c => h('td' + (/^\s*[-+]?[\d.,]+(e[-+]?\d+)?\s*%?$/i.test(c) ? '.num' : ''), {}, c);
  return [h('div.table', { tabIndex: 0 }, h('table', {}, h('thead', {}, h('tr', {}, ...(rows[0] || []).map(c => h('th', {}, c)))), h('tbody', {}, ...body.map(r => h('tr', {}, ...r.map(td)))))),
    more && h('p.empty', {}, 'Only the first 1000 rows are shown.')].filter(Boolean);
}

const host = address => { try { return new URL(address).host; } catch { return address; } };
function pageList(pages) {
  const ul = h('div.pages');
  const fill = () => {
    const q = filter.toLowerCase(), hit = pages.filter(p => (p.name + ' ' + p.path).toLowerCase().includes(q));
    ul.replaceChildren(...hit.map(p => h('button.entry', { onclick: () => openArtifact(p.id, true), title: p.path }, h('b', {}, p.name), h('span', {}, host(p.path)))), ...(hit.length ? [] : [h('p.empty', {}, `No page has "${filter}".`)]));
  };
  if (pages.length <= 8) filter = '';
  fill();
  $('stage').replaceChildren(...(pages.length > 8 ? [h('input', { type: 'search', placeholder: 'Filter by title or address', 'aria-label': 'Filter the pages', value: filter, oninput: e => { filter = e.target.value; fill(); } })] : []), ul);
}

const grip = $('grip');
function setWidth(px) {
  const w = Math.round(Math.max(320, Math.min(innerWidth - ($('side').hidden ? 0 : $('side').offsetWidth) - 360, px)));
  $('app').style.setProperty('--panel', (100 * w / innerWidth).toFixed(2) + 'vw');
  grip.setAttribute('aria-valuenow', String(Math.round(100 * w / innerWidth)));
  return w;
}
grip.onpointerdown = e => {
  grip.setPointerCapture(e.pointerId);
  document.body.classList.add('dragging');           // or the frame takes the pointer
  grip.onpointermove = m => setWidth(innerWidth - m.clientX);
  grip.onpointerup = grip.onpointercancel = () => { grip.onpointermove = null; document.body.classList.remove('dragging'); kept('panel', $('app').style.getPropertyValue('--panel')); };
};
grip.onkeydown = e => {
  const d = { ArrowLeft: 40, ArrowRight: -40 }[e.key];
  if (d) { e.preventDefault(); setWidth($('panel').offsetWidth + d); kept('panel', $('app').style.getPropertyValue('--panel')); }
};
if (/^[\d.]+vw$/.test(kept('panel') || '')) $('app').style.setProperty('--panel', kept('panel'));
$('art-tabs').onkeydown = e => {
  const all = [...$('art-tabs').children], d = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
  if (d && all.length) { e.preventDefault(); all[(all.indexOf(document.activeElement) + d + all.length) % all.length].click(); }
};

// ---------------------------------------------------------------- start

$('gate-btn').onclick = () => { gate('Opening kestrel', ''); if (key) listen(); else login(); };
addEventListener('hashchange', () => { if (/^#[ck]=/.test(location.hash)) login(); });
addEventListener('focus', refreshSide);
setInput(sessionStorage.getItem('draft') || '');
fitWindow();
login();
