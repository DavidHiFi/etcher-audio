'use strict';
// Window chrome, the right-click menu, native pop-ups.
/* ================================================================ window chrome */
$$('#cap [data-w]').forEach(b => b.onclick = () => post({ t: b.dataset.w }));
// Keep the toolbar actions on the same paths as the File menu and shortcuts.
$('#mOpenSet').onclick = () => setOpen();
$('#mSaveSet').onclick = () => setSave(false);
$('#mUndo').onclick = () => undoStep(false);
$('#mRedo').onclick = () => undoStep(true);

// Tempo readout in the transport strip, like Live's tempo box. It is a plain
// data-set row, so paintSettings fills it and setS saves it (clamped 30 to 300);
// Tap tempo writes the same setting, so both always agree.
(() => {
  const tap = $('#mTap');
  if (!tap || $('#tbBpm')) return;
  const box = h('label', { class: 'tbpm', 'data-tip': 'Tempo in BPM. Type a number, use the arrow keys, or tap.' });
  const inp = h('input', { id: 'tbBpm', type: 'number', min: '30', max: '300', step: '1', inputmode: 'numeric', 'data-set': 'tempo_bpm', 'aria-label': 'Tempo in beats per minute' });
  inp.value = (typeof S !== 'undefined' && S && S.tempo_bpm) || 120;
  inp.addEventListener('keydown', e => {
    if (e.key === 'Enter') { e.preventDefault(); inp.blur(); }
    else if (e.key === 'Escape') { e.preventDefault(); inp.value = (S && S.tempo_bpm) || 120; inp.blur(); }
  });
  box.append(inp, h('span', {}, 'BPM'));
  tap.before(box);
})();
$('#cap').addEventListener('dblclick', e => { if (!e.target.closest('.wb')) post({ t: 'max' }); });
$('#cap').addEventListener('mousedown', e => { if (e.button === 0 && !e.target.closest('.wb') && e.detail === 1) post({ t: 'drag' }); });
$$('.rz').forEach(z => z.addEventListener('mousedown', e => { if (e.button === 0) post({ t: 'resize', dir: z.dataset.dir }); }));

