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
/** Small choices like the colours. A cookie, because kestrel has another port at each start and localStorage belongs to a port. */
const kept = (k, v) => {
  if (v !== undefined) document.cookie = `kestrel-${k}=${v}; max-age=31536000; path=/; samesite=strict`;
  return document.cookie.split('; ').find(c => c.startsWith(`kestrel-${k}=`))?.split('=')[1] ?? null;
};


function setTheme(t) {
  kept('colours', t);
  if (t === 'auto') delete document.documentElement.dataset.theme; else document.documentElement.dataset.theme = t;
  showTheme();
}
const night = matchMedia('(prefers-color-scheme: dark)');
const isDark = () => (document.documentElement.dataset.theme || (night.matches ? 'dark' : 'light')) === 'dark';
function showTheme() {
  const b = $('theme'), text = isDark() ? 'Switch to light' : 'Switch to dark';
  b.replaceChildren(icon(isDark() ? 'sun' : 'moon'));
  b.title = text;
  b.setAttribute('aria-label', text);
}
night.addEventListener('change', showTheme);
$('theme').onclick = () => setTheme(isDark() ? 'light' : 'dark');
setTheme(kept('colours') || 'dark');

// ---------------------------------------------------------------- server

const S = { artifacts: [], queued: [] };  // the state of kestrel, as it was last told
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

/** One action; a refusal or a remark is said below the input. */
async function act(o) {
  try { const r = await post(o); if (r.text) say(r.text); return r; } catch (e) { say(e.message, true); return null; }
}
const run = text => act({ do: 'send', text });

let sayTimer = 0;
function say(text, bad = false) {
  clearTimeout(sayTimer);
  for (const e of [$('say'), $('menu-say')]) { e.textContent = text; e.classList.toggle('bad', bad); }
  if (text && !bad) sayTimer = setTimeout(() => say(''), 5000);
}

const COLUMNS = /\S {2,}\S/;
/** Lists and tables of kestrel, line by line: what does not fit goes on under the text of its row, as wrap_list does it in the terminal. */
const inColumns = text => text.split('\n').map(l => {
  const start = /^ */.exec(l)[0].length, first = /^ *\S.*? {2,}(?=\S)/.exec(l)?.[0].length;
  const e = h('span.line' + (first ? '.cols' : ''), {}, l);
  e.style.setProperty('--hang', `${!first ? start : first <= 32 ? first : start + 2}ch`);
  return e;
});

/** A refusal is read when the text it was about changes. */
const forgive = () => { if ($('say').classList.contains('bad') && !offline) say(''); };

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
  voice.cancel();
  closePopup();
  for (const d of [$('ask'), $('box'), $('menu')]) if (d.open) d.close('gate');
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

