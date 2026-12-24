// The drawer above the input: what Qwen's terminals print, to read and to stop, never to type. app.js calls
// showTerminals(first) for each new state and has the small helpers. What a program prints goes in as text, never as HTML.
(() => {
  'use strict';

  const EVERY = 250;                // ms from one request to the next
  const CALM = 500;                 // ms in which Stop does nothing: it has just come up, or means another terminal now
  const [box, bar, openBtn, tabs, stopBtn, out] = ['terms', 'term-bar', 'term-open', 'term-tabs', 'term-stop', 'term-out'].map(id => document.getElementById(id));
  const text = out.appendChild(document.createTextNode(''));
  const seen = new Map();           // id -> the last answer about it: {text, alive, rev, code}
  const stopping = new Set();       // ids whose Stop was pressed
  let list = [], cur = null, open = null, drawn = '';
  let loading = false, asked = -EVERY, timer = 0, calm = 0;

  const now = () => list.find(t => t.id === cur);
  function stateOf(t) {
    if (t.alive) return stopping.has(t.id) ? 'stopping' : 'running';
    const code = seen.get(t.id)?.code;
    return code == null ? 'ended' : `ended, exit code ${code}`;
  }

  // ---- the output

  let follow = true, lastTop = 0;
  /** Also called before new text comes in: the scroll event can come after it. */
  function readScroll() {
    if (out.scrollHeight - out.clientHeight - out.scrollTop < 8) follow = true;
    else if (out.scrollTop < lastTop - 1) follow = false;
    lastTop = out.scrollTop;
  }
  function toEnd() { if (follow) out.scrollTop = out.scrollHeight; lastTop = out.scrollTop; }
  out.addEventListener('scroll', readScroll, { passive: true });
  new ResizeObserver(toEnd).observe(out);

  /** Touches only what differs, so a selection and the reader's place stay. */
  function put(neu) {
    const cut = text.data.indexOf(neu.slice(0, 200));
    if (cut > 0) {                  // kestrel keeps the end of a long output: this much fell away at its top
      const top = out.scrollTop, high = out.scrollHeight;
      text.deleteData(0, cut);
      out.scrollTop = top - (high - out.scrollHeight);
    }
    const old = text.data;
    let same = 0;
    while (same < old.length && old[same] === neu[same]) same++;
    if (same < old.length) text.deleteData(same, old.length - same);
    if (same < neu.length) text.appendData(neu.slice(same));
  }
  function show() {
    const d = seen.get(cur);
    put(d ? d.text || d.error || 'Nothing printed yet.' : '');
    out.classList.toggle('blank', !d?.text);
    toEnd();
  }

  /** Only what is open, only when it changed, one request at a time. */
  async function load() {
    clearTimeout(timer);
    const t = now(), have = seen.get(cur);
    if (!open || !t || loading || document.hidden || (have && have.rev >= t.rev && (t.alive || !have.alive))) return;
    const wait = asked + EVERY - performance.now();
    if (wait > 0) { timer = setTimeout(load, wait); return; }
    loading = true;
    asked = performance.now();
    let d;
    try { d = await get('terminal', { id: t.id }); } catch (e) { d = { text: '', code: null, ...have, rev: t.rev, alive: t.alive, error: e.message }; }
    loading = false;
    if (list.some(x => x.id === t.id)) seen.set(t.id, d);
    if (open && cur === t.id) { readScroll(); show(); }
    draw();
    load();
  }
  document.addEventListener('visibilitychange', load);

  // ---- the line above it

  function draw() {
    const t = now(), many = list.length > 1;
    const key = JSON.stringify([open, cur, list.map(t => [t.id, t.command, stateOf(t)])]);
    if (key === drawn) return;
    drawn = key;
    const at = document.activeElement, inTabs = tabs.contains(at);
    // A command can have signs that turn the direction of writing: <bdi> keeps that inside.
    const name = (t, end = '') => [h('bdi', {}, t.command), h('span', {}, `, ${stateOf(t)}${end}`)];
    box.hidden = !t;
    box.classList.toggle('open', !!t && open);
    openBtn.setAttribute('aria-expanded', String(open));
    openBtn.replaceChildren(h('span', {}, !many ? 'Terminal: ' : open ? 'Terminals' : `${list.length} terminals: `),
      ...(!many && t ? name(t) : open ? [] : [h('span.all', {}, ...list.flatMap((t, i) => name(t, i < list.length - 1 ? '; ' : '')))]));
    openBtn.title = many && open ? '' : list.map(t => t.command).join('\n');
    tabs.hidden = !many || !open;
    tabs.replaceChildren(...(tabs.hidden ? [] : list.map(t => h('button', { role: 'tab', id: 'term-tab-' + t.id, 'aria-selected': String(t.id === cur), 'aria-controls': 'term-out', tabIndex: t.id === cur ? 0 : -1, title: t.command, onclick: () => pick(t.id) }, ...name(t)))));
    out.hidden = !open;
    out.setAttribute('role', many ? 'tabpanel' : 'region');
    out.setAttribute('aria-label', t ? `Output of ${t.command}` : 'Output');
    stopBtn.hidden = !open || !t?.alive;
    stopBtn.disabled = stopping.has(cur);
    stopBtn.setAttribute('aria-label', t ? `Stop ${t.command}` : 'Stop');
    // What had the focus is gone or hidden now.
    if (box.hidden ? box.contains(at) : inTabs || at === stopBtn && stopBtn.disabled || box.contains(at) && at.closest('[hidden]'))
      (box.hidden ? input : inTabs && !tabs.hidden ? tabs.querySelector('[aria-selected=true]') : openBtn).focus({ preventScroll: true });
  }
  function pick(id) {
    if (id !== cur) { cur = id; follow = true; calm = performance.now() + CALM; }
    draw();
    if (open) show();
    load();
  }
  function setOpen(on) {
    open = on;
    kept('terminal', on ? 'open' : 'closed');
    follow = true;
    calm = performance.now() + CALM;
    draw();
    if (open) show();
    load();
  }

  openBtn.onclick = () => setOpen(!open);
  stopBtn.onclick = async () => {
    const t = now();
    if (!t?.alive || stopping.has(t.id) || performance.now() < calm) return;
    stopping.add(t.id);
    draw();
    const ok = await act({ do: 'terminal_kill', id: t.id });
    setTimeout(() => { stopping.delete(t.id); draw(); }, ok ? 3000 : 0);      // still there then: it can be pressed again
  };
  // A click leaves the focus where it is, mostly in the input.
  bar.onmousedown = e => e.preventDefault();
  box.onkeydown = e => {
    if (e.key === 'Escape' && open) {            // closes this only, and does not stop Qwen
      e.preventDefault();
      e.stopPropagation();
      if (!e.repeat) setOpen(false);
      return;
    }
    if (e.key === 'Enter' && e.repeat) return e.preventDefault();
    if (!tabs.contains(e.target) || e.altKey || e.ctrlKey || e.metaKey) return;
    const i = list.findIndex(t => t.id === cur), to = { ArrowRight: i + 1, ArrowLeft: i - 1, Home: 0, End: list.length - 1 }[e.key];
    if (to === undefined) return;
    e.preventDefault();
    pick(list[(to + list.length) % list.length].id);
  };

  window.showTerminals = first => {
    open ??= kept('terminal') === 'open';
    if (first) for (const d of seen.values()) d.rev = -1;                    // connected again: ask once more
    list = !vm() && S.terminals || [];
    for (const id of seen.keys()) if (!list.some(t => t.id === id)) seen.delete(id);
    if (now()) { draw(); load(); } else pick((list.findLast(t => t.alive) || list.at(-1))?.id ?? null);
  };
})();