/* ================================================================ right-click menu */
// Our own menu: the stock one is gone (the window asks for no default menu),
// so everything a page needs lives here, in the app's own look.
let cmenu = null;
function closeMenu() { if (cmenu) { fadeOut(cmenu); cmenu = null; } }
function menuItemsFor(e) {
  const t = e.target.closest('a[href]');
  const field = e.target.closest('input:not([type=range]), textarea, [contenteditable]');
  const items = [];
  const own = e.target.closest('[data-ctx]');
  if (own && own._ctx && !field) { items.push(...own._ctx()); items.push({ sep: true }); }
  if (t) items.push({ label: 'Copy link', run: () => navigator.clipboard.writeText(t.href) });
  if (field) items.push({ label: 'Cut', key: 'Ctrl+X', run: () => document.execCommand('cut') });
  if (field) items.push({ label: 'Copy', key: 'Ctrl+C', run: () => document.execCommand('copy') });
  if (field) items.push({ label: 'Paste', key: 'Ctrl+V', run: async () => { const v = await navigator.clipboard.readText().catch(() => ''); if (v) document.execCommand('insertText', false, v); } });
  while (items.length && items[items.length - 1].sep) items.pop();
  return items;
}
// One menu for right-clicks and for "more" buttons. `at` is a point {x, y} or the button that opened it.
// In the app it is its own glass window; in a plain browser it falls back to the in-page one.
function showMenu(items, at, o = {}) {
  closeMenu();
  if (!items.length) return;
  const el = at && at.nodeType ? at : null;
  const flat = items.filter(x => !x.sep);
  const pick = it => { if (it && it.run && !it.off) it.run(); };
  if (NP.on) {
    const text = l => typeof l === 'string' ? l : (l && l.textContent) || String(l == null ? '' : l);
    if (el) el.setAttribute('aria-expanded', 'true');
    npOpen('menu', el || { x: at.x, y: at.y, w: 0, h: 0 }, { items: items.map(it => it.sep ? { sep: true } : { label: text(it.label), key: it.key || '', off: !!it.off }) },
      { place: el ? 'below' : 'point', align: o.align || (el ? 'right' : 'left'), el, onPick: id => pick(flat[id]), onClose: () => { if (el) el.setAttribute('aria-expanded', 'false'); } });
    return;
  }
  cmenu = h('div', { class: 'menu glass', id: 'cmenu', role: 'menu' }, ...items.map(it => it.sep ? h('div', { class: 'sep' })
    : h('button', { type: 'button', role: 'menuitem', disabled: it.off ? '' : null }, it.label, it.key ? h('small', { text: it.key }) : null)));
  cmenu.addEventListener('click', ev => {
    const b = ev.target.closest('button'); if (!b) return;
    const it = flat[[...cmenu.querySelectorAll('button')].indexOf(b)];
    closeMenu();
    pick(it);
  });
  document.body.append(cmenu);
  const r = cmenu.getBoundingClientRect();
  const a = el ? el.getBoundingClientRect() : null;
  const x = a ? (o.align === 'left' ? a.left : a.right - r.width) : at.x, y = a ? a.bottom + 4 : at.y;
  cmenu.style.left = Math.max(8, Math.min(x, innerWidth - r.width - 8)) + 'px';
  cmenu.style.top = Math.max(8, Math.min(y, innerHeight - r.height - 8)) + 'px';
}
document.addEventListener('contextmenu', e => {
  e.preventDefault();
  showMenu(menuItemsFor(e), { x: e.clientX, y: e.clientY });
});
document.addEventListener('pointerdown', e => { if (cmenu && !e.target.closest('#cmenu')) closeMenu(); }, true);
addEventListener('blur', closeMenu);
document.addEventListener('contextmenu', e => { if (!e.target.closest('input,textarea,.selectable,.le')) e.preventDefault(); });
// Esc and the browser's own keys (reload, print, find) are handled in keys.js.