let listening = null, offline = false;
async function listen() {
  listening?.abort();
  const mine = listening = new AbortController();
  for (let tries = 0; !ended && listening === mine;) {
    try {
      // no-store here, too: Firefox lets a second tab wait for the end of the same request of the first one
      const r = await fetch('/api/events', { headers: { 'X-Kestrel-Key': key }, signal: mine.signal, cache: 'no-store' });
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
    offline = true;
    say('The connection to kestrel is gone. Trying again…', true);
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
  if (blocks) {
    gate(null);
    if ($('app').hidden) { $('app').hidden = false; input.focus(); }
    if (offline) { offline = false; say(''); }
  }
  const { queued, mode } = S;
  if (blocks) setBlocks(0, blocks);          // compares with the files as they were
  Object.assign(S, changed);
  if ('busy_secs' in changed || changed.busy) busyFrom = Date.now() - (S.busy_secs || 0) * 1000;
  lookAtQueue(queued, mode);
  render(changed, !!blocks);
}

const vm = () => S.mode !== 'chat';
const allTools = () => !vm() && S.tools === 'full';
const usable = () => !S.busy && !S.stopping;
const idle = () => usable() && !S.confirm;
let busyFrom = 0, busyTimer = 0;

function render(changed, first) {
  document.documentElement.classList.toggle('dusk', vm());
  document.body.classList.toggle('limited', !allTools());
  checkEdit();
  layout();
  renderPerch();
  if (first || 'queued' in changed) renderQueue();
  if (first || 'confirm' in changed) renderConfirm();
  goalNews = '';
  if (first || 'goal' in changed || 'busy' in changed) renderGoal(first);
  if (first || 'terminals' in changed || 'mode' in changed) showTerminals(first);
  if (first || 'artifacts' in changed || 'mode' in changed || 'tor' in changed || 'tor_ready' in changed) { renderPanel(); openWanted(); showTor(); }
  fitShelf();
  const now = titleOf(slots);
  const other = !now || !chatTitle ? now !== chatTitle : false;
  if (other) chatTitle = now;
  $('title').textContent = $('title').title = chatTitle || 'New chat';
  if (first || other || changed.busy === false || 'mode' in changed || 'turns' in changed) fillShelf();
  if (first || changed.busy === false || 'mode' in changed) lookForResults().then(fillOffers);
  if (!first && changed.busy === false && !goalOn() && Date.now() - goalSaid > 2000) {
    const b = slots.at(-1)?.b;
    $('live').textContent = b?.k === 'answer' ? 'The answer is ready.' : b?.k === 'error' ? b.text : 'Finished.';
  }
  if (!first && goalNews) { $('live').textContent = goalNews; goalSaid = Date.now(); }
  if (S.stopping) say('kestrel is closing…', true);
  document.title = S.confirm ? 'Your OK is needed: kestrel' : S.switching ? 'Starting a model: kestrel' : S.busy ? 'Working: kestrel' : goalNeeds() ? goalHead() + ': kestrel' : 'kestrel';
  if (document.hidden && ('busy' in changed || 'confirm' in changed || first)) sleepSoon();
  toBottom();
}

// ---------------------------------------------------------------- chat

let slots = [];                   // one per block: {b, el, id}
let nextId = 1;
const log = $('log');
const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
const titleOf = list => list.find(s => s.b.k === 'user')?.b.text.split('\n')[0].slice(0, 90) || '';
/** Is `b` another block in the place of `a`, and not `a` that grew or ended? So it is when a question is asked again. */
const replaced = (a, b) => a.k !== b.k || (a.k === 'user' ? a.text !== b.text : a.k === 'thinking' ? a.secs != null && a.text !== b.text : a.k === 'answer' && a.md != null && a.md !== b.md);

function setBlocks(from, list) {
  if (from > slots.length) return;           // right after connecting a change can come twice; the next message repairs it
  if (from === 0 && slots.length && list.length) {
    // The oldest blocks fall away in a long chat: the rest keeps its elements.
    const d = slots.findIndex(s => same(s.b, list[0]));
    if (d > 0 && d + list.length >= slots.length) slots.splice(0, d);
    else if (d < 0) chatTitle = '';
    if (d < 0 && slots[0].b.k !== list[0].k) follow = true;     // another chat
  }
  const other = list.findIndex((b, i) => slots[from + i] && replaced(slots[from + i].b, b));
  leave(slots.splice(from + (other < 0 ? list.length : other)));
  list.forEach((b, i) => {
    const s = slots[from + i];
    if (!s) slots[from + i] = { b, id: nextId++ };
    else if (!same(s.b, b)) { const old = s.b; s.b = b; if (s.el) update(s, old); }
  });
}
/** These blocks are gone from the end of the chat: what was made there is not of the answer that comes now, nor is the name of the chat. */
function leave(lost) {
  const asked = lost.some(s => s.b.k === 'user'), turn = slots.findLast(s => s.b.k === 'user')?.id || 0;
  if (!asked && !lost.some(s => s.b.md != null || s.b.k === 'error' || s.b.k === 'note')) return;
  for (const a of S.artifacts) {
    const t = cardAt.get(a.id);
    if (a.kind !== 'webpage' && t !== turn && !lost.some(s => s.id === t)) continue;
    cardAt.delete(a.id);
    left.set(a.id, a.rev);
  }
  if (asked && !turn && titleOf(lost) === chatTitle) chatTitle = null;
}

const WORK = new Set(['stage', 'step', 'log', 'thinking']);
const groups = new Map();         // first slot id -> fold of steps
const cards = new Map();          // id of the user slot -> what was made in that turn
const cardAt = new Map();         // artifact id -> id of the user slot, for those without a step
const left = new Map();           // artifact id -> its `rev` when its turn was taken back: without a line until it changes

/** What stands in the chat, in order. Elements that stay are not moved, so the reader's place and selection stay, too. */
function layout() {
  const want = [], live = new Set();
  let turn = 0, made = [];
  const lastTurn = slots.findLast(s => s.b.k === 'user')?.id || 0;
  const inSteps = new Set(slots.map(s => s.b.artifact).filter(Boolean));
  const here = a => left.get(a.id) !== a.rev;
  const shown = S.artifacts.filter(a => a.path && a.kind !== 'webpage' && (inSteps.has(a.id) || here(a)));
  for (const a of shown) if (!cardAt.has(a.id)) cardAt.set(a.id, lastTurn);
  const endTurn = () => {
    const ids = new Set([...made, ...shown.filter(a => !inSteps.has(a.id) && cardAt.get(a.id) === turn).map(a => a.id)]);
    const list = shown.filter(a => ids.has(a.id));
    const pages = turn === lastTurn ? webpages().filter(here) : [];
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
        want.push(workGroup(part));
        live.add(s.id);
        i = end;
        continue;
      }
    }
    want.push(s.el || view(s));
    if (WORK.has(s.b.k)) s.el.classList.toggle('now', !!S.busy && end === slots.length);
    if (s.b.k === 'answer') s.el.classList.toggle('live', !!S.busy && end === slots.length);
    if (s.b.k === 'diff' && !s.el.fold.touched) { const now = !!S.busy && s.id > lastTurn; if (s.el.fold.open !== now) s.el.fold.set(now); }
    i = end;
  }
  endTurn();
  for (const m of [groups, cards]) for (const id of m.keys()) if (!live.has(id)) m.delete(id);
  for (const m of [cardAt, left]) for (const id of m.keys()) if (!S.artifacts.some(a => a.id === id)) m.delete(id);
  if (editing && !slots.includes(editing.slot)) want.push(editing.box);
  const keep = new Set(want);
  for (const c of [...log.children]) if (!keep.has(c)) c.remove();
  let at = log.firstChild;
  for (const e of want) if (e === at) at = at.nextSibling; else log.insertBefore(e, at);
  const last = slots.findLast(s => s.b.k === 'answer');
  for (const s of slots) if (s.b.k === 'answer') {
    s.el.classList.toggle('last', s === last);
    const b = s.el.querySelector('.again');
    if (b) b.hidden = !(s === last && s.id > lastTurn && canRepeat());
  } else if (s.b.k === 'user') s.el.querySelector('.act').hidden = s.b.turn == null || !idle() || goalOpen();
  const undoable = slots.findLast(s => s.b.k === 'diff');
  for (const s of slots) if (s.b.k === 'diff') s.el.querySelector('.undo').hidden = !(s === undoable && S.undo > 0 && allTools());
  showStart();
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

function workGroup(part) {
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
  g.firstChild.textContent = [n('stage') && plural(n('stage'), 'stage'), n('step') && plural(n('step'), 'step'), failed && `${failed} failed`].filter(Boolean).join(', ') || 'Progress';
  const busy = !!S.busy && part.at(-1) === slots.at(-1);
  g.classList.toggle('now', busy);
  if (g.open) g.set(true); else for (const s of part) s.el = null;
  for (const s of part) s.el?.classList.toggle('now', busy && s === part.at(-1));
  return g;
}

function view(s) {
  const b = s.b;
  switch (b.k) {
    case 'user': s.el = h('div.question', {}, h('h2.user', {}, b.text), h('button.act', { onclick: () => edit(s), title: 'Change this question and ask it again' }, 'Edit')); break;
    case 'stage': case 'step': case 'log': s.el = h('div'); update(s); break;
    case 'thinking': {
      const f = fold('think', body => { if (body.firstChild) grow(body.firstChild, s.b.text); else body.append(document.createTextNode(s.b.text)); });
      s.el = f;
      if (allThinking) f.set(true);
      update(s);
      break;
    }
    case 'answer': s.el = h('article.answer', {}, h('div.md')); update(s); break;
    case 'diff': {
      const f = fold('change', body => diffView(body, s.b.html));
      s.el = h('div.diff', {}, f, h('button.act.undo', { onclick: () => run('/undo') }, 'Undo'));
      s.el.fold = f;
      update(s);
      break;
    }
    case 'error': s.el = h('div.error', {}, b.text); break;
    default: s.el = COLUMNS.test(b.text) ? h('div.note.columns', {}, ...inColumns(b.text)) : h('div.note', {}, b.text);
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
    if (b.md != null && !el.querySelector('.after')) el.append(h('div.after', {}, h('button.act', { onclick: e => copy(s.b.md, 'the answer', e.currentTarget) }, 'Copy'), ...(b.aside ? [] : [h('button.act.again', { onclick: regenerate, title: 'Answer this question again', hidden: true }, 'Regenerate'), h('button.act.save', { onclick: saveDossier, title: 'Keep this answer with its question and sources' }, 'Save')])));
  } else if (b.k === 'diff') {
    const { names, plus, minus } = diffSum(b.text);
    el.fold.firstChild.replaceChildren(names.join(', ') || 'Changes', h('span.add', { 'aria-label': plural(plus, 'line') + ' added' }, '+' + plus), h('span.del', { 'aria-label': plural(minus, 'line') + ' removed' }, '−' + minus));
    if (el.fold.open) el.fold.set(true);
  } else if (b.k !== 'user') el.textContent = b.text;          // of a question only `turn` can change, see `replaced`
}

// A question again, with other words or as it was. The server takes everything from there on out of the chat.

const canRepeat = () => !!S.regenerate && idle() && !goalOpen();     // that would cut rounds of the goal out of the chat
async function regenerate() {
  if (!await act({ do: 'regenerate' })) return;
  follow = true;
  toBottom();
  input.focus();
}

let editing = null;               // the one open editor: {slot, box, area, note, yes, no, about, sending}
function edit(s) {
  if (editing) {
    if (editing.area.value !== editing.slot.b.text) { editing.area.focus(); return say('Send or cancel your other edit first.', true); }
    endEdit();
  }
  const below = slots.slice(slots.indexOf(s) + 1), has = k => below.some(x => x.b.k === k);
  const about = [has('answer') && 'The answers below are removed.', has('diff') && 'Changed files stay as they are.'].filter(Boolean).join(' ');
  const area = h('textarea', { rows: 1, value: s.b.text, 'aria-label': 'Edit the question', 'aria-describedby': 'edit-note', oninput: () => { sizeEdit(); showEdit(); forgive(); } });
  const note = h('p', { id: 'edit-note' }), yes = h('button.btn.main', { onclick: sendEdit }, 'Save & send'), no = h('button.btn', { onclick: cancelEdit }, 'Cancel');
  const box = h('div.edit', { onkeydown: editKey }, area, h('div', {}, note, yes, no));
  editing = { slot: s, box, area, note, yes, no, about };
  s.el.classList.add('editing');
  s.el.append(box);
  follow = false;                 // or the next message scrolls it away
  showEdit();
  sizeEdit();
  area.focus({ preventScroll: true });
  area.setSelectionRange(area.value.length, area.value.length);
  box.scrollIntoView({ block: 'nearest' });
}
function sizeEdit() {
  if (!editing) return;
  const { area } = editing, top = scroller.scrollTop;
  area.style.height = 'auto';
  area.style.height = area.scrollHeight + 'px';
  scroller.scrollTop = top;
}
function showEdit() {
  const { slot, area, note, yes, no, about, sending } = editing;
  area.readOnly = no.disabled = !!sending;
  yes.disabled = sending || !area.value.trim() || !idle() || slot.b.turn == null || !slots.includes(slot);
  note.textContent = sending ? about : !slots.includes(slot) ? 'This question is no longer in the chat. Your text stays here until you cancel.' : idle() ? about : 'Qwen is working. Your text stays here.';
}
function endEdit() {
  editing.box.remove();
  editing.slot.el?.classList.remove('editing');
  editing = null;
}
function cancelEdit() {
  const b = editing.slot.el?.querySelector('.act');
  endEdit();
  layout();
  forgive();
  if (b?.isConnected && !b.hidden) b.focus({ preventScroll: true }); else input.focus();
}
async function sendEdit() {
  if (editing.yes.disabled) return;
  editing.sending = true;
  showEdit();
  const ok = await act({ do: 'edit_turn', index: editing.slot.b.turn, text: editing.area.value.trim() });
  editing.sending = false;
  if (ok) { endEdit(); say(''); follow = true; } else checkEdit();
  layout();
  toBottom();
  (editing?.area || input).focus({ preventScroll: true });
}
/** Work began, or the question is gone: the text goes on in the input, if that is free. Also when kestrel was quicker than its reply. */
function checkEdit() {
  if (!editing || editing.sending) return;
  const { slot, box, area } = editing, text = area.value, lost = !!text.trim() && text !== slot.b.text;
  const gone = !slots.includes(slot), had = box.contains(document.activeElement);
  if (!(S.busy || gone) || (lost && input.value)) {
    if (gone && box.parentNode !== log) { log.append(box); if (had) area.focus({ preventScroll: true }); }
    return showEdit();
  }
  endEdit();
  if (lost) {
    input.value = text;           // not `setInput`: an edit is not kept in the session of the browser
    fit();
    say('Your edited question is in the input now.');
  }
  if (had) input.focus();
}
function editKey(e) {
  if (e.key === 'Escape') { e.stopPropagation(); if (!e.isComposing && !editing.sending) { e.preventDefault(); cancelEdit(); } return; }
  if (e.key !== 'Enter' || e.isComposing || e.target !== editing.area) return;
  if (e.altKey) { e.preventDefault(); e.target.setRangeText('\n', e.target.selectionStart, e.target.selectionEnd, 'end'); sizeEdit(); }
  else if (!e.shiftKey) { e.preventDefault(); if (!e.repeat) sendEdit(); }
}

function grow(node, text) {
  if (text.startsWith(node.data)) { if (text.length > node.data.length) node.appendData(text.slice(node.data.length)); } else node.data = text;
}

function parsed(html) {
  const t = document.createElement('template');
  t.innerHTML = html;
  return t.content;
}
/** HTML of html.rs, with its buttons on code blocks, a frame for wide tables, and addresses that can be used by keyboard. */
function fromServer(html, done) {
  const root = parsed(html);
  for (const pre of root.querySelectorAll('pre')) {
    const lang = (pre.dataset.lang || '').toLowerCase();
    const box = h('div.code'), code = pre.querySelector('code') || pre;
    pre.replaceWith(box);
    const canShow = ['html', 'svg', 'markdown', 'md', 'htm'].includes(lang);
    box.append(h('div.tools', {}, h('span', {}, pre.dataset.lang || 'text'), done && canShow && h('button.act.preview', { 'data-act': 'preview', 'data-lang': lang }, 'Preview'), h('button.act', { 'data-act': 'code' }, 'Copy')), pre);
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

/** Quiet colours for the languages that the server does not know, like shell, JSON or CSS. Not a parser. */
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

function diffSum(text) {
  const lines = text.split('\n');
  return { names: lines.filter(l => l.startsWith('+++ ')).map(l => l.slice(4).replace(/^b\//, '').split('\t')[0]),
    plus: lines.filter(l => l[0] === '+' && !l.startsWith('+++ ')).length, minus: lines.filter(l => l[0] === '-' && !l.startsWith('--- ')).length };
}
/** The lines as code.rs made them, with their colours. */
function diffView(el, html) { el.replaceChildren(h('pre', { tabIndex: 0 }, parsed(html))); }

const KIND = { html: 'Web page', svg: 'Drawing', image: 'Picture', pdf: 'PDF', markdown: 'Document', code: 'Code', text: 'Text', csv: 'Table', audio: 'Sound', video: 'Video', server: 'Running site', webpage: 'Page' };

/** What Qwen made in a turn: one line each, which opens the panel. */
function cardRow(turn, list, pages) {
  let row = cards.get(turn);
  if (!row) cards.set(turn, row = h('div.made'));
  const now = JSON.stringify([list, pages.length]);
  if (row.now === now) return row;
  row.now = now;
  row.replaceChildren(...list.map(a => h('button', { onclick: () => openArtifact(a.id, true) }, h('b', {}, a.name), h('span', {}, `${KIND[a.kind] || a.kind}${a.versions > 1 ? `, version ${a.versions}` : ''}`))));
  if (pages.length) row.append(h('button', { onclick: () => openPages() }, h('b', {}, plural(pages.length, 'page') + ' read')));
  return row;
}

/** Before the first question: a greeting, and the input in the middle. Then it glides down, once. */
let said = 0;
function showStart() {
  const start = !S.busy && !editing && slots.every(s => s.b.k === 'note' && !s.b.text.includes('\n'));
  const app = $('app'), was = app.classList.contains('start');
  if (start) {
    const t = new Date().getHours(), late = t < 5 || t > 22;
    $('greeting').textContent = (late ? 'Still up' : t < 12 ? 'Morning' : t < 18 ? 'Afternoon' : 'Evening') + (S.user ? ', ' + S.user : '') + (late ? '?' : '.');
    const note = slots.at(-1);
    if (note && note.id !== said) { said = note.id; if (!/scheduled task/.test(note.b.text)) say(note.b.text); }   // those stand below
  }
  if (start === was) return;
  const from = $('perch').getBoundingClientRect().top;
  app.classList.toggle('start', start);
  if (start) fillOffers();
  const way = from - $('perch').getBoundingClientRect().top;
  if (!start && way && !still.matches) $('perch').animate([{ transform: `translateY(${way}px)` }, { transform: 'none' }], { duration: 620, easing: 'cubic-bezier(.3, 0, .15, 1)' });
}

const IDEAS = {
  chat: ['What takes the most space in my home folder?', 'Make a web page that shows how an RC low-pass filter works', 'Search the web: which news is there about KiCad?'],
  auto: ['Compare three open source logic analyzers', 'How do onion services work?', 'Which newspapers run a SecureDrop page?'],
  direct: ['Explain the Miller effect with an example', 'Why does a buck converter need a diode?', 'What does the C keyword volatile do?'],
  web: ['Compare three open source logic analyzers', 'What is new in the ESP32 family?', 'How far does LoRa reach in a city?'],
  dark: ['Which newspapers run a SecureDrop page?', 'Which search engines are there for onion pages?', 'Find the onion address of the Tor Project'],
  readonly: ['What is in this folder?', 'Explain the largest source file here', 'Which TODO notes are in these files?'],
};
/** Below the input of the start page: what there is to go on with, or examples. */
let offerNo = 0;
async function fillOffers() {
  if (!$('app').classList.contains('start')) return;
  const no = ++offerNo;
  let chat = null;
  if (allTools()) try { chat = (await get('chats')).chats[0]; } catch { /* then examples */ }
  if (no !== offerNo) return;
  const offer = (lead, name, note, onclick) => h('button', { onclick }, lead && h('span', {}, lead), h('b', {}, name), note && h('span', {}, note));
  const news = inbox.slice(0, 3).map(r => offer('New from', r.name, when(r.time), () => readResult(r)));
  const ideas = IDEAS[vm() ? S.mode : S.tools === 'full' ? 'chat' : S.tools === 'none' ? 'direct' : S.tools] || IDEAS.direct;
  $('offers').replaceChildren(...chat ? [offer('Go on with', chat.title || 'the last chat', when(chat.time), chatRow(true)(chat).run)] : [], ...news,
    ...chat ? [] : ideas.map(t => offer('', t, '', () => { setInput(t); input.focus(); })));
}
const readResult = r => reader(r.name, () => get('run', { name: r.file }), [], () => lookForResults().then(() => { fillOffers(); if (menu.open) fillMenu(at); }));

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
  if (items.length > 1 && !$('box').open) openPopup(el, items); else items.at(-1).run();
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
new ResizeObserver(() => { fit(); sizeEdit(); toBottom(); }).observe(scroller);

// ---------------------------------------------------------------- the header, the input and the row in it

const MODES = {
  chat: ['Laptop', 'Full access to this laptop: files, commands, the web, deep research. Never the dark web.'],
  auto: ['VM', 'Picks web or dark web for each question. No access to this laptop.'],
  direct: ['VM, no search', 'Answers from what the model knows. No access to this laptop.'],
  web: ['VM, web', 'Researches the normal web. No access to this laptop.'],
  dark: ['Dark web VM', 'Researches the dark web through Tor. No access to this laptop.'],
};
const THINK = { auto: 'Picks by question', off: 'Answers at once', low: 'A short look first', normal: 'For most work', high: 'For hard questions, takes longer' };
const DEPTH = { auto: 'Picks by question', plain: 'One quick search', short: 'A few sources', deep: 'Many sources and a second look, takes minutes' };
const LIMITS = { readonly: 'only reads files', web: 'web only, no files', none: 'no tools' };
const cap = s => s ? s[0].toUpperCase() + s.slice(1) : '';
const modeName = m => (MODES[m] || [m])[0];
const still = matchMedia('(prefers-reduced-motion: reduce)');

/** What Qwen does now, in a few words. */
function doing() {
  if (S.switching) return S.starting ? 'loading the model' : `starting ${S.switching}`;
  if (S.confirm) return 'waiting for your OK';
  const b = slots.at(-1)?.b;
  return b?.k === 'answer' ? 'writing' : b?.k === 'thinking' ? 'thinking' : b?.k === 'stage' ? b.label : b?.k === 'step' || b?.k === 'log' ? b.text : 'working';
}

/** Percent before compacting. null: not counted yet. */
const contextLeft = () => S.context ? Math.max(0, Math.floor(100 * (1 - S.context.used / S.context.limit))) : null;
function showContext() {
  const n = x => x.toLocaleString('en'), c = S.context;
  const d = dialog('Context of this chat', [
    h('p', {}, c ? `${n(c.used)} of ${n(c.limit)} tokens are used, ${contextLeft()} % is left.` : vm() ? 'Not counted in a VM mode: each question starts its research anew.' : 'It is counted again with the next answer.'),
    h('p', {}, S.compacted ? `Compacted ${plural(S.compacted, 'time')} so far.` : 'Not compacted so far.'),
    h('p', {}, `When ${vm() ? 'the chat gets long' : 'it is full'}, kestrel ${vm() ? '' : 'leaves out old tool output, or '}sums up its older part by itself and goes on.${allTools() ? ' The saved chat stays whole.' : ''}`)],
  [h('button.btn', { disabled: !!S.busy || !S.turns, onclick: () => { d.close(); run('/compact'); } }, 'Sum up now')]);
}
$('context').onclick = showContext;

let hintDoes = null;
function renderPerch() {
  $('mode').replaceChildren(h('i.dot'), h('b', {}, modeName(S.mode)), LIMITS[S.tools] ? ', ' + LIMITS[S.tools] : '');
  $('place').replaceChildren(h('i.dot'), !vm() ? 'Laptop' : S.mode === 'dark' ? 'VM · Tor' : 'VM · ephemeral');
  $('attach').hidden = !allTools();
  $('mic').hidden = !S.voice;
  $('chats').hidden = !vm() && !allTools();
  $('chats').title = vm() ? 'Saved answers' : 'Chats';
  $('chats').setAttribute('aria-label', $('chats').title);
  $('model').hidden = !!S.no_model;
  $('model').textContent = S.model;
  $('think').hidden = vm();                 // the VM has its own setting
  $('think').textContent = 'Thinking ' + S.think;
  const left = contextLeft(), context = [left !== null && `Context ${left} % left`, S.compacted && `compacted ${S.compacted}×`].filter(Boolean).join(', ');
  $('context').hidden = !context || !!S.no_model;
  $('context').textContent = context.replace(/^c/, 'C');
  $('context').title = 'How much room this chat has before kestrel sums up its older part';
  $('context').classList.toggle('low', left !== null && left < 20);
  const [text, does] = S.switching ? [] : S.no_model ? ['No model is running. Choose one', () => openMenu(MODELS)] : S.engine_ok === false ? ['The model does not answer', status]
    : [];
  hintDoes = does;
  $('hint').hidden = !text;
  $('hint').textContent = text || '';

  const on = !!S.busy, bird = $('bird'), error = !on && slots.at(-1)?.b.k === 'error';
  bird.classList.toggle('flies', on && !S.confirm);
  bird.classList.toggle('leans', !!S.confirm);
  bird.classList.toggle('ruffled', error);
  document.body.classList.toggle('busy', on);
  input.placeholder = S.starting ? 'Write already; it is sent when the model is ready' : S.switching ? '' : goalOn() ? 'Add something for the next step' : on ? 'Write the next message' : goalNeeds() ? (ASKS.test(S.goal.why) ? 'Answer Qwen here' : 'Tell Qwen what to change') : 'Ask, or / for everything';
  $('stop').hidden = !on && !goalOn();
  $('stop').textContent = S.switching ? 'Cancel' : 'Stop';
  $('stop').title = goalOn() ? 'Stop now and pause the goal (Esc)' : 'Esc';
  fit();
  clearInterval(busyTimer);
  $('doing').textContent = '';
  if (!on) return;
  const tick = () => {
    const s = Math.max(0, Math.floor((Date.now() - busyFrom) / 1000));
    $('doing').textContent = `${doing()}, ${s < 60 ? `${s} s` : `${Math.floor(s / 60)} min ${s % 60} s`}`;
  };
  tick();
  busyTimer = setInterval(tick, 1000);
}
$('stop').onclick = stop;
$('hint').onclick = () => hintDoes?.();
$('bird').onclick = () => openMenu();
$('mode').onclick = () => openMenu(WHERE);
$('model').onclick = () => openMenu(MODELS);
$('think').onclick = () => openMenu(THINKING);

/** New results of tasks: a dot on the menu button, or their names on the start page. */
let results = 0, inbox = [];
async function lookForResults() {
  let found = [];
  if (S.mode && allTools()) try { found = (await get('schedule')).inbox; } catch { /* then no dot */ }
  inbox = found;
  results = found.length;
  $('bird').classList.toggle('news', results > 0);
  $('bird').setAttribute('aria-label', results ? `Menu, ${plural(results, 'new task result')}` : 'Menu');
}

// ---------------------------------------------------------------- the menu: one sheet, one field, one list

// A page is { find, rows(words), more(words) }. A row is { name, note, value, on, off, bad, gap, keep, run | page }, { head } or { text }.
// `more` comes later, from the server. `keep`: the menu stays open.
let stack = [], rows = [], at = 0, fillNo = 0;
let filled = false, go = false;   // Enter before the list is there waits for it
const menu = $('menu'), find = $('find');

function openMenu(page = MAIN) {
  if (S.confirm) return;
  closePopup();
  closePicker();
  stack = [page];
  if (!menu.open) menu.showModal();
  showMenuPage();
}
function showMenuPage() {
  find.value = '';
  clearTimeout(findTimer);
  go = false;
  find.placeholder = stack.at(-1).find;
  $('back').hidden = stack.length < 2;
  if (!offline) say('');
  fillMenu();
}
function menuBack() { stack.pop(); if (stack.length) showMenuPage(); else menu.close(); }

async function fillMenu(stay = -1) {
  const no = ++fillNo, page = stack.at(-1), q = find.value.trim().replace(/^\//, '').toLowerCase();
  let list;
  filled = false;
  try {
    list = await page.rows(q);
    if (no === fillNo) drawMenu(list, stay);
    const more = q && page.more && await page.more(q);
    if (more?.length && no === fillNo) drawMenu([...list, ...more], at);
  } catch (e) { if (no === fillNo) drawMenu([...(list || []), { text: e.message }], stay); }
}
const hits = (list, q) => q ? list.filter(r => r.name && q.split(/\s+/).every(w => `${r.name} ${r.value || ''} ${r.note || ''} ${r.keys || ''}`.toLowerCase().includes(w))) : list;

function drawMenu(list, stay = -1) {
  rows = list.filter(r => r && r.name);
  let n = 0;
  $('rows').replaceChildren(...list.filter(Boolean).map(r => r.head ? h('h3', {}, r.head) : r.text ? h('p', {}, r.text)
    : withBin(r, h('div.row' + (r.gap ? '.gap-above' : '') + (r.bad ? '.bad' : ''), { id: 'row-' + n++, role: 'option', 'aria-disabled': r.off ? 'true' : null, title: typeof r.off === 'string' ? r.off : null, 'aria-current': r.on ? 'true' : null, onclick: () => useRow(r) },
      h('b', {}, r.name), r.value && h('i', {}, r.value), r.note && h('span', {}, r.note)))));
  if (!list.filter(Boolean).length) $('rows').replaceChildren(h('p', {}, 'Nothing has this name.'));
  at = Math.min(stay >= 0 ? stay : Math.max(0, rows.findIndex(r => r.on)), rows.length - 1);
  markRow();
  if (stay < 0 && at <= 0) $('rows').scrollTop = 0;
  filled = true;
  if (go) { go = false; useRow(rows[at]); }
}
function markRow() {
  [...$('rows').querySelectorAll('.row')].forEach((e, i) => { if (e.nextSibling?.matches('.bin')) e.nextSibling.tabIndex = i === at ? 0 : -1; e.setAttribute('aria-selected', String(i === at)); if (i === at) e.scrollIntoView({ block: 'nearest' }); });
  if (at >= 0) find.setAttribute('aria-activedescendant', 'row-' + at); else find.removeAttribute('aria-activedescendant');
}
function useRow(r) {
  if (!r) return;
  if (r.off) return typeof r.off === 'string' ? say(r.off) : undefined;
  if (r.page) { stack.push(r.page); return showMenuPage(); }
  if (!r.keep) { menu.close(); input.focus(); }
  r.run();
}
let findTimer = 0;
find.addEventListener('input', () => {
  clearTimeout(findTimer);
  filled = go = false;
  if (stack.at(-1).slow) findTimer = setTimeout(fillMenu, 180); else fillMenu();
});
$('back').onclick = () => { menuBack(); find.focus(); };
menu.addEventListener('keydown', e => {
  if (e.target.matches('.bin')) { if (e.key === 'Enter') return; if (/^(Arrow|Page)/.test(e.key)) find.focus(); }
  const to = { ArrowDown: at + 1, ArrowUp: at - 1, PageDown: Math.min(at + 8, rows.length - 1), PageUp: Math.max(at - 8, 0) }[e.key];
  if (to !== undefined && rows.length) { e.preventDefault(); at = (to + rows.length) % rows.length; markRow(); }
  else if (e.key === 'Enter') { e.preventDefault(); if (e.repeat || e.target === $('back')) { if (!e.repeat) menuBack(); } else if (filled) useRow(rows[at]); else go = true; }
  else if (e.key === 'Escape' || (e.key === 'Backspace' && !find.value && stack.length > 1)) { e.preventDefault(); e.stopPropagation(); menuBack(); }
});
menu.addEventListener('cancel', e => e.preventDefault());
menu.addEventListener('click', e => { if (e.target === menu) menu.close(); });
menu.addEventListener('close', () => { clearTimeout(findTimer); go = false; fillNo++; $('rows').replaceChildren(); });

/** Something runs that this must not disturb. While the first model loads, all that needs no model works. */
const WORKING = 'Qwen is working. Stop it or wait to change this.';
const blocked = () => S.busy && !S.starting ? WORKING : '';
/** The same for what needs the model. Both say why: the reason of a grey row. */
const needsModel = () => S.starting ? 'The model is loading. What is grey works when it is ready.' : S.busy ? WORKING : '';
const wait = (why = blocked()) => why && { text: why };
const choices = (cmd, now, set) => Object.entries(set).map(([k, note]) => ({ name: cap(k), note, on: k === now, off: blocked(), run: () => k !== now && run(`/${cmd} ${k}`) }));
const modeRows = () => Object.entries(MODES).map(([k, m]) => ({ name: k === 'auto' ? 'VM, picks by itself' : m[0], note: m[1], on: S.mode === k, off: needsModel() || (k !== 'chat' && S.tools !== 'full'), keys: 'mode ' + k, run: () => setMode(k) }));

const WHERE = { find: 'Where Qwen works', rows: q => [wait(needsModel()), ...hits(modeRows(), q), S.tools !== 'full' && { text: 'This session was started with --tools, which works in laptop mode only.' }] };
const THINKING = { find: 'How much Qwen thinks', rows: q => [wait(), vm() && { text: 'Used in laptop mode only. The VM has its own setting.' }, ...hits(choices('think', S.think, THINK), q)] };
const RESEARCH = { find: 'How deep Qwen researches', rows: q => [wait(), ...hits(choices('profile', S.profile, DEPTH), q)] };
const COLOURS = { find: 'Colours', rows: q => hits(Object.entries({ dark: 'Dark', light: 'Light', auto: 'As the system' }).map(([k, name]) => ({ name, on: (kept('colours') || 'dark') === k, keep: true, run: () => { setTheme(k); fillMenu(); } })), q) };
const MODELS = {
  find: 'Models',
  async rows(q) {
    const d = await get('models');
    return [wait(needsModel()), ...hits(d.models.map(m => ({ name: m.name, value: m.name === d.default ? 'default' : '', note: [m.description, m.server && 'Laptop mode only.'].filter(Boolean).join(' '), on: !S.no_model && m.name === S.model,
      off: needsModel() || (m.server && ['auto', 'direct', 'dark'].includes(S.mode)), run: () => (S.no_model || m.name !== S.model) && run('/model ' + m.name) })), q),
    ...hits((d.skipped || []).map(m => ({ name: m.name, note: 'Cannot be used: ' + m.why, off: true })), q), { text: 'Changing takes a while. The chat stays.' }];
  },
};
const LIBRARY = {
  find: 'Library',
  rows: q => hits([
    allTools() && { name: 'Notes', note: 'Saved facts across chats', keys: 'memory notes', page: NOTES },
    allTools() && { name: 'Packs', note: 'Your own notes for a subject', keys: 'pack subject', page: PACKS },
    (vm() || allTools()) && { name: savedWord(), note: vm() ? 'Saved answers from VM sessions' : 'Answers kept with their sources', keys: 'dossier saved', page: DOSSIERS },
  ].filter(Boolean), q),
};
const EXPORT = {
  find: 'Export and copy',
  rows: q => [!q && wait(needsModel()), ...hits([
    { name: 'Copy the last answer', keys: 'copy', run: copyLast },
    !vm() && { name: 'Copy the last code block', keys: 'copy code', run: copyCode },
    !vm() && { name: 'Hand this chat over to a cloud AI', note: 'As one text, without what looks like a password', keys: 'handoff', off: needsModel(), run: handoff },
    allTools() && { name: 'Export Markdown', note: 'This chat as a file, without what looks like a password', keys: 'export download file', run: exportChat },
  ].filter(Boolean), q)],
};
const SYSTEM = {
  find: 'System',
  rows: q => hits([
    { name: 'Model', value: S.no_model ? 'none' : S.model, keys: 'model', page: MODELS },
    { name: 'Colours', value: { dark: 'Dark', light: 'Light', auto: 'As the system' }[kept('colours') || 'dark'], keys: 'theme colours dark light', page: COLOURS },
    { name: 'Status', keys: 'status ram memory', run: status },
    allTools() && { name: 'What is installed for kestrel', note: 'Which parts are on, off or missing', keys: 'setup settings', off: blocked(), run: () => run('/setup') },
  ].filter(Boolean), q),
};
const MORE = {
  find: 'More',
  rows: q => [!q && wait(needsModel()), ...hits([
    { name: 'Answer the last question again', keys: 'regenerate retry', off: !canRepeat(), run: regenerate },
    { name: allThinking ? 'Hide all thinking' : 'Show all thinking', value: 'Alt+T', run: toggleThinking },
    { name: 'Sum up the older part of this chat', note: 'Makes room when the context is nearly full', keys: 'compact', off: needsModel(), run: () => run('/compact') },
    !vm() && { name: 'Show the last file changes', gap: true, keys: 'diff', off: blocked(), run: () => run('/diff') },
    !vm() && { name: 'Undo the last file changes', keys: 'undo', off: blocked() || !S.undo, run: () => run('/undo') },
    !vm() && { name: 'Open the last result again', keys: 'open', off: blocked(), run: () => run('/open') },
    allTools() && { name: 'Add a picture or file', keys: 'see attach upload', gap: true, run: () => $('file').click() },
    { name: 'Speak instead of typing', value: 'Alt+V', keys: 'voice microphone dictate', gap: !allTools(), run: speak },
    allTools() && { name: 'Show Qwen the picture on the clipboard', keys: 'see', off: needsModel(), run: () => run('/see') },
    canCheck() && { name: 'Check my public footprint…', note: 'What anybody can find about you on the web', keys: 'footprint osint privacy search me', gap: true, off: needsModel(), run: footprint },
    canCheck() && { name: 'Earlier checks of my footprint', keys: 'osint list', off: needsModel(), run: () => run('/footprint list') },
    allTools() && S.turns > 0 && { name: 'Delete this chat', keys: 'remove', bad: true, gap: true, off: blocked(), run: () => deleteChat() },
    { name: 'Commands and keys', keys: 'help', gap: true, run: help }].filter(Boolean), q)],
};
const mainRows = () => [
  { name: 'New chat', value: 'Alt+N', keys: 'clear', run: newChat },
  allTools() && { name: 'Chats', keys: 'resume', page: CHATS },
  S.goal && { name: 'Goal', value: goalPlace() || cap(S.goal.state), keys: 'steps checklist', run: openGoal },
  allTools() && !goalOpen() && { name: 'Work towards a goal…', keys: 'goal', off: needsModel(), run: newGoal },
  allTools() && { name: 'Ask for a checked answer…', keys: 'sure reliable verify', off: needsModel(), run: newSure },
  { name: 'Where Qwen works', value: modeName(S.mode), keys: 'mode', gap: true, page: WHERE },
  { name: 'Thinking', value: cap(S.think), page: THINKING },
  { name: 'Research', value: cap(S.profile), keys: 'profile', page: RESEARCH },
  (vm() || allTools()) && { name: 'Library', value: vm() ? savedWord() : 'Notes, packs, dossiers', keys: 'notes memory pack dossier saved', gap: true, page: LIBRARY },
  allTools() && { name: 'Skills', keys: 'skill instructions', page: SKILLS },
  allTools() && { name: 'Learning', keys: 'learn failures rules tests mistakes', page: LEARN },
  allTools() && { name: 'Tasks', value: results ? `${results} new` : '', keys: 'schedule', page: TASKS },
  { name: vm() ? 'Pages read' : 'Side panel', value: S.artifacts.length ? String(S.artifacts.length) : 'empty', keys: 'panel', gap: true, run: () => togglePanel() },
  { name: 'Export', keys: 'copy handoff download markdown', page: EXPORT },
  { name: 'System', value: S.no_model ? 'no model' : S.model, keys: 'model status setup colours theme', page: SYSTEM },
  { name: 'More', page: MORE },
  { name: 'Quit kestrel', bad: true, gap: true, run: quit },
].filter(Boolean);
const COMMANDS = /^(footprint|osint|mode|model|profile|think|compact|open|copy|handoff|see|diff|undo|resume|memory|dossier|schedule|skills|skill|pack|learn|clear|status|help|goal|sure|setup)\b/;
const MAIN = {
  find: 'Search, or choose',
  rows(q) {
    if (!q) return mainRows();
    const as = (label, list) => list.map(r => ({ ...r, name: `${label}: ${r.name}`, note: '', keys: `${r.keys || ''} ${label}` }));
    const all = [...mainRows(), ...LIBRARY.rows(''), ...EXPORT.rows(''), ...SYSTEM.rows(''), ...MORE.rows(''), ...as('Mode', modeRows()), ...as('Thinking', choices('think', S.think, THINK)), ...as('Research', choices('profile', S.profile, DEPTH))];
    const first = r => `${r.name} ${r.keys || ''}`.toLowerCase().split(' ').some(w => w === q) ? 0 : r.name.toLowerCase().startsWith(q) ? 1 : 2;
    const typed = find.value.trim().replace(/^\//, '');
    return [...hits(all, q).map(r => ({ ...r, on: false, gap: false })).sort((a, b) => first(a) - first(b)), COMMANDS.test(q) && q.includes(' ') && { name: 'Run /' + typed, off: !GOAL_NOW.test('/' + typed) && blocked(), run: () => run('/' + typed) }].filter(Boolean);
  },
  async more(q) {
    if (!allTools()) return [];
    await new Promise(ok => setTimeout(ok, 150));
    if (find.value.trim().replace(/^\//, '').toLowerCase() !== q) return [];
    const list = (await get('chats', { q })).chats.slice(0, 8).map(chatRow(true));
    return list.length ? [{ head: 'Chats' }, ...list] : [];
  },
};

// ---------------------------------------------------------------- a small list at a button

let popupBtn = null;
/** items: { name, note, on, off, run } */
function openPopup(btn, items) {
  const again = popupBtn === btn;
  closePopup();
  if (again) return;
  popupBtn = btn;
  btn.setAttribute('aria-expanded', 'true');
  const m = $('popup');
  m.replaceChildren(...items.filter(Boolean).map(i => h('button', { role: 'menuitem', 'aria-disabled': i.off ? 'true' : null, 'aria-current': i.on ? 'true' : null, tabIndex: -1,
    onclick: () => { if (i.off) return; closePopup(); if (btn.isConnected) btn.focus(); i.run(); } }, h('b', {}, i.name), i.note && h('span', {}, i.note))));
  m.hidden = false;
  const r = btn.getBoundingClientRect(), up = r.bottom > innerHeight * 0.6;       // low on the page it opens upwards
  m.style.top = up ? '' : r.bottom + 6 + 'px';
  m.style.bottom = up ? innerHeight - r.top + 6 + 'px' : '';
  m.style.left = Math.max(8, Math.min(r.left, innerWidth - m.offsetWidth - 8)) + 'px';
  m.style.maxHeight = (up ? r.top : innerHeight - r.bottom) - 20 + 'px';
  (m.querySelector('[aria-current]') || m.querySelector('button'))?.focus();
}
function closePopup() {
  if (!popupBtn) return;
  popupBtn.setAttribute('aria-expanded', 'false');
  popupBtn = null;
  $('popup').hidden = true;
}
$('popup').addEventListener('keydown', e => {
  const all = [...$('popup').querySelectorAll('button')], i = all.indexOf(document.activeElement);
  const to = { ArrowDown: i + 1, ArrowUp: i - 1, Home: 0, End: all.length - 1 }[e.key];
  if (to !== undefined) { e.preventDefault(); all.at(to % all.length)?.focus(); }
  if (e.key === 'Tab') { const b = popupBtn; closePopup(); b?.focus(); }
});
document.addEventListener('pointerdown', e => { if (popupBtn && !$('popup').contains(e.target) && !popupBtn.contains(e.target)) closePopup(); });
addEventListener('blur', () => { if (document.activeElement?.tagName === 'IFRAME') closePopup(); });

// ---------------------------------------------------------------- what the rows do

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

function copyCode() {
  const code = [...log.querySelectorAll('.answer')].at(-1)?.querySelectorAll('.code pre');
  if (code?.length) copy([...code].at(-1).textContent.replace(/\n$/, ''), 'the last code block'); else say('The last answer has no code block.', true);
}
function copyLast() {
  const a = slots.findLast(s => s.b.k === 'answer' && s.b.md);
  if (a) copy(a.b.md, 'the last answer'); else say('There is no answer to copy yet.', true);
}
async function handoff() {
  const q = await question('Hand over to a cloud AI', 'kestrel copies this chat as one text and saves it. Passwords and keys that it recognises are left out. Read it before you paste it somewhere.', 'Copy the text', { ask: 'What should the other AI answer? (optional)' });
  if (q !== null) run(('/handoff ' + q).trim());
}
/** The direct mode searches nothing. */
const canCheck = () => vm() ? S.mode !== 'direct' : allTools();
/** Makes the command from the fields. kestrel asks before anything is sent. */
function footprint() {
  const field = (id, label, hint) => [h('label', { for: id }, label), h('input', { type: 'text', id, placeholder: hint, autocomplete: 'off' })];
  const value = id => $(id).value.trim().replace(/\s+/g, ' ');
  const err = h('p.bad', { role: 'alert' });
  const dark = canDark() && h('input', { type: 'checkbox', id: 'fp-dark' });
  const go = async () => {
    const name = value('fp-name').replace(/["“”„]/g, ''), about = value('fp-about');
    const words = [name && `"${name}"`, value('fp-users'), value('fp-mails'), value('fp-phone')].filter(Boolean);
    if (!words.length) { err.textContent = 'Fill in at least one of the first four.'; return $('fp-name').focus(); }
    const text = ['/footprint', ...words.map(w => w.replace(/,/g, ' ')), dark && dark.checked && '--dark', about && 'about: ' + about].filter(Boolean).join(' ');
    try { await post({ do: 'send', text }); d.close(); } catch (e) { err.textContent = e.message; }
  };
  const d = dialog('Check my public footprint', [
    h('p', {}, 'Looks for what anybody can find about you, or about somebody in your family who agreed. Phone numbers, emails and addresses that it finds are shown masked. kestrel asks once more before it starts.'),
    h('div.fields', {}, ...field('fp-name', 'Full name', 'Jane Example'), ...field('fp-users', 'Usernames, at most 3', 'janex jane_e'), ...field('fp-mails', 'Emails, at most 2', 'jane@example.com'), ...field('fp-phone', 'Phone number', '+91 98765 43210'), ...field('fp-about', 'Words about you: town, school, employer', 'Pune, Example School')),
    dark && h('label.check', {}, dark, ' Also look on the dark web, for the emails, usernames and phone number only'),
    err].filter(Boolean), [h('button.btn.main', { onclick: go }, 'Go on')]);
  d.querySelectorAll('.fields input').forEach(i => { i.spellcheck = false; i.onkeydown = e => { if (e.key === 'Enter') { e.preventDefault(); go(); } }; });
  $('fp-name').focus();
}
const canDark = () => vm() && ['auto', 'dark'].includes(S.mode);
/** The server makes the text, because it knows what looks like a password. */
async function exportChat() {
  try {
    const { text, questions, hidden } = await get('export');
    const url = URL.createObjectURL(new Blob([text], { type: 'text/markdown' }));
    // only digits and "-", in the time of this laptop
    const name = `kestrel-${new Date().toLocaleString('sv').replace(/\D+/g, '-')}.md`;
    h('a', { href: url, download: name }).click();
    setTimeout(() => URL.revokeObjectURL(url), 60000);
    say(`Exported ${plural(questions, 'question')} to ${name}.` + (S.busy ? ' What runs now is not in it.' : '') + (hidden ? ` ${plural(hidden, 'line')} removed that looked like a password or key.` : ''));
  } catch (e) { say(e.message, true); }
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
  const list = o => h('dl', {}, ...Object.entries(o).flatMap(([k, t]) => [h('dt', {}, k), h('dd', {}, t)]));
  dialog('Commands and keys', [list({ 'Menu button, Ctrl+K, /': 'The menu. Type there to find anything, also old chats', Enter: 'Send. While Qwen works, the message waits for its turn', 'Shift+Enter, Alt+Enter': 'New line', Esc: 'Stop, or go back', 'Up in the empty input': 'Earlier questions', 'PgUp, PgDn': 'Scroll', 'Alt+N': 'New chat', 'Alt+P': 'Side panel', 'Alt+T': 'Show or hide thinking', 'Alt+V': 'Speak instead of typing' }),
    h('p', {}, '@path puts a file into the question. @path:10-20 takes only these lines.'), h('p', {}, 'The commands of the terminal work here, too: type them whole, for example /think high.')], [], 'wide');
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
  closePopup();
  closePicker();
  for (const d of [$('box'), menu]) if (d.open) d.close();
  // "why\ntool\n  name: value…": each value in its own box, so its line breaks can be shown and cannot pose as another line.
  const lines = c.text.replace(/\s+$/, '').split('\n');
  const args = lines.slice(2).map(l => /^ {2}([\w.-]{1,60}): (.*)$/.exec(l));
  const tool = lines.length > 2 && /^[\w.:-]+$/.test(lines[1]) && args.every(Boolean);
  $('ask-why').replaceChildren(...(tool ? [lines[0]] : inColumns(c.text)));
  $('ask-args').replaceChildren(...(tool ? [h('p.tool', {}, 'Tool: ', h('b', {}, lines[1])), ...args.map(a => h('div', {}, h('b', {}, a[1]), h('pre', {}, unquote(a[2]))))] : []));
  $('ask-err').textContent = '';
  $('ask-no').disabled = false;
  $('ask-mic').hidden = !S.voice;
  if (!$('ask-mic').hasChildNodes()) $('ask-mic').replaceChildren(icon('mic'));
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
$('ask-mic').onclick = () => speak();

// ---------------------------------------------------------------- input

const input = $('input');
let files = [];                   // {name, image, upload, token, url, state}
let sent = JSON.parse(sessionStorage.getItem('sent') || '[]');
let sentHere = [...sent];         // those of laptop mode
/** `/footprint` names a person: the line is kept nowhere. */
const isPrivate = t => /^\s*\/(footprint|osint)\b/i.test(t);
/** A browser can write its session to the disk, so nothing that is typed in a VM mode goes there. */
function keepDraft(t) {
  if (S.mode === 'chat' && !isPrivate(t)) sessionStorage.setItem('draft', t);
  else if (S.mode) sessionStorage.removeItem('draft');
}
let back = -1;                    // place in the earlier questions
let sending = false;

function fit() {
  const send = $('send'), word = S.busy ? 'Queue' : 'Send';
  send.disabled = !(input.value.trim() || files.length);
  send.hidden = !!S.switching && !S.starting || !!S.busy && send.disabled;     // beside Stop only when there is something to send
  send.title = S.busy ? word : 'Send (Enter)';
  send.setAttribute('aria-label', word);
  input.style.height = 'auto';
  input.style.height = Math.min(input.scrollHeight, innerHeight * 0.35) + 'px';
}
function setInput(t) {
  input.value = t;
  input.setSelectionRange(t.length, t.length);
  fit();
  input.focus();
  keepDraft(t);
}
input.addEventListener('input', () => {
  if (input.value === '/') { setInput(''); return openMenu(); }
  back = -1;
  fit();
  keepDraft(input.value);
  forgive();
  pick();
});
input.addEventListener('click', pick);
input.addEventListener('blur', () => setTimeout(() => { if (document.activeElement !== input) closePicker(); }, 150));

$('perch').addEventListener('submit', e => { e.preventDefault(); submit(); });

async function submit() {
  const text = input.value.trim();
  if (sending || (!text && !files.length)) return;
  if (/^\/stop$/i.test(text)) { setInput(''); return stop(); }
  if (voice.state !== 'off') return say('Not sent: what you say is not in the input yet.');
  if (/^\/voice$/i.test(text)) { setInput(''); return speak(); }
  if (S.switching && !S.starting) return say('Send it when the model is ready. Your text stays here.');
  if (files.some(f => f.state === 'loading')) return say('A file is still on its way.');
  if (/^\/(quit|exit|q)$/i.test(text)) { setInput(''); return quit(); }
  // one picture alone is described at once; of several, or with other files, Qwen looks at each itself
  const pic = files.length === 1 && files[0].image && !S.starting ? files[0] : null, rest = pic ? '' : files.map(f => f.token).join(' ');
  if (files.some(f => f.image) && /^\/\w/.test(text)) return say('A command cannot take a picture. Remove one of them.', true);
  const whole = [text, rest].filter(Boolean).join(' ');
  const laptop = S.mode === 'chat';  // before a /mode changes it
  const waits = !!S.busy && !GOAL_NOW.test(text) && !(S.starting && /^\/(?!skill\s+\S+\s+\S)/i.test(text));     // then kestrel queues it, and the reader stays where they are
  sending = true;
  try {
    const r = await post(pic ? { do: 'see', image: pic.upload, question: whole } : { do: 'send', text: whole });
    const add = list => [...list.filter(t => t !== text), text].slice(-50);
    const keep = text && !isPrivate(text);
    if (keep) sent = add(sent);
    if (vm()) fillShelf();          // "save this as NAME"
    if (keep && laptop) { sentHere = add(sentHere); sessionStorage.setItem('sent', JSON.stringify(sentHere)); }
    if (input.value.trim() === text) setInput('');
    for (const f of files) if (f.url) URL.revokeObjectURL(f.url);
    files = [];
    showFiles();
    if (waits) $('live').textContent = goalOn() ? 'Your message waits for the next step.' : S.starting ? 'Your message waits for the model.' : 'Your message waits until Qwen is done.'; else { follow = true; toBottom(); }
    say(r.text || '');
  } catch (e) { say(`Not sent: ${e.message} Your text is still here.`, true); }
  sending = false;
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

// ---------------------------------------------------------------- messages that wait while Qwen works

const taking = new Set();         // ids that were taken out by a click, here or in another tab
let stopping = false;             // Stop was pressed here, and the turn has not ended yet
let held = [];                    // what left the queue in this turn without a start: to give back when it ends
let newestAsk = 0;                // id of the last user block when the queue was looked at

function stop() { stopping = true; takeOver(); act({ do: 'stop' }); }

/** kestrel empties the queue at Stop, before the turn ends, or together with an error: these texts come back into the input. */
function lookAtQueue(old, mode) {
  let gone = old.filter(q => !taking.has(q.id) && !S.queued.some(n => n.id === q.id));
  const all = gone.length, asks = slots.filter(s => s.b.k === 'user');
  for (const s of asks) if (s.id > newestAsk) {         // this one started
    const i = gone.findIndex(q => q.text.trim() === s.b.text.trim());
    if (i >= 0) gone.splice(i, 1);
  }
  newestAsk = asks.at(-1)?.id || 0;
  // One that needs no answer ("save this as NAME") goes in the moment the next one starts, and leaves no user block.
  // A goal takes them into its next round, with or without one.
  if (S.busy) { if (gone.length === all && !S.queued.length && (stopping || !goalOn())) held.push(...gone); return; }
  const last = slots.at(-1)?.b, failed = last?.k === 'error' || last?.state === 'failed';
  // A goal that pauses gives them back, too.
  if (!failed && !stopping && S.goal?.state !== 'paused' && !held.length) gone = [];
  const lost = [...held, ...gone];
  if (lost.length && lastUsed && mode === S.mode) {
    giveBack(lost.map(q => q.text));
    say(lost.length > 1 ? 'The waiting messages are in the input again.' : 'The waiting message is in the input again.');
  }
  stopping = false;
  held = [];
}
/** Before what is typed there, and the cursor stays at its place in that. */
function giveBack(texts) {
  const end = input.value.length - input.selectionEnd;
  closePicker();
  back = -1;
  input.value = [...texts, input.value].filter(t => t.trim()).join('\n\n');
  input.setSelectionRange(input.value.length - end, input.value.length - end);
  fit();
  keepDraft(input.value);
}
async function takeOut(q, edit) {
  if (taking.has(q.id)) return;
  taking.add(q.id);
  const ok = await act({ do: 'unqueue', id: q.id });
  if (!ok) return taking.delete(q.id);
  tabs.postMessage(q.id);
  if (edit) { giveBack([q.text]); input.focus(); }
}

function renderQueue() {
  const list = $('queue'), old = [...list.children], had = old.findIndex(c => c.contains(document.activeElement));
  list.replaceChildren(...S.queued.map(q => old.find(c => c.q.id === q.id) || Object.assign(h('li', {},
    h('button.waiting', { title: 'Edit this message', onclick: () => takeOut(q, true) }, q.text.slice(0, 300)),
    iconBtn('close', 'Remove from the queue', () => takeOut(q))), { q })));
  if (had < 0 || list.contains(document.activeElement)) return;
  // Removed by its button: on to the next one. Gone by itself: not to a button that would now mean another message.
  const next = taking.has(old[had].q.id) && list.children[Math.min(had, list.children.length - 1)];
  (next ? next.lastChild : input).focus();
}

// With kestrel open in several tabs only the one used last gets the texts back, or they would be sent twice. A number is
// the id of a message that was taken out there.
let lastUsed = true;
const tabs = new BroadcastChannel('kestrel');
tabs.onmessage = e => {
  if (typeof e.data !== 'number') { lastUsed = e.data === 'closed'; return; }
  taking.add(e.data);
  held = held.filter(q => q.id !== e.data);
};
function takeOver() { lastUsed = true; tabs.postMessage('used'); }
addEventListener('focus', takeOver);
addEventListener('pagehide', () => { if (lastUsed) tabs.postMessage('closed'); });
if (!document.hidden) takeOver();

let picks = [], picked = 0, pickNo = 0, pickSpan = null;
async function pick() {
  const no = ++pickNo, at = input.selectionStart, before = input.value.slice(0, at);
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
function showPicks(list, head) {
  picks = list;
  picked = 0;
  if (!list.length) return closePicker();
  $('picker').replaceChildren(h('div.head', {}, head), ...list.map((p, i) => h('div.opt', { id: 'opt-' + i, role: 'option', onpointerdown: e => { e.preventDefault(); picked = i; usePick(); } }, p.name)));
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
    if (files.length >= 10) { say('At most 10 files go with one message.', true); break; }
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
  fit();
}
$('attach').onclick = () => $('file').click();
$('file').onchange = () => { addFiles([...$('file').files]); $('file').value = ''; };
document.addEventListener('paste', e => { const l = [...e.clipboardData?.files || []]; if (l.length && !ask.open) { e.preventDefault(); addFiles(l); } });
const hasFiles = e => e.dataTransfer?.types.includes('Files');
document.addEventListener('dragover', e => { if (hasFiles(e)) { e.preventDefault(); $('drop').hidden = !allTools(); } });
document.addEventListener('dragleave', e => { if (!e.relatedTarget) $('drop').hidden = true; });
document.addEventListener('drop', e => { $('drop').hidden = true; if (hasFiles(e)) {
  e.preventDefault();
  if (ask.open) return;
  const folders = [...e.dataTransfer.items].filter(i => i.webkitGetAsEntry?.()?.isDirectory).map(i => i.getAsFile()?.name);
  addFiles([...e.dataTransfer.files].filter(f => !folders.includes(f.name)));
  if (folders.length) say('A folder cannot be added. Write its path instead.', true);
} });

// Speaking instead of typing: voice.js records, kestrel writes it down, puts the words in the input, and sends when voice is enabled.
const voice = new Voice({
  send: transcribe,
  show: showVoice,
  put: putWords,
  fail: text => {
    if (ask.open) { $('ask-err').textContent = text; $('live').textContent = text; return; }
    say(text, true);
    if (!elsewhere()) input.focus();
  },
});
function transcribe(wav, signal) { return api('transcribe', { method: 'POST', headers: { 'Content-Type': 'audio/wav' }, body: wav, signal }); }
/** The keys go to the Tor window now: nothing here may take them back. */
function elsewhere() { return document.activeElement?.id === 'tor-screen'; }
/** The side panel lies over the chat, so nobody would see that the microphone is open. */
const covered = () => document.body.classList.contains('full') || (covers() && !$('panel').hidden);
async function speak() {
  if (voice.state === 'on') return voice.end();
  if (voice.state !== 'off') return;
  if (S.voice) {
    if (!ask.open && covered()) { setFull(false); if (covers()) showPanel(false); }
    if (!offline) say('');
    if (ask.open) $('ask-err').textContent = 'Listening… say yes, no, or pause to finish.';
    closePicker();
    if (!ask.open) input.focus();
    return voice.start();
  }
  // kestrel says what is missing when it gets something to write down: here a second of nothing
  try { await transcribe(Voice.toWav([new Float32Array(16000)])); } catch (e) { dialog('Speak instead of typing', [h('p', {}, e.message)]); }
}
function showVoice({ state, secs, level }) {
  const row = $('speak'), mic = $('mic'), askMic = $('ask-mic');
  if (row.dataset.is !== state) {
    const text = state === 'on' ? 'End the recording' : 'Speak instead of typing';
    row.dataset.is = state;
    row.hidden = state === 'off' || ask.open;
    $('speak-text').textContent = { off: '', asking: 'Waiting for the microphone. The browser may ask you', on: 'Listening — pause to send, or Enter', writing: 'Writing it down…' }[state];
    $('speak-level').replaceChildren(...(state === 'on' ? Array.from({ length: 24 }, () => h('i')) : []));
    mic.replaceChildren(icon(state === 'on' ? 'square' : 'mic'));
    mic.title = state === 'on' ? text : text + ' (Alt+V)';
    mic.setAttribute('aria-label', text);
    mic.disabled = state === 'asking' || state === 'writing';
    if (askMic) {
      askMic.hidden = !S.voice;
      askMic.replaceChildren(icon(state === 'on' ? 'square' : 'mic'));
      askMic.title = state === 'on' ? 'Stop listening' : 'Answer by voice (Alt+V)';
      askMic.setAttribute('aria-label', askMic.title);
      askMic.disabled = state === 'asking' || state === 'writing';
    }
    if (ask.open && state === 'writing') $('ask-err').textContent = 'Writing it down…';
    if (state !== 'off') $('live').textContent = { asking: 'Waiting for the microphone.', on: 'Listening. Pause to finish, Enter ends, Escape throws it away.', writing: 'Writing it down.' }[state];
  }
  $('speak-time').textContent = state === 'on' ? `${Math.floor(secs / 60)}:${String(Math.floor(secs % 60)).padStart(2, '0')} of 2:00` : '';
  if (state !== 'on') return;
  if (!ask.open && covered()) return voice.end();
  const bars = $('speak-level');
  bars.hidden = level === null;
  bars.append(bars.firstChild);         // the newest at the right
  bars.lastChild.style.height = Math.round(15 + 85 * (level || 0)) + '%';
}
/** Spoken command text normalized (lowercased, punctuation to spaces) with optional short filler words stripped. */
const voiceCmd = t => t.toLowerCase().replace(/[^a-z0-9'\s]/g, ' ').replace(/\s+/g, ' ').trim();
const VOICE_LEAD = /^(?:(?:ok|okay|hey|hi|yo|please|pls|um|uh|ah|well|just|actually|wait|hold on|kestrel|can you|could you)\s+)+/;
const VOICE_TAIL = /(?:\s+(?:please|pls|now|right now|that|this|everything|for now|thanks|thank you)|(?<!\bdo)\s+it)+$/;
const voiceCore = t => {
  const c = voiceCmd(t);
  return c.split(' ').length <= 5 ? c.replace(VOICE_LEAD, '').replace(VOICE_TAIL, '').trim() : c;
};
const voiceIs = (set, t) => {
  const c = voiceCmd(t);
  return set.has(c) || (c.split(' ').length <= 5 && set.has(voiceCore(t)));
};
const VOICE_STOP = new Set(['stop', 'cancel', 'hold on', 'wait', 'abort', 'never mind', 'nevermind', 'stop that', 'stop it', 'quit']);
const VOICE_YES = new Set(['yes', 'yeah', 'yep', 'approve', 'allow', 'go ahead', 'okay', 'ok', 'confirm', 'do it', 'yes do it', 'yeah do it', 'yep do it', 'proceed']);
const VOICE_DONE = new Set(['done', 'finished', 'ready', 'solved', 'continue', 'resume']);
const VOICE_NO = new Set(['no', 'nope', 'deny', 'decline', 'reject', 'cancel', 'stop', "don't", 'do not', 'no cancel', 'no stop']);
/** True when a confirmation prompt covers risky actions (pay, delete, send, install, terminal, devtools, own/private files, schedules). */
function isRiskyConfirm(text) {
  const low = (text || '').toLowerCase();
  const headers = [
    'may pay, delete, send or install',
    'goes into a terminal',
    'developer tools of the browser',
    'program from the internet',
    'send something from your laptop',
    "kestrel's own files",
    'passwords, keys or other private data',
    'scheduled tasks',
    'this terminal has reached the internet',
    'cannot show for sure what enter runs',
  ];
  if (headers.some(p => low.includes(p))) return true;
  return /\b(buy|pay|purchase|order|checkout|delete|erase|remove|uninstall|install|send|publish|transfer|authorize|donate|subscribe|f12|bash|pty_open|pty_write|pty_send)\b|shift\s*\+\s*del|javascript:|about:config/.test(low);
}
function putWords(text) {
  if (S.voice && S.confirm && ask.open) {
    if (voiceIs(VOICE_NO, text)) {
      $('live').textContent = 'Denied by voice.';
      answer(false);
      return;
    }
    const isHandoff = (S.confirm.text || '').startsWith('Action paused:');
    if (voiceIs(VOICE_YES, text) || (isHandoff && voiceIs(VOICE_DONE, text))) {
      if (!isHandoff && isRiskyConfirm(S.confirm.text)) {
        const msg = 'This action looks risky — please confirm it on screen with Allow once or Deny.';
        $('ask-err').textContent = msg;
        $('live').textContent = msg;
        return;
      }
      $('live').textContent = 'Approved by voice.';
      answer(true);
      return;
    }
  }
  if (S.voice && !ask.open && (S.busy || goalOn()) && voiceIs(VOICE_STOP, text)) {
    $('live').textContent = 'Stopped by voice.';
    stop();
    return;
  }
  const at = input.selectionEnd, words = Voice.between(input.value.slice(0, at), input.value.slice(at), text);
  if (!elsewhere() && !ask.open) input.focus();      // below an open question this does nothing
  input.setSelectionRange(at, at);
  // The old command, because only what it writes can be taken back with Ctrl+Z.
  if (document.activeElement !== input || !document.execCommand('insertText', false, words)) {
    input.setRangeText(words, at, at, 'end');
    input.dispatchEvent(new Event('input'));
  }
  if (S.voice && !elsewhere() && !ask.open && !$('box').open && !menu.open) {
    $('live').textContent = (S.busy ? 'Queued what you said: ' : 'Sent what you said: ') + text;
    submit();
  } else {
    $('live').textContent = 'Your words are in the input: ' + text;
  }
}
$('mic').onclick = speak;
$('speak-no').onclick = () => { voice.cancel(); input.focus(); };
document.addEventListener('focusin', () => { if (elsewhere()) { if (voice.state === 'asking') voice.cancel(); else voice.end(); } });
// Before all other keys: Enter must not send, and Esc must not stop Qwen.
document.addEventListener('keydown', e => {
  if (voice.state === 'off' || e.isComposing || $('box').open || menu.open || popupBtn || elsewhere()) return;
  const ends = voice.state === 'on' && (e.key === 'Enter' || e.key === ' ') && !e.shiftKey && !e.altKey && !e.ctrlKey && !e.metaKey && (ask.open || e.target === input || e.target === document.body);
  if (e.key !== 'Escape' && !ends) return;
  e.preventDefault();
  e.stopPropagation();
  if (e.repeat) return;
  if (ends) voice.end(); else { voice.cancel(); if (ask.open) $('ask-err').textContent = ''; else input.focus(); }
}, true);

document.addEventListener('keydown', e => {
  if ($('box').open || !$('gate').hidden || e.target.id === 'tor-screen') return;
  if (ask.open) {
    if (e.altKey && !e.ctrlKey && !e.metaKey && e.key.toLowerCase() === 'v') { e.preventDefault(); if (!e.repeat) speak(); }
    return;
  }
  if (e.key.toLowerCase() === 'k' && (e.ctrlKey || e.metaKey) && !e.shiftKey && !e.altKey) { e.preventDefault(); return menu.open ? menu.close() : openMenu(); }
  if (menu.open) return;
  if (e.key === 'Escape') {
    if (e.repeat) return;         // held down it does one thing, and does not go on to the next
    if (popupBtn) { const b = popupBtn; closePopup(); b.focus(); }
    else if (S.busy || goalOn()) stop();
    else if (document.body.classList.contains('full')) setFull(false);
    else if (covers() && !$('panel').hidden) showPanel(false);
    return;
  }
  const f = e.altKey && !e.ctrlKey && !e.metaKey && { n: newChat, p: togglePanel, t: toggleThinking, v: () => e.repeat || speak() }[e.key.toLowerCase()];
  if (f) { e.preventDefault(); return f(); }
  if (e.key === '/' && !e.ctrlKey && !e.altKey && !/^(INPUT|TEXTAREA)$/.test(e.target.tagName)) { e.preventDefault(); openMenu(); }
});

// ---------------------------------------------------------------- pages of the menu: chats, notes, dossiers, skills, packs, learning, tasks

/** Times of saved chats are UTC. */
const date = t => typeof t === 'number' ? new Date(t * 1000) : new Date(t.replace(' ', 'T') + (/Z|[+-]\d\d:?\d\d$/.test(t) ? '' : 'Z'));
const clock = d => d.toLocaleTimeString('en-GB', { hour: '2-digit', minute: '2-digit' });
function day(d) {
  const days = Math.round((new Date().setHours(0, 0, 0, 0) - new Date(d).setHours(0, 0, 0, 0)) / 864e5);
  return days === 0 ? 'Today' : days === 1 ? 'Yesterday' : d.toLocaleDateString('en-GB', { day: 'numeric', month: 'long', year: days > 300 ? 'numeric' : undefined });
}
const when = t => { const d = date(t); return isNaN(d) ? String(t) : `${day(d)} ${clock(d)}`; };

const chatRow = withDay => c => ({
  name: c.title || 'Without a title', value: withDay ? when(c.time) : clock(date(c.time)), off: blocked(),
  async run() { if (await act({ do: 'resume', name: c.name })) { follow = true; toBottom(); } },
  bin: () => deleteChat(c.name),
});
/** A row of a list with its button to delete the chat, seen at the pointer and at the keyboard. */
const withBin = (r, row) => r.bin ? h('div.chat', { role: 'none' }, row, h('button.icon.bin', { 'aria-label': `Delete the chat ${r.name}`, title: 'Delete this chat', tabIndex: -1, onclick: r.bin }, icon('bin'))) : row;
const fileList = files => h('ul.paths', {}, ...files.map(f => h('li', {}, h('code', {}, f.path), f.why && h('span', {}, f.why))));
/** Without a name: the open chat. Which files may go is decided by kestrel, here they are only shown. */
async function deleteChat(name = '') {
  let c;
  try { c = await get('chat_files', { name }); } catch (e) { return say(e.message, true); }
  const can = c.files.filter(f => !f.why), stay = c.files.filter(f => f.why);
  const pick = (id, text, on) => h('label.switch', {}, h('input', { type: 'radio', name: 'chat-files', id, checked: on }), text);
  const note = c.list === 'none' ? 'This chat has no list of its files. Only the chat is deleted.'
    : [!c.files.length && 'Qwen wrote no new files in this chat.', c.list === 'part' && 'A part of this chat is from an older kestrel and has no list of its files.', 'Files made by shell commands are not listed and stay.'].filter(Boolean).join(' ');
  const code = c.code && h('p', {}, 'Code that was only shown in the chat goes with it. To keep it, cancel and ask Qwen to save it as a file first.');
  const yes = h('button.btn.bad', {}, 'Delete chat');
  const d = dialog('Delete this chat?', [h('p', {}, c.title), code,
    can.length && h('div.keep', { role: 'radiogroup', 'aria-label': 'Files of this chat' }, pick('files-keep', 'Keep the files', true), pick('files-go', 'Also delete the files (they go to the trash)')),
    can.length && h('h3', {}, plural(can.length, 'file') + ' from this chat'), can.length && fileList(can),
    stay.length && h('h3', {}, plural(stay.length, 'file') + ' that cannot be deleted here'), stay.length && fileList(stay), h('p.soft', {}, note)].filter(Boolean), [yes]);
  $('box-foot').lastChild.focus();
  yes.onclick = async () => {
    const files = $('files-go')?.checked ? can.map(f => f.id) : [];
    d.close();
    let r;
    try { r = await post({ do: 'delete_chat', name: c.name, mark: c.mark, files }); } catch (e) { return say(e.message, true); }
    // first the lists, so that the keyboard is at a row that exists when the dialog closes
    await fillShelf();
    if (menu.open) { await fillMenu(at); find.focus(); } else if (document.activeElement === document.body) input.focus();
    if (r.kept?.length) dialog('Chat deleted', [h('p', {}, r.text), fileList(r.kept)]); else say(r.text);
  };
}
const CHATS = {
  find: 'Search all chats',
  slow: true,
  async rows(q) {
    const { chats } = await get('chats', { q: find.value.trim() });
    if (!chats.length) return [{ text: q ? 'No chat has these words.' : 'No saved chats yet. Every chat in laptop mode is kept here.' }];
    if (q) return [wait(), ...chats.map(chatRow(true))];
    const out = [wait()];
    let last = '';
    for (const c of chats) {
      const d = day(date(c.time));
      if (d !== last) out.push({ head: last = d });
      out.push(chatRow(false)(c));
    }
    return out;
  },
};
const NOTES = {
  find: 'Notes',
  async rows(q) {
    const { notes, folder } = await get('notes');
    if (!notes.length) return [{ text: 'No notes yet. Tell Qwen "remember that…" and it writes one.' }];
    return [...hits(notes.map(n => ({ name: n.name, note: n.about, keep: true, run: () => reader(n.name, () => get('note', { name: n.name }), [forgetBtn(n.name)]) })), q), folder && { text: 'Kept in ' + folder }];
  },
};
const DOSSIERS = {
  get find() { return savedWord(); },
  async rows(q) {
    const { dossiers } = await get('dossiers');
    return [vm() && !q && { text: NOT_SAVED }, ...hits([{ name: 'Save the last answer', note: 'With its question and sources', off: needsModel() || !S.turns, keep: true, run: saveDossier }, ...dossiers.map((d, i) => ({ name: d.name, note: d.about, gap: !i, keep: true, run: () => reader(d.name, () => get('dossier', { name: d.name })) }))], q),
      !dossiers.length && { text: vm() ? 'Nothing saved yet.' : 'No dossiers yet. A dossier is an answer kept with its sources.' }];
  },
};
const SKILLS = {
  find: 'Skills',
  async rows(q) {
    const { own, skills, broken, problem, folder } = await get('skills');
    const one = k => ({ name: k.name, value: k.state, on: k.state === 'on', note: `${k.about} (${k.size}, ${k.folder || 'kestrel’s own'})`, off: blocked(), keep: true,
      run: async () => { if (await act({ do: 'skill', name: k.name, on: k.state !== 'on' })) fillMenu(at); } });
    return [wait(), problem && { text: problem }, ...hits(own.map(one), q), ...hits(skills.map(one), q),
      ...hits(broken.map(b => ({ name: b.name, note: 'Cannot be used: ' + b.why, off: true })), q),
      ...hits([{ name: 'Add skill…', note: 'From a GitHub link or local folder (starts off)', gap: true, off: blocked(), keep: true, run: () => addSkill(at) }], q),
      !q && { text: skills.length || broken.length ? 'A click turns a skill on or off. "changed": its files are others than when you turned it on, so it is off. /skill NAME QUESTION uses one now, also one that is off.' : 'A click turns a skill on or off. Add one from a GitHub link or local folder above.' },
      !q && { text: 'Kept in ' + folder }];
  },
};
async function addSkill(page) {
  const source = await question('Add skill', 'Paste a https://github.com/OWNER/REPO link (or .../tree/BRANCH/SUBPATH) or a local folder path. New skills always start off.', 'Add skill', { ask: 'https://github.com/owner/repo or /path/to/skill', need: true });
  if (source && await act({ do: 'skill_add', source })) fillMenu(page);
}
const PACKS = {
  find: 'Packs',
  async rows(q) {
    const { packs, folder } = await get('packs');
    const one = p => ({ name: p.name, value: p.loaded ? 'loaded' : '', on: p.loaded, note: `${p.about}, about ${p.tokens} tokens`, off: blocked() || (p.loaded && 'This pack is in the chat already.'), run: () => run('/pack ' + p.name) });
    return [wait(), ...hits(packs.map(one), q), ...hits([
      { name: 'New pack…', note: 'A short file with your own notes for a subject', gap: true, off: blocked(), run: newPack },
      packs.some(p => p.loaded) && { name: 'Take the packs out of this chat', off: blocked(), run: () => run('/pack off') }].filter(Boolean), q), !q && { text: 'Kept in ' + folder }];
  },
};
const LEARN = {
  find: 'Learning',
  async rows(q) {
    const { failures, tests, rules, problem, folder } = await get('learn');
    const fixed = (list, row) => hits(list.map((x, i) => ({ ...row(x, i), off: true })), q);
    return [problem && { text: problem },
      rules.length && !q && { head: 'Rules that Qwen sees' }, ...fixed(rules, (r, i) => ({ name: `${i + 1}. ${r.text}`, note: `Test ${r.test}: ${r.before} of ${r.runs} without it, ${r.after} with it. /learn drop ${i + 1} takes it out` })),
      tests.length && !q && { head: 'Tests: look for a rule that helps' }, tests.length && wait(needsModel()), ...hits(tests.map(t => ({ name: t, note: 'kestrel asks before it runs anything', off: needsModel(), run: () => run('/learn try ' + t) })), q),
      failures.length && !q && { head: 'What went wrong' }, ...fixed(failures, f => ({ name: f.text, value: `${f.count}×`, note: `last on ${f.day}` })),
      !q && !failures.length && { text: 'Nothing went wrong lately.' },
      !q && { text: 'A test is made of the last question: /learn test NAME FILE... -- CHECK COMMAND. A rule is kept only if a test passes more often with it and you say yes.' },
      !q && { text: 'Kept in ' + folder }].filter(Boolean);
  },
};
async function newPack() {
  const name = await question('New pack', 'kestrel makes a short file for you to fill in.', 'Make it', { ask: 'Name, for example esp32', need: true });
  if (name) run('/pack new ' + name);
}
const TASKS = {
  find: 'Tasks',
  async rows(q) {
    const { tasks, inbox } = await get('schedule');
    return [inbox.length && !q && { head: 'New results' }, ...hits(inbox.map(r => ({ name: r.name, value: when(r.time), keep: true, run: () => readResult(r) })), q),
      tasks.length && !q && { head: 'Tasks' }, ...hits(tasks.map(t => ({ name: t.name, value: t.paused ? 'paused' : '', note: [t.when, t.paused ? '' : t.state].filter(Boolean).join(', '), page: taskPage(t.name) })), q),
      !tasks.length && { text: 'No tasks yet. Ask Qwen, for example: "every morning at 8, look for new KiCad releases".' }];
  },
};
const taskPage = name => ({
  find: name,
  async rows(q) {
    const t = (await get('schedule')).tasks.find(x => x.name === name);
    if (!t) return [{ text: 'This task is gone.' }];
    const cmd = (c, then) => async () => { if (await act({ do: 'schedule', cmd: c, name })) then(); };
    return [{ text: [t.when, t.state, t.tools && `tools: ${t.tools}`].filter(Boolean).join(', ') }, ...hits([
      { name: 'Run now', off: needsModel(), run: cmd('run', () => {}) },
      { name: t.paused ? 'Resume' : 'Pause', keep: true, run: cmd(t.paused ? 'resume' : 'pause', () => fillMenu(at)) },
      { name: 'Delete', bad: true, keep: true, run: async () => { if (await question(`Delete the task ${name}?`, 'It will not run again. Its saved results stay.', 'Delete')) cmd('delete', menuBack)(); } }], q)];
  },
});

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
    if (await act({ do: 'note_forget', name })) fillMenu();
  };
  return b;
}
async function saveDossier() {
  const name = await question('Save the last answer', vm() ? 'It is kept on this laptop, with its question and sources. The rest of the chat is not.' : 'It is kept as a dossier, with its question and sources.', 'Save', { ask: 'Name, for example lora-range', need: true });
  if (name && await act({ do: 'dossier_save', name })) { if (menu.open) fillMenu(); fillShelf(); }
}
async function newChat() {
  if (!usable() && !S.starting) return say('Qwen is still working. Stop it first.');
  if (vm() && S.turns > 0 && !await question('Start a new chat?', 'Chats with the VM are not saved. This one is gone afterwards; answers you saved stay.', 'Start a new chat')) return;
  if (await act({ do: 'new' })) { follow = true; input.focus(); }
}

// ---------------------------------------------------------------- the column at the left: chats by date, or what was saved

const NOT_SAVED = 'This chat is not saved. Only answers you save are kept.';
const savedWord = () => vm() ? 'Saved' : 'Dossiers';
const shelf = $('shelf');
let chatTitle = '';               // of the open chat, which the server leaves out of its list
/** Wide enough for the column beside the chat and the side panel? Else the same list is a page of the menu. */
const hasRoom = () => innerWidth >= 1200 && innerWidth - 256 - ($('panel').hidden ? 0 : $('panel').offsetWidth) >= 600;
function fitShelf() {
  const room = hasRoom(), show = room && (vm() || allTools()) && kept('shelf') !== 'closed', was = !shelf.hidden;
  shelf.hidden = !show;
  for (const [k, v] of [['aria-expanded', room ? String(show) : null], ['aria-haspopup', room ? null : 'dialog']]) if (v) $('chats').setAttribute(k, v); else $('chats').removeAttribute(k);
  if (show && !was) fillShelf();
}
$('chats').onclick = () => {
  if (!hasRoom()) return openMenu(vm() ? DOSSIERS : CHATS);
  kept('shelf', shelf.hidden ? 'open' : 'closed');
  fitShelf();
};
$('new').onclick = () => newChat();

let shelfNo = 0;
const shelfRows = () => [...$('shelf-list').querySelectorAll('button:not(.bin)')];
const shelfAt = e => shelfRows().indexOf(e.matches('.bin') ? e.previousSibling : e);
/** Tab goes to this row, and from there to its button. */
function shelfStop(row) { for (const b of $('shelf-list').querySelectorAll('button')) b.tabIndex = b === row || (b.matches('.bin') && b.previousSibling === row) ? 0 : -1; }
async function fillShelf() {
  if (shelf.hidden) return;
  const no = ++shelfNo, q = $('shelf-find').value.trim(), inVm = vm();
  $('shelf-find').hidden = inVm;
  $('shelf-note').textContent = inVm ? NOT_SAVED : '';
  $('shelf-save').hidden = !inVm || !S.turns || !!S.busy;
  const item = (r, on) => withBin(r, h('button', { onclick: () => { if (!on && !r.off) r.run(); }, title: r.title || r.name, 'aria-current': on ? 'true' : null, 'aria-disabled': r.off ? 'true' : null, tabIndex: -1 }, h('span', {}, r.name)));
  let out;
  try {
    if (inVm) {
      const { dossiers } = await get('dossiers');
      out = [h('h3', {}, 'Saved'), ...dossiers.map(d => item({ name: d.name, title: d.about, run: () => reader(d.name, () => get('dossier', { name: d.name })) }))];
      if (!dossiers.length) out.push(h('p', {}, 'Nothing saved yet.'));
    } else {
      const { chats } = await get('chats', { q });
      const open = !q && chatTitle ? [item({ name: chatTitle, bin: S.turns > 0 && (() => deleteChat()) }, true)] : [];
      out = open.length ? [h('h3', {}, 'Today'), ...open] : [];
      let last = open.length ? 'Today' : '';
      for (const c of chats) {
        const d = day(date(c.time)), row = chatRow(false)(c);
        if (!q && d !== last) out.push(h('h3', {}, last = d));
        out.push(item({ ...row, title: `${row.name}\n${when(c.time)}` }));
      }
      if (!out.length) out = [h('p', {}, q ? 'No chat has these words.' : 'Your chats will stand here.')];
    }
  } catch (e) { out = inVm ? [] : [h('p', {}, e.message)]; }
  if (no !== shelfNo) return;
  const list = $('shelf-list'), old = shelfAt(document.activeElement);
  list.replaceChildren(...out);
  const all = shelfRows(), stop = all[Math.max(0, Math.min(old, all.length - 1))];
  if (stop) shelfStop(stop);
  if (old >= 0) (stop || $('new')).focus();
}
let shelfTimer = 0;
$('shelf-find').oninput = () => { clearTimeout(shelfTimer); shelfTimer = setTimeout(fillShelf, 180); };
$('shelf-save').onclick = () => saveDossier();
shelf.addEventListener('keydown', e => {
  const f = $('shelf-find'), all = shelfRows(), i = shelfAt(e.target);
  if (e.key === 'Escape' && f.value) { e.preventDefault(); e.stopPropagation(); f.value = ''; f.focus(); return fillShelf(); }
  const to = i < 0 ? e.key === 'ArrowDown' && e.target === f ? 0 : undefined : { ArrowDown: i + 1, ArrowUp: i - 1, Home: 0, End: all.length - 1 }[e.key];
  if (to === undefined) return;
  e.preventDefault();
  if (to < 0) return f.hidden ? undefined : f.focus();
  if (!all[to]) return;
  shelfStop(all[to]);
  all[to].focus();
});

// ---------------------------------------------------------------- side panel

const SANDBOX = 'allow-scripts allow-forms allow-modals allow-pointer-lock allow-downloads';
const BINARY = new Set(['image', 'pdf', 'audio', 'video', 'server']);
const PLAIN = new Set(['code', 'text']);
const webpages = () => S.artifacts.filter(a => a.kind === 'webpage');
const covers = () => innerWidth < 900;
let art = null;                   // id of what is shown, 'pages' for the list of web pages, 'tor' for the Tor window, 'goal' for its steps
let chosen = false;               // opened by the user, and not by itself
let codeView = false, reloads = 0, filter = '';
const oldVersion = new Map();     // artifact id -> the version that the user went back to

function openWanted(byUser) {
  if (!wantOpen || !S.artifacts.some(a => a.id === wantOpen)) return;
  const id = wantOpen;
  wantOpen = null;
  // On a narrow window the panel covers the input: not while the user writes. The card in the chat is there.
  if (!byUser && covers() && input.value && document.activeElement === input) return say('Ready. Open it from its line in the chat.');
  if (!byUser && art === 'goal' && goalOpen() && !$('panel').hidden) return say('Ready. Open it from its line in the chat.');   // the steps stay in sight
  openArtifact(id);
  if (byUser) chosen = true;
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
  chosen = open && !!focus;
  $('panel').hidden = $('grip').hidden = !open;
  if (!open) { setFull(false); leaveScreen(); $('stage').replaceChildren(); stageKey = ''; if (covers() || focus) input.focus(); }
  fitShelf();
  renderPanel();
  showGoalOpen();
  if (open && focus) $('art-bar').querySelector('button')?.focus({ preventScroll: true });
}
function setFull(on) {
  document.body.classList.toggle('full', on);
  $('page').inert = on;
}

let barKey = '', stageKey = '';
function renderPanel() {
  if ($('panel').hidden) return;
  const pages = webpages(), files = S.artifacts.filter(a => a.kind !== 'webpage'), tor = vm() && S.tor;
  let a = S.artifacts.find(x => x.id === art);
  if (!a && !(art === 'pages' && pages.length) && !(art === 'tor' && tor) && !(art === 'goal' && S.goal)) { a = files.at(-1); art = a ? a.id : pages.length || vm() ? 'pages' : S.goal ? 'goal' : null; codeView = false; }
  const inTor = art === 'tor' && tor, inPages = art === 'pages' || a?.kind === 'webpage';
  const version = a ? Math.min(oldVersion.get(a.id) || a.versions, a.versions) : 0;
  const code = !!a && !BINARY.has(a.kind) && (codeView || PLAIN.has(a.kind));

  const bar = JSON.stringify([art, a?.name, a?.versions, version, code, files.map(f => f.name), pages.length, !!S.goal, torReady(), !!tor, inTor && [tor.url, tor.pictures, tor.scripts, tor.state === 'error']]);
  if (bar !== barKey) {
    barKey = bar;
    const f = document.activeElement, had = $('art-bar').contains(f) && (f.getAttribute('aria-label') || f.textContent);
    $('art-bar').replaceChildren(...barOf(a, version, code, files, pages, tor));
    if (had) ([...$('art-bar').querySelectorAll('button, input')].find(b => (b.getAttribute('aria-label') || b.textContent) === had) || $('art-bar').querySelector('button')).focus();
  }

  const hint = inTor ? (tor.state === 'ready' ? torNote || 'Click the screen to type there. Press Esc twice to leave it.' : '') : inPages && pages.length ? 'Text of the page as the VM read it. No pictures, scripts or links. Marked: used in the answer.'
    : a?.net && !code ? 'This page loads things from the internet; the preview has none. Open in browser to see it whole.' : '';
  $('art-hint').hidden = !hint;
  $('art-hint').textContent = hint;

  const stage = JSON.stringify([art, version, version === a?.versions && a.rev, code, reloads, a ? S.preview : pages.map(p => p.id), inTor && [tor.state, tor.text]]);
  if (art === 'goal') { stageKey = ''; leaveScreen(); return goalStage(); }
  if (stage !== stageKey) { stageKey = stage; leaveScreen(); if (inTor) torStage(tor); else fillStage(a, version, code, pages, stage); }
}

/** The name (a click lists the rest), two words, one small list, close. */
function barOf(a, version, code, files, pages, tor) {
  const inTor = art === 'tor' && tor, page = a?.kind === 'webpage';
  const others = [S.goal && { name: 'Goal', note: goalPlace(), on: art === 'goal', run: openGoal }, ...files.map(f => ({ name: f.name, on: f.id === art, run: () => openArtifact(f.id, true) })),
    pages.length && { name: `Pages read (${pages.length})`, on: page || art === 'pages', run: openPages }, tor && { name: 'Tor window', on: inTor, run: () => { art = 'tor'; showPanel(true, true); } }].filter(Boolean);
  const name = inTor ? 'Tor window' : art === 'goal' ? 'Goal' : a ? a.name : art === 'pages' ? 'Pages read' : 'Side panel';
  const word = (text, on, set) => h('button.word', { 'aria-pressed': String(on), onclick: () => { codeView = set; renderPanel(); } }, text);
  const out = [others.length > (page ? 0 : 1) ? h('button.name', { 'aria-haspopup': 'menu', title: 'Show something else', onclick: e => openPopup(e.currentTarget, others) }, name) : h('span.name', {}, name)];
  if (inTor) out.push(h('span.badge', {}, h('i.dot'), 'Tor VM · ephemeral'), torState, torAgain);
  if (page) out.push(word('Page', !code, false), word('Text', code, true));
  else if (a && !BINARY.has(a.kind) && !PLAIN.has(a.kind)) out.push(word(a.kind === 'csv' ? 'Table' : 'Preview', !code, false), word('Code', code, true));
  if (a && version < a.versions) out.push(h('span.old', {}, `Version ${version} of ${a.versions}`));
  out.push(h('span.gap'));
  if (inTor) out.push(...torSwitches(tor));
  else if (a) out.push(iconBtn('more', 'More for this file', e => openPopup(e.currentTarget, page ? pageItems(a, pages) : fileItems(a, version, code)), { 'aria-haspopup': 'menu' }));
  out.push(iconBtn('close', 'Close the side panel', () => showPanel(false, true)));
  if (inTor) out.push(h('span.where', { title: tor.url }, tor.url || ''));
  return out;
}
const fullItem = () => !covers() && { name: document.body.classList.contains('full') ? 'Beside the chat' : 'Full width', run: () => setFull(!document.body.classList.contains('full')) };
function pageItems(a, pages) {
  const i = pages.indexOf(a), go = d => () => openArtifact(pages[i + d].id, true);
  return [{ name: 'All pages', run: openPages }, { name: 'Next page', off: i + 1 >= pages.length, run: go(1) }, { name: 'Page before', off: i < 1, run: go(-1) },
    { name: 'Copy address', run: () => copy(a.path, 'the address') }, torReady() && { name: 'Open in Tor', run: () => openInTor(a.path) }, fullItem()];
}
function fileItems(a, version, code) {
  const go = v => () => { if (v >= a.versions) oldVersion.delete(a.id); else oldVersion.set(a.id, v); renderPanel(); };
  return [a.versions > 1 && { name: 'Older version', note: `Now ${version} of ${a.versions}`, off: version <= 1, run: go(version - 1) }, a.versions > 1 && { name: 'Newer version', off: version >= a.versions, run: go(version + 1) },
    !BINARY.has(a.kind) && { name: 'Copy the text', run: async () => { try { copy((await get('source', { artifact: a.id, version })).text, 'the text'); } catch (e) { say(e.message, true); } } },
    !code && a.kind !== 'csv' && { name: 'Reload', run: () => { reloads++; renderPanel(); } },
    { name: ['html', 'svg', 'server', 'markdown', 'pdf'].includes(a.kind) ? 'Open in browser' : 'Open in its app', run: () => act({ do: 'open_outside', artifact: a.id }) }, fullItem()];
}

// The Tor window. screen.js draws it: `startScreen(canvas, key)` begins to read /api/tor and gives back what ends it.
// The canvas exists only while it is seen, so a hidden panel asks for no pictures.
let endScreen = null, torNote = '';
const SCREEN_OFF = {
  lost: 'The screen of the Tor VM is not connected. Click it to try again.',
  elsewhere: 'Another tab shows the Tor window now. Click the screen to bring it back here.',
  key: 'The key of this page is not valid any more. Open the address that kestrel printed in the terminal.',
  closed: 'This Tor window has ended.',
};
// Both stay the same elements when the bar is built again, or a screen reader would not hear the change.
const torState = h('span.link', { role: 'status', 'aria-live': 'polite' });
const torAgain = h('button.word', { hidden: true, onclick: () => { endScreen?.connect?.(); $('tor-screen')?.focus({ preventScroll: true }); } }, 'Reconnect');
function setTorState(screen, why) {
  torState.dataset.is = screen || '';
  torState.textContent = { connecting: 'Connecting…', on: 'Live', off: 'Disconnected' }[screen] || '';
  torAgain.hidden = why !== 'lost' && why !== 'elsewhere';     // the others cannot come back this way
}
function onScreen(s) {
  if (s.screen) setTorState(s.screen, s.why);
  if ('focus' in s) document.body.classList.toggle('in-tor', s.focus);
  // Esc twice: back to the chat, or to the bar where the panel covers the chat
  if (s.keys) (covers() || $('page').inert ? $('art-bar').querySelector('button') : input)?.focus();
  const note = s.screen ? SCREEN_OFF[s.why] || '' : torNote;
  if (note !== torNote) { torNote = note; renderPanel(); }
}
function leaveScreen() { endScreen?.(); endScreen = null; setTorState(); }
function torSwitches(tor) {
  const flip = (name, k) => h('label.switch', {}, h('input', { type: 'checkbox', 'aria-label': name, checked: !!tor[k], disabled: tor.state === 'error', onchange: () => act({ do: 'tor_set', pictures: !!tor.pictures, scripts: !!tor.scripts, [k]: !tor[k] }) }), name);
  return [flip('Pictures', 'pictures'), flip('Scripts', 'scripts'), h('button.word', { onclick: () => act({ do: 'tor_close' }) }, 'Close the Tor window')];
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

// ---------------------------------------------------------------- a goal that Qwen works towards by itself

/** These are taken at once, also while Qwen works. */
const GOAL_NOW = /^\/goal\s+(pause|resume|cancel|status)$/i;
const goalOn = () => /^(planning|running)$/.test(S.goal?.state);
const goalOpen = () => goalOn() || S.goal?.state === 'paused';
const ASKS = /^Qwen needs you: */;
/** Paused, and not by the user: Qwen asks something, or it cannot go on. */
const goalNeeds = () => S.goal?.state === 'paused' && !!S.goal.why && !/^(You |The present round|The chat was opened)/.test(S.goal.why);
const goalHead = () => ASKS.test(S.goal.why) ? 'Qwen needs you' : 'Goal paused';
const goalWhy = () => cap(S.goal.why.replace(ASKS, ''));
let goalWas = null, goalNews = '', goalSaid = 0;   // the goal as it was shown last, and what a screen reader says about the change
const openNotes = new Set();      // text of the steps whose note is shown whole

/** The step that Qwen is at, counted from 0. -1: all are behind it. */
function goalAt() {
  const { steps } = S.goal, now = steps.findIndex(s => s.state === 'in_progress');
  return now >= 0 ? now : steps.findIndex(s => s.state === 'pending');
}
const goalPlace = () => { const { steps, state } = S.goal, i = goalAt(); return steps.length && state !== 'done' ? `${(i < 0 ? steps.length : i + 1)} of ${steps.length}` : ''; };
const goalDone = () => S.goal.steps.filter(s => s.state === 'done').length;

function renderGoal(first) {
  const g = S.goal, was = goalWas;
  goalWas = g;
  goalNews = g === was ? '' : newsOfGoal(g, was);
  const began = goalOn() && (!was || was.objective !== g.objective || /^(done|stopped)$/.test(was.state));
  if (began) openNotes.clear();
  if (began && !first && !covers() && ($('panel').hidden || !chosen)) { art = 'goal'; showPanel(true); }
  if (!g && art === 'goal') { art = null; if (!$('panel').hidden) showPanel(false, $('panel').contains(document.activeElement)); }
  renderPanel();
  showGoalOpen();
  const bar = $('goal'), had = bar.contains(document.activeElement);
  bar.hidden = !g;
  if (!g) { if (had) input.focus(); return; }
  bar.dataset.state = goalNeeds() ? 'needs' : g.state;
  const i = goalAt(), place = goalPlace(), step = i < 0 ? '' : g.steps[i].text;
  const [name, text] = g.state === 'done' ? ['Goal reached', `${goalDone()} of ${plural(g.steps.length, 'step')} done`] : g.state === 'stopped' ? ['Goal stopped', g.why]
    : g.state === 'paused' ? [goalHead(), goalWhy() || (place && `at step ${place}`)] : !g.steps.length ? ['Goal', 'making a plan'] : [`Goal ${place}`, step || 'checking the result'];
  $('goal-open').replaceChildren(icon(bar.dataset.state === 'needs' ? 'needs' : { done: 'done', stopped: 'blocked', paused: 'paused' }[g.state] || 'in_progress'), h('span', {}, h('b', {}, name + (text ? ': ' : '')), text));
  $('goal-flip').textContent = goalFlip();
  $('goal-more').hidden = !goalOpen();
}
const goalFlip = () => !goalOpen() ? 'Put away' : S.goal.state === 'paused' ? 'Resume' : 'Pause';
const flipGoal = () => S.goal && run('/goal ' + { Pause: 'pause', Resume: 'resume', 'Put away': 'cancel' }[goalFlip()]);
/** Is the card in sight? */
function showGoalOpen() { $('goal-open').setAttribute('aria-expanded', String(art === 'goal' && !$('panel').hidden)); }

/** Said once for each change of a step, not for each round. */
function newsOfGoal(g, was) {
  if (!g) return 'The goal is gone.';
  if (g.state !== was?.state || g.objective !== was.objective) {
    return { planning: 'Qwen makes a plan for the goal.', running: was?.state === 'paused' ? 'The goal goes on.' : `The plan has ${plural(g.steps.length, 'step')}.`, paused: `The goal is paused. ${g.why}`, done: 'The goal is reached.', stopped: `The goal has stopped. ${g.why}` }[g.state];
  }
  const old = new Map(was.steps.map(s => [s.text, s.state])), at = goalAt();
  const is = state => g.steps.filter(s => s.state === state && old.get(s.text) !== state).map(s => s.text);
  const say = (word, list) => list.length ? `${word}: ${list.join(', ')}.` : '';
  return [say('Done', is('done')), say('Blocked', is('blocked')), g.steps.some(s => !old.has(s.text)) && `The plan has changed, now ${plural(g.steps.length, 'step')}.`,
    is('in_progress').length && `Step ${at + 1} of ${g.steps.length}: ${g.steps[at].text}.`].filter(Boolean).join(' ');
}

function openGoal() { setFull(false); art = 'goal'; showPanel(true, true); }
async function newGoal() {
  const text = await question('Work towards a goal', 'Qwen makes a list of steps, works through it by itself and checks each step. It still asks before anything risky, and you can pause or stop it at any time.', 'Start', { ask: 'What should be done?', need: true });
  if (!text) return;
  const before = S.goal;
  follow = true;
  // A refusal can also come as an error in the chat, with an answer that is fine. Then no goal is there, and the words go into the input.
  if (!await run('/goal ' + text) || !await until(() => S.goal && S.goal !== before)) { giveBack(['/goal ' + text]); input.focus(); }
  toBottom();
}
async function newSure() {
  const text = await question('Ask for a checked answer', 'kestrel checks the answer with your tests, with a second calculation or with quotes, and says at the end what was checked, what agreed and what is unsure. It takes up to 4 minutes. If you stop it, the best answer so far stays.', 'Ask', { ask: 'What do you want to know or change?', need: true });
  if (!text) return;
  follow = true;
  if (!await run('/sure ' + text)) { giveBack(['/sure ' + text]); input.focus(); }
  toBottom();
}
$('goal-open').onclick = () => { if (art === 'goal' && !$('panel').hidden) showPanel(false); else openGoal(); };
$('goal-flip').onclick = flipGoal;
$('goal-more').onclick = e => openPopup(e.currentTarget, [{ name: 'Show the steps', run: openGoal }, { name: 'Cancel this goal', note: 'What is done already stays as it is', run: () => run('/goal cancel') }]);

const STEP = { pending: 'to do', in_progress: 'now', done: 'done', blocked: 'blocked' };
/** The card is changed in place, so the reader's place, the keyboard and a screen reader stay where they are. */
function goalStage() {
  const st = $('stage'), g = S.goal;
  const note = s => s.note.length > 120 || s.note.includes('\n') ? h('details.goal-note', { open: openNotes.has(s.text) }, h('summary', {}, h('span', {}, s.note))) : s.note && h('p.goal-note', {}, s.note);
  const neu = h('div', {}, h('h2', {}, g.objective),
    h('p.facts', {}, h('span', {}, g.steps.length ? `${goalDone()} of ${plural(g.steps.length, 'step')} done` : ''), h('span', {}, `Round ${g.round} of ${g.max}`)),
    h('div.goal-why', { hidden: goalOn() }, icon(g.state === 'done' ? 'done' : g.state === 'stopped' ? 'blocked' : goalNeeds() ? 'needs' : 'paused'),
      h('div', {}, h('b', {}, g.state === 'done' ? 'The goal is reached.' : g.state === 'stopped' ? 'The goal has stopped.' : goalHead()),
        h('p', {}, goalWhy()), h('p.soft', {}, !goalNeeds() ? '' : ASKS.test(g.why) ? 'Answer in the input, then press Resume.' : 'Press Resume to go on. In the input you can say first what to change.'))),
    h('div.goal-acts', {}, h('button.btn', {}, goalFlip()), goalOpen() && h('button.btn', {}, goalNeeds() ? 'Answer' : 'Cancel this goal')),
    g.steps.length ? h('ol', {}, ...g.steps.map(s => h('li', { 'data-state': s.state in STEP ? s.state : 'pending', 'aria-current': s.state === 'in_progress' ? 'step' : null }, icon(s.state in STEP ? s.state : 'pending'),
      h('div', {}, h('p', {}, s.text), s.check && h('p.check', {}, 'Check: ' + s.check), note(s)), h('i', {}, STEP[s.state] || STEP.pending)))) : h('p.empty', {}, 'Qwen writes the list of steps.'));
  const acts = () => [...st.querySelectorAll('.goal-acts button')], had = acts().indexOf(document.activeElement);
  st.dataset.goal = goalNeeds() ? 'needs' : g.state;
  if (st.className === 'goal' && st.firstChild) morph(st.firstChild, neu); else { st.className = 'goal'; st.replaceChildren(neu); }
  if (had >= 0) (acts()[had] || acts()[0]).focus({ preventScroll: true });
}
$('stage').addEventListener('click', e => {
  const b = e.target.closest('.goal-acts button');
  if (!b) return;
  if (!b.previousSibling) flipGoal(); else if (!goalNeeds()) run('/goal cancel'); else if (covers()) showPanel(false, true); else input.focus();
});
$('stage').addEventListener('toggle', e => { if (e.target.matches('.goal-note')) openNotes[e.target.open ? 'add' : 'delete'](e.target.closest('li').querySelector('p').textContent); }, true);

/** Only what is shown exists: a preview that is left stops, and its memory is free again. */
async function fillStage(a, version, code, pages, key) {
  const st = $('stage'), put = (...k) => { if (stageKey === key) st.replaceChildren(...k); };
  st.className = code || a?.kind === 'csv' ? 'text' : a ? a.kind : 'list';
  if (!a) return art === 'pages' && pages.length ? pageList(pages) : put(h('p.empty', {}, vm() ? 'No pages yet. When Qwen researches in the VM, the pages it read are listed here.' : 'Nothing here yet. When Qwen makes a web page, a drawing or a file, you see it here.'));
  if (code || a.kind === 'csv') {
    st.replaceChildren();
    try {
      const d = await get('source', { artifact: a.id, version });
      put(...(code ? codeOf(d.text, a.kind === 'webpage' ? 'text' : d.lang, d.html) : csvOf(d.text)));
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

function codeOf(text, lang, html) {
  const all = text.replace(/\n$/, '').split('\n'), max = 5000;
  const src = h('pre.src', {}, html ? parsed(html) : all.slice(0, max).join('\n'));
  if (!html) paint(src, (lang || '').toLowerCase());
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
    ul.replaceChildren(...hit.map(p => h('button', { onclick: () => openArtifact(p.id, true), title: p.path }, h('b', {}, p.name), h('span', {}, host(p.path)))), ...(hit.length ? [] : [h('p.empty', {}, `No page has "${filter}".`)]));
  };
  if (pages.length <= 8) filter = '';
  fill();
  $('stage').replaceChildren(...(pages.length > 8 ? [h('input', { type: 'search', placeholder: 'Filter by title or address', 'aria-label': 'Filter the pages', value: filter, oninput: e => { filter = e.target.value; fill(); } })] : []), ul);
}

const grip = $('grip');
function setWidth(px) {
  const w = Math.round(Math.max(320, Math.min(innerWidth - 380, px)));
  $('app').style.setProperty('--panel', (100 * w / innerWidth).toFixed(2) + 'vw');
  grip.setAttribute('aria-valuenow', String(Math.round(100 * w / innerWidth)));
  fitShelf();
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

// ---------------------------------------------------------------- start

$('gate-btn').onclick = () => { gate('Opening kestrel', ''); if (key) listen(); else login(); };
addEventListener('hashchange', () => { if (/^#[ck]=/.test(location.hash)) login(); });
addEventListener('focus', lookForResults);
addEventListener('resize', () => { closePopup(); if (S.mode) fitShelf(); });
setInput(sessionStorage.getItem('draft') || '');
login();