/* ================================================================ native pop-ups */
// Main window side. One pop-up window at a time; opening a new one closes the last.
function npRect(a) {
  if (!a) return { x: 0, y: 0, w: 0, h: 0 };
  if (a.getBoundingClientRect) { const r = a.getBoundingClientRect(); return { x: r.left, y: r.top, w: r.width, h: r.height }; }
  return { x: a.x || 0, y: a.y || 0, w: a.w || 0, h: a.h || 0 };
}
function npOpen(kind, anchor, payload, o = {}) {
  const cur = NP.cur;
  if (o.update) { if (cur && cur.kind === kind) post({ t: 'popup', kind, seq: cur.seq, update: true, payload }); return cur; }
  const p = { kind, seq: ++NP.seq, el: o.el || (anchor && anchor.nodeType ? anchor : null), onPick: o.onPick, onEvent: o.onEvent, onClose: o.onClose };
  if (cur) npEnd(cur);
  NP.open[p.seq] = p; NP.cur = p;
  post({ t: 'popup', kind, seq: p.seq, anchor: npRect(anchor), place: o.place || 'below', align: o.align || 'left', ms: dockMs(), payload });
  return p;
}
function npEnd(p) {
  if (!p || !NP.open[p.seq]) return;
  delete NP.open[p.seq];
  if (NP.cur === p) NP.cur = null;
  if (p.onClose) p.onClose();
}
function npHide(p, animate = true) {
  if (!p || !NP.open[p.seq]) return;
  post({ t: 'popup-hide', seq: p.seq, animate });
  npEnd(p);
}
// A press on the button that opened a pop-up closes it; the click that follows must not open it again.
function npShut(p) { NP.lastEl = p.el; NP.lastAt = Date.now(); }
function npJustClosed(el) { return !!el && el === NP.lastEl && Date.now() - NP.lastAt < 700; }
// A dialog's body, with what has been typed and ticked written into the markup.
function npSnap(body) {
  const c = body.cloneNode(true), a = body.querySelectorAll('input,textarea'), b = c.querySelectorAll('input,textarea');
  a.forEach((el, i) => {
    const d = b[i];
    if (el.tagName === 'TEXTAREA') { d.textContent = el.value; return; }
    d.setAttribute('value', el.value);
    if (el.checked) d.setAttribute('checked', ''); else d.removeAttribute('checked');
  });
  return c.outerHTML;
}
// What the pop-up copy of a dialog did, played on the real one.
function npDlgEvent(body, d) {
  const all = [body, ...body.querySelectorAll('*')], el = all[d && d.i];
  if (!el) return;
  if (d.ev === 'click') el.click();
  else if (d.ev === 'input') {
    if ('value' in d) el.value = d.value;
    if ('checked' in d) el.checked = !!d.checked;
    el.dispatchEvent(new Event('input', { bubbles: true }));
    if (d.change) el.dispatchEvent(new Event('change', { bubbles: true }));
  } else if (d.ev === 'key') el.dispatchEvent(new KeyboardEvent('keydown', { key: d.key, bubbles: true, cancelable: true }));
}
if (NP.on) {
  window.etcherPopupClosed = (kind, seq) => { const p = NP.open[seq]; if (p) { npShut(p); npEnd(p); } };
  window.etcherPopupPick = (id, data, seq) => { const p = NP.open[seq]; if (p && p.onPick) p.onPick(id, data); };
  window.etcherPopupEvent = (name, data) => {
    if (name === 'dlg') { const p = NP.cur; if (p && p.onEvent) p.onEvent(data); }
    else if (name === 'toast' && data) toast(data.msg, data.kind);
    else if (name === 'zoom' && typeof data === 'number') zoomStep(data);
    else if (name === 'undo') undoStep(!!data);
    else if (name === 'restart') restartEngine();
    else if (name === 'settings') { settingsAt = 0; syncSettings().catch(() => {}); }
    else if (name === 'motion') { moLoad(); paintMotion(); }
    else if (name === 'dockreset') dockSize(DOCK_H, true);
    else if (name === 'stattab' && (data === 'health' || data === 'log')) { ST.tab = data; statTab(data); }
    else if (name === 'preftab' && typeof data === 'string') PF.tab = data;
    else if (name === 'surf' && data) {
      if (data.kind === 'apps') appsShow(true);
      else if (data.kind === 'stat') statShow(true, data.tab);
      else if (data.kind === 'prefs') prefsShow(true, data.tab);
    }
  };
  // Anything that closes when you click elsewhere closes on a press in the main window.
  document.addEventListener('pointerdown', () => { const p = NP.cur; if (p && NP.TR.includes(p.kind)) { npShut(p); npHide(p); } }, true);
  document.addEventListener('keydown', e => { const p = NP.cur; if (e.key === 'Escape' && p && NP.TR.includes(p.kind)) { e.preventDefault(); npHide(p); } }, true);
  addEventListener('resize', () => { const p = NP.cur; if (p && NP.TR.includes(p.kind)) npHide(p, false); });
  // The clip editor's menus and recording list open in the same glass pop-up window as everything else.
  window.etcherNativePop = {
    menu: (anchor, items, align, onPick, onClose) => npOpen('menu', anchor, { items }, { place: 'below', align: align || 'left', el: anchor, onPick: id => onPick(id), onClose }),
    select: (anchor, payload, onPick, onClose) => npOpen('select', anchor, payload, { el: anchor, onPick: (_, v) => onPick(v), onClose }),
    hide: (p, animate) => npHide(p, animate !== false),
    justClosed: el => npJustClosed(el),
  };
  // The clip editor's dialogs (rename, delete, louder or quieter) use the page's dialog, so they open in the glass window too.
  window.etcherDialog = (title, body, actions, o) => dialog(title, body, actions, o);
}

// The Windows file picker in the app; a typed path in a browser.
const FP = { id: 0, wait: {} };
window.etcherFileResult = (id, path) => { const r = FP.wait[id]; if (r) { delete FP.wait[id]; r(path || null); } };
function pickFile({ mode = 'open', title = 'Choose a file', name = '', ext = '', dir = '' } = {}) {
  if (SHELL) return new Promise(res => { const id = ++FP.id; FP.wait[id] = res; post({ t: 'file', id, mode, title, name, ext, dir }); });
  return new Promise(res => {
    const inp = h('input', { class: 'in', value: name, placeholder: mode === 'save' ? 'Where to save it, like C:\\Music\\take.wav' : mode === 'folder' ? 'The full folder path, like C:\\Plugins' : 'The full path, like C:\\Music\\take.wav', 'aria-label': title });
    let done = false;
    const end = v => { if (!done) { done = true; res(v); } };
    const d = dialog(title, inp, [{ label: 'Cancel', kind: 'ghost', run: () => end(null) }, { label: mode === 'save' ? 'Save' : mode === 'folder' ? 'Choose' : 'Open', kind: 'pri', run: () => end(inp.value.trim() || null) }]);
    inp.addEventListener('keydown', e => { if (e.key === 'Enter') { e.preventDefault(); end(inp.value.trim() || null); d.close(); } });
    const mo = new MutationObserver(() => { if (!d.box.isConnected) { mo.disconnect(); end(null); } });
    mo.observe(document.body, { childList: true });
    setTimeout(() => inp.focus(), 0);
  });
}
// The clip editor imports through the Windows file picker too, so it works from a pop-up window pick.
if (SHELL) window.etcherPickFile = pickFile;

// Pop-up window side: this copy of the page shows one surface at a time.
const PV = { kind: '', seq: 0, el: null, ro: null, tasks: [], made: null, raf: 0 };
const PV_TASKS = { apps: ['apps'], stat: ['health', 'log'], prefs: ['devices', 'plfold'] };
function pvClose() { if (PV.kind) post({ t: 'popup-close', seq: PV.seq }); }
function pvPick(id, data, keep) { post({ t: 'popup-pick', id, data, seq: PV.seq, keep: !!keep }); }
function pvSize() {
  PV.raf = 0;
  if (!PV.el || !PV.kind) return;
  const r = PV.el.getBoundingClientRect();
  post({ t: 'popup-size', w: Math.ceil(r.width), h: Math.ceil(r.height), seq: PV.seq });
}
function pvMeasure() { if (!PV.raf) PV.raf = requestAnimationFrame(pvSize); }
function pvShow(el) {
  PV.el = el; el.classList.add('npv');
  PV.ro.disconnect(); PV.ro.observe(el);
  $('#popEdge').hidden = false;
  pvMeasure();
}
function pvReset() {
  if (window.tipHide) tipHide();
  for (const el of [PV.el, $('#popEdge')]) if (el && el.getAnimations) el.getAnimations().forEach(a => a.cancel());
  if (PV.ro) PV.ro.disconnect();
  if (PV.el) PV.el.classList.remove('npv');
  if (PV.made) PV.made.remove();
  if (dopt && dopt.remove) { dopt.remove(); dopt = null; }
  $$('body > .menu, body > .scrim:not(#prefs)').forEach(n => n.remove());
  SURF.apps = SURF.stat = SURF.prefs = false;
  $('#appsPop').hidden = true; $('#statPop').hidden = true; $('#prefs').hidden = true;
  PV.kind = ''; PV.el = null; PV.made = null; PV.tasks = [];
  $('#popEdge').hidden = true;
}
// A list of buttons that arrow keys walk; Enter picks.
function pvKeys(box, buttons) {
  let act = -1;
  box.addEventListener('keydown', e => {
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp' && e.key !== 'Enter') return;
    const bs = buttons().filter(b => !b.disabled);
    if (!bs.length) return;
    e.preventDefault();
    if (e.key === 'Enter') { if (act >= 0 && bs[act]) bs[act].click(); return; }
    act = (act + (e.key === 'ArrowDown' ? 1 : -1) + bs.length) % bs.length;
    bs.forEach((b, i) => b.classList.toggle('act', i === act)); bs[act].scrollIntoView({ block: 'nearest' });
  });
}
function pvMenu(pl) {
  const m = h('div', { class: 'menu glass cm', role: 'menu', tabindex: '-1' });
  let n = 0;
  for (const it of (pl && pl.items) || []) {
    if (it.sep) { m.append(h('div', { class: 'sep' })); continue; }
    if (it.head) { m.append(h('div', { class: 'g', text: it.head })); continue; }
    const id = n++;
    const b = h('button', { type: 'button', role: 'menuitem', class: [it.on && 'on', it.bad && 'bad'].filter(Boolean).join(' ') || null, disabled: it.off ? '' : null }, it.label, it.key ? h('small', { text: it.key }) : null);
    b.onclick = () => pvPick(id, null);
    m.append(b);
  }
  pvKeys(m, () => $$('button', m));
  return m;
}
function pvSelect(pl) {
  const m = h('div', { class: 'glass menu', role: 'listbox', tabindex: '-1' });
  m.style.width = Math.round(Math.min(Math.max(pl.w || 280, 200), 520)) + 'px';
  const sb = selBuild(m, pl.options || [], pl.value, !!pl.search, v => pvPick(0, v), pvClose, pl.empty || '', { typed: pl.typed, ph: pl.ph });
  setTimeout(() => {
    const on = sb.buttons().find(b => b.classList.contains('on'));
    (sb.q || on || sb.buttons()[0] || m).focus();
    if (on) on.scrollIntoView({ block: 'nearest' });
  }, 0);
  return m;
}
// Morph the dialog copy into the newest markup, keeping focus and what is being typed.
function pvMorph(a, b) {
  const ak = [...a.childNodes], bk = [...b.childNodes];
  if (ak.length !== bk.length || ak.some((n, i) => n.nodeName !== bk[i].nodeName)) { a.replaceChildren(...bk); return; }
  ak.forEach((n, i) => {
    const m = bk[i];
    if (n.nodeType === 3) { if (n.data !== m.data) n.data = m.data; return; }
    if (n.nodeType !== 1) return;
    for (const at of [...n.attributes]) if (!m.hasAttribute(at.name)) n.removeAttribute(at.name);
    for (const at of [...m.attributes]) if (n.getAttribute(at.name) !== at.value) n.setAttribute(at.name, at.value);
    if ((n.tagName === 'INPUT' || n.tagName === 'TEXTAREA') && n !== document.activeElement) {
      n.value = n.tagName === 'TEXTAREA' ? m.textContent : (m.getAttribute('value') || '');
      n.checked = m.hasAttribute('checked');
    }
    pvMorph(n, m);
  });
}
function pvDialog(pl, update) {
  const tpl = document.createElement('template');
  tpl.innerHTML = pl.body || '';
  const fresh = tpl.content.firstElementChild || h('div');
  if (update && PV.made) {
    pvMorph(PV.made.querySelector('.pvb'), h('div', {}, fresh));
    return null;
  }
  const wrap = h('div', { class: 'pvb', style: 'display:contents' }, fresh);
  const acts = h('div', { class: 'acts' });
  (pl.acts || []).forEach((a, i) => { const b = h('button', { class: `btn ${a.kind || ''}`, type: 'button', text: a.label }); b.onclick = () => pvPick(i, null, true); acts.append(b); });
  const box = h('div', { class: 'glass dlg', role: 'dialog', 'aria-modal': 'true', 'aria-label': pl.title || '' }, h('h3', { text: pl.title || '' }), wrap, acts);
  box.style.setProperty('--np-max', Math.max(200, screen.availHeight - 48) + 'px');
  const idx = el => { const root = wrap.firstElementChild; return root ? [root, ...root.querySelectorAll('*')].indexOf(el) : -1; };
  const send = d => post({ t: 'relay', name: 'dlg', data: d });
  wrap.addEventListener('click', e => {
    const t = e.target.closest('button,[role=button],[role=switch],[role=radio],[role=tab],[data-v],label,a') || e.target;
    if (t.matches('input[type=checkbox],input[type=radio]')) return;
    const i = idx(t); if (i >= 0) send({ ev: 'click', i });
  });
  wrap.addEventListener('input', e => { const i = idx(e.target); if (i >= 0) send({ ev: 'input', i, value: e.target.value, checked: !!e.target.checked }); });
  wrap.addEventListener('change', e => { const i = idx(e.target); if (i >= 0) send({ ev: 'input', i, value: e.target.value, checked: !!e.target.checked, change: true }); });
  wrap.addEventListener('keydown', e => { if (e.key === 'Enter') { const i = idx(e.target); if (i >= 0) { e.preventDefault(); send({ ev: 'key', i, key: 'Enter' }); } } });
  setTimeout(() => { const f = $('input:not([type=checkbox]):not([type=radio]),textarea', wrap) || $('.btn.pri', acts) || box; if (f.focus) f.focus(); if (f.select) f.select(); }, 0);
  return box;
}
function pvInit() {
  const r = +new URLSearchParams(location.search).get('r');
  const edge = h('div', { id: 'popEdge', hidden: '' });
  if (r > 0) edge.style.setProperty('--np-r', r + 'px');
  document.body.append(edge);
  PV.ro = new ResizeObserver(pvMeasure);
  window.etcherPopupRender = (kind, pl, seq) => {
    pl = pl || {};
    const update = kind === PV.kind && seq === PV.seq;
    if (update) {
      if (kind === 'dialog') pvDialog(pl, true);
      else if (kind === 'prefs' && pl.tab) prefsTab(pl.tab);
      else if (kind === 'stat' && pl.tab) statTab(pl.tab);
      return;
    }
    pvReset();
    PV.kind = kind; PV.seq = seq; PV.tasks = PV_TASKS[kind] || [];
    moLoad();
    let el = null;
    if (kind === 'menu') { el = PV.made = pvMenu(pl); document.body.append(el); setTimeout(() => el.focus(), 0); }
    else if (kind === 'select') { el = PV.made = pvSelect(pl); document.body.append(el); }
    else if (kind === 'dialog') { el = PV.made = pvDialog(pl, false); document.body.append(el); }
    else if (kind === 'dopt') { dockOptions(true); el = dopt; }
    else if (kind === 'apps') { SURF.apps = true; el = $('#appsPop'); el.hidden = false; }
    else if (kind === 'stat') { SURF.stat = true; el = $('#statPop'); el.hidden = false; statTab(pl.tab === 'log' ? 'log' : 'health'); }
    else if (kind === 'prefs') {
      SURF.prefs = true; paintSettings(); paintMotion();
      $('#prefs').hidden = false; el = $('.dlg', $('#prefs'));
      prefsTab(pl.tab || PF.tab);
      setTimeout(() => { const f = $('#prTabs button.on'); if (f) f.focus(); }, 0);
    }
    if (!el) return;
    pvShow(el);
    tick(true);
    // Settings may have changed in the main window since this page last looked.
    syncSettings().catch(() => {});
  };
  window.etcherPopupReset = pvReset;
  window.etcherPopupAnim = (open, ms, dy) => {
    const d = dy / (devicePixelRatio || 1);
    for (const el of [PV.el, $('#popEdge')]) {
      if (!el || !el.animate) continue;
      el.animate(open ? [{ opacity: 0, transform: `translateY(${d}px)` }, { opacity: 1, transform: 'none' }] : [{ opacity: 1, transform: 'none' }, { opacity: 0, transform: `translateY(${d}px)` }],
        { duration: ms, easing: open ? 'cubic-bezier(.2,.8,.2,1)' : 'cubic-bezier(.4,0,1,1)', fill: open ? 'none' : 'forwards' });
    }
  };
  // Drag Preferences and dialogs by their heading.
  document.addEventListener('mousedown', e => {
    if (e.button || !PV.kind || e.target.closest('button,input,textarea,a,.seg')) return;
    if (e.target.closest('.npv .ph, .npv > h3')) { e.preventDefault(); post({ t: 'drag' }); }
  });
  document.addEventListener('keydown', e => {
    if (e.key !== 'Escape' || e.defaultPrevented || !PV.kind) return;
    if ($$('body > .menu, body > .scrim:not(#prefs)').some(n => n !== PV.made)) return;
    e.preventDefault(); pvClose();
  });
}
