'use strict';
// Shared helpers: element makers, the server call, toasts, sound device names.
/* ================================================================ helpers */
const $ = (s, r = document) => r.querySelector(s);
const $$ = (s, r = document) => [...r.querySelectorAll(s)];
const SHELL = !!window.ipc;
const post = m => { if (SHELL) window.ipc.postMessage(JSON.stringify(m)); };
// In the app, menus, pick lists, panels and dialogs open in a glass window of their own (the same page, loaded with ?popup=1).
const POPUP = /[?&]popup=1\b/.test(location.search);
// The hover tip and the toasts show in two more glass windows (the page again, with ?bubble=1).
const BUBBLE = /[?&]bubble=1\b/.test(location.search);
const NP = { on: SHELL && !POPUP && !BUBBLE, seq: 0, cur: null, open: {}, k: {}, lastEl: null, lastAt: 0, TR: ['menu', 'select', 'apps', 'stat', 'dopt'] };
function h(tag, attrs, ...kids) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (v == null || v === false) continue;
    if (k === 'class') el.className = v;
    else if (k === 'text') el.textContent = v;
    else if (k === 'html') el.innerHTML = v;
    else if (k.startsWith('on')) el.addEventListener(k.slice(2), v);
    else el.setAttribute(k, v === true ? '' : v);
  }
  for (const c of kids.flat()) if (c != null && c !== false) el.append(c.nodeType ? c : document.createTextNode(c));
  return el;
}
const P = {
  vol: '<path d="M11 4.7a.7.7 0 0 0-1.2-.5L6.4 7.6A1.4 1.4 0 0 1 5.4 8H3a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2.4a1.4 1.4 0 0 1 1 .4l3.4 3.4a.7.7 0 0 0 1.2-.5z"/><path d="M16 9a5 5 0 0 1 0 6"/><path d="M19.4 5.6a9 9 0 0 1 0 12.8"/>',
  mute: '<path d="M11 4.7a.7.7 0 0 0-1.2-.5L6.4 7.6A1.4 1.4 0 0 1 5.4 8H3a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2.4a1.4 1.4 0 0 1 1 .4l3.4 3.4a.7.7 0 0 0 1.2-.5z"/><path d="m22 9-6 6M16 9l6 6"/>',
  mic: '<path d="M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3Z"/><path d="M19 10v2a7 7 0 0 1-14 0v-2"/><path d="M12 19v3"/>',
  micOff: '<path d="m2 2 20 20"/><path d="M18.89 13.23A7.12 7.12 0 0 0 19 12v-2M5 10v2a7 7 0 0 0 12 5M15 9.34V5a3 3 0 0 0-5.68-1.33M9 9v3a3 3 0 0 0 5.12 2.12M12 19v3"/>',
  speaker: '<rect width="16" height="20" x="4" y="2" rx="2"/><circle cx="12" cy="14" r="4"/><path d="M12 6h.01"/>',
  arrow: '<path d="M5 12h14M12 5l7 7-7 7"/>',
  trash: '<path d="M3 6h18M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2"/>',
  check: '<path d="M20 6 9 17l-5-5"/>',
  chev: '<path d="m6 9 6 6 6-6"/>',
  play: '<polygon points="6 3 20 12 6 21 6 3"/>',
  stop: '<rect x="5" y="5" width="14" height="14" rx="2"/>',
  ok: '<circle cx="12" cy="12" r="10"/><path d="m9 12 2 2 4-4"/>',
  warn: '<path d="m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3"/><path d="M12 9v4M12 17h.01"/>',
  bad: '<circle cx="12" cy="12" r="10"/><path d="m15 9-6 6M9 9l6 6"/>',
  info: '<circle cx="12" cy="12" r="10"/><path d="M12 16v-4M12 8h.01"/>',
  wave: '<path d="M2 13a2 2 0 0 0 2-2V7a2 2 0 0 1 4 0v13a2 2 0 0 0 4 0V4a2 2 0 0 1 4 0v13a2 2 0 0 0 4 0v-4a2 2 0 0 1 2-2"/>',
  layers: '<path d="m12 2 10 5-10 5L2 7z"/><path d="m2 17 10 5 10-5"/><path d="m2 12 10 5 10-5"/>',
  route: '<circle cx="6" cy="19" r="3"/><path d="M9 19h8.5a3.5 3.5 0 0 0 0-7h-11a3.5 3.5 0 0 1 0-7H15"/><circle cx="18" cy="5" r="3"/>',
  plus: '<path d="M5 12h14M12 5v14"/>',
  input: '<path d="M2 12h4l3-9 6 18 3-9h4"/>',
  headphones: '<path d="M3 14h3a2 2 0 0 1 2 2v3a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-7a9 9 0 0 1 18 0v7a2 2 0 0 1-2 2h-1a2 2 0 0 1-2-2v-3a2 2 0 0 1 2-2h3"/>',
  game: '<path d="M6 11h4M8 9v4M15 12h.01M18 10h.01"/><path d="M17.32 5H6.68a4 4 0 0 0-3.98 3.59l-.6 5.4A3 3 0 0 0 5.08 17.3c1 0 1.9-.5 2.4-1.3L8.5 14h7l1 2c.5.8 1.4 1.3 2.4 1.3a3 3 0 0 0 2.98-3.3l-.6-5.4A4 4 0 0 0 17.32 5z"/>',
  music: '<path d="M9 18V5l12-2v13"/><circle cx="6" cy="18" r="3"/><circle cx="18" cy="16" r="3"/>',
  chat: '<path d="M7.9 20A9 9 0 1 0 4 16.1L2 22Z"/>',
  globe: '<circle cx="12" cy="12" r="10"/><path d="M12 2a14.5 14.5 0 0 0 0 20 14.5 14.5 0 0 0 0-20M2 12h20"/>',
  radio: '<path d="M4.9 19.1C1 15.2 1 8.8 4.9 4.9M7.8 16.2c-2.3-2.3-2.3-6.1 0-8.5"/><circle cx="12" cy="12" r="2"/><path d="M16.2 7.8c2.3 2.3 2.3 6.1 0 8.5M19.1 4.9C23 8.8 23 15.1 19.1 19"/>',
  video: '<path d="m16 13 5.2 3.5a.5.5 0 0 0 .8-.4V7.9a.5.5 0 0 0-.8-.4L16 11"/><rect x="2" y="6" width="14" height="12" rx="2"/>',
  bell: '<path d="M6 8a6 6 0 0 1 12 0c0 7 3 9 3 9H3s3-2 3-9"/><path d="M10.3 21a1.94 1.94 0 0 0 3.4 0"/>',
  monitor: '<rect width="20" height="14" x="2" y="3" rx="2"/><path d="M8 21h8M12 17v4"/>',
  star: '<path d="M12 2l3.09 6.26L22 9.27l-5 4.87 1.18 6.88L12 17.77l-6.18 3.25L7 14.14 2 9.27l6.91-1.01z"/>',
  lines: '<path d="M2 10v3M6 6v11M10 3v18M14 8v7M18 5v13M22 10v3"/>',
  open: '<path d="M15 3h6v6M10 14 21 3M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"/>',
  wrench: '<path d="M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.77-3.77a6 6 0 0 1-7.94 7.94l-6.91 6.91a2.12 2.12 0 0 1-3-3l6.91-6.91a6 6 0 0 1 7.94-7.94l-3.76 3.76z"/>',
  more: '<circle cx="12" cy="12" r="1"/><circle cx="19" cy="12" r="1"/><circle cx="5" cy="12" r="1"/>',
  shut: '<rect width="18" height="18" x="3" y="3" rx="2"/><path d="M9 3v18M16 15l-3-3 3-3"/>',
  unshut: '<rect width="18" height="18" x="3" y="3" rx="2"/><path d="M9 3v18M14 9l3 3-3 3"/>',
  plug: '<path d="M12 22v-5M9 8V2M15 8V2M18 8v5a4 4 0 0 1-4 4h-4a4 4 0 0 1-4-4V8z"/>',
  midi: '<rect width="20" height="16" x="2" y="4" rx="2"/><path d="M6 4v9M10 4v9M14 4v9M18 4v9M6 13h1M10 13h1M14 13h1M18 13h1"/>',
  drum: '<path d="m2 2 8 8M22 2l-8 8"/><ellipse cx="12" cy="9" rx="10" ry="5"/><path d="M7 13.4v7.9M12 14v8M17 13.4v7.9M2 9v8a10 5 0 0 0 20 0V9"/>',
  sliders: '<path d="M4 21v-7M4 10V3M12 21v-9M12 8V3M20 21v-5M20 12V3M2 14h4M10 8h4M18 16h4"/>',
  user: '<circle cx="12" cy="8" r="5"/><path d="M20 21a8 8 0 0 0-16 0"/>',
  phone: '<rect width="14" height="20" x="5" y="2" rx="2"/><path d="M12 18h.01"/>',
  heart: '<path d="M19 14c1.49-1.46 3-3.21 3-5.5A5.5 5.5 0 0 0 16.5 3c-1.76 0-3 .5-4.5 2-1.5-1.5-2.74-2-4.5-2A5.5 5.5 0 0 0 2 8.5c0 2.3 1.5 4.05 3 5.5l7 7Z"/>',
  zap: '<path d="M13 2 3 14h9l-1 8 10-12h-9l1-8z"/>',
  sparkles: '<path d="M9.94 15.5A2 2 0 0 0 8.5 14.06l-6.14-1.58a.5.5 0 0 1 0-.96L8.5 9.94A2 2 0 0 0 9.94 8.5l1.58-6.14a.5.5 0 0 1 .96 0L14.06 8.5A2 2 0 0 0 15.5 9.94l6.14 1.58a.5.5 0 0 1 0 .96L15.5 14.06a2 2 0 0 0-1.44 1.44l-1.58 6.14a.5.5 0 0 1-.96 0z"/><path d="M20 3v4M22 5h-4M4 17v2M5 18H3"/>',
  flame: '<path d="M8.5 14.5A2.5 2.5 0 0 0 11 12c0-1.38-.5-2-1-3-1.07-2.14-.22-4.05 2-6 .5 2.5 2 4.9 4 6.5 2 1.6 3 3.5 3 5.5a7 7 0 1 1-14 0c0-1.15.43-2.29 1-3a2.5 2.5 0 0 0 2.5 2.5z"/>',
  moon: '<path d="M12 3a6 6 0 0 0 9 9 9 9 0 1 1-9-9Z"/>',
  disc: '<circle cx="12" cy="12" r="10"/><circle cx="12" cy="12" r="2"/>',
};
const icon = (name, cls = 'i s') => h('span', { style: 'display:contents', html: `<svg class="${cls}" viewBox="0 0 24 24">${P[name]}</svg>` }).firstChild;
async function api(path, body) {
  const opt = body === undefined ? { headers: { 'X-Etcher': '1' } } : { method: 'POST', headers: { 'X-Etcher': '1', 'Content-Type': 'application/json' }, body: JSON.stringify(body) };
  // Never wait for ever on a reply that never comes. Long jobs (an effect render, a scan) get more time.
  const slow = /\/(editor|scan|render|import|install|vdev|plugins|sets|engine|routing|fx|update)/.test(path);
  if (typeof AbortSignal !== 'undefined' && AbortSignal.timeout) opt.signal = AbortSignal.timeout(slow ? 180000 : 20000);
  let r;
  try { r = await fetch(path, opt); }
  catch (e) {
    if (e && (e.name === 'TimeoutError' || e.name === 'AbortError')) { const x = new Error('Etcher did not answer in time. Try again.'); x.status = 0; throw x; }
    throw e;
  }
  const j = await r.json().catch(() => ({}));
  if (!r.ok) { const e = new Error(j.error || `${r.status} ${r.statusText}`); e.need = j.need; e.status = r.status; throw e; }
  return j;
}
// The look the tip and toast windows copy: the page's colours and flags.
function lookRoot() { const de = document.documentElement; return { style: de.getAttribute('style') || '', data: { ...de.dataset } }; }
// Plays the closing animation, then takes the node away. With motion off it goes at once.
function fadeOut(el, done) {
  if (!el || el.classList.contains('out')) return;
  const rm = () => { if (el.isConnected) el.remove(); if (done) done(); };
  if (!el.isConnected || document.documentElement.dataset.rm === '1' || matchMedia('(prefers-reduced-motion: reduce)').matches) return rm();
  el.classList.add('out');
  let gone = false; const fin = () => { if (!gone) { gone = true; rm(); } };
  el.addEventListener('animationend', fin, { once: true });
  setTimeout(fin, 450);
}
function toast(msg, kind = 'info', action) {
  if (BUBBLE) return;
  if (POPUP && !action) { post({ t: 'relay', name: 'toast', data: { msg: String(msg), kind } }); return; }
  const t = h('div', { class: `glass toast ${kind}` }, icon(kind === 'bad' ? 'bad' : kind === 'ok' ? 'ok' : 'info', 'i'), h('span', { text: msg }));
  t._m = { id: (toast.n = (toast.n || 0) + 1), kind, msg: String(msg), act: action ? action.label : '' };
  t.dataset.tid = t._m.id;
  // An optional button, like Undo: it takes the toast away and runs once.
  if (action) { const b = h('button', { class: 'btn sm', type: 'button', text: action.label }); b.onclick = () => { fadeOut(t); action.run(); }; t.append(b); }
  $('#toasts').append(t);
  // Preferences, Behaviour: messages stay up a short, normal or long time.
  const f = ({ short: 0.6, long: 1.8 })[S && S.toast_len] || 1;
  setTimeout(() => fadeOut(t), f * (action ? 9000 : kind === 'bad' ? 6000 : 3500));
  return t;
}
// In the app the toasts show in a glass window of their own. The page keeps the
// stack (hidden) as the list of what is up, so timeouts and Undo work as before.
if (NP.on) {
  const box = $('#toasts');
  box.style.visibility = 'hidden';
  new MutationObserver(() => {
    const items = $$('.toast', box).map(t => t._m).filter(Boolean);
    let ms = 0; try { ms = dockMs(); } catch (e) {}
    post(items.length ? { t: 'toast', items, ms, root: lookRoot() } : { t: 'toast-hide' });
  }).observe(box, { childList: true });
  window.etcherBubbleAct = id => { const b = $(`#toasts [data-tid="${id}"] button`); if (b) b.click(); };
}
function throttle(fn, ms) {
  let last = 0, timer = null, args = null;
  return (...a) => {
    args = a;
    const wait = ms - (Date.now() - last);
    if (wait <= 0) { last = Date.now(); fn(...args); args = null; }
    else if (!timer) timer = setTimeout(() => { timer = null; last = Date.now(); if (args) { fn(...args); args = null; } }, wait);
  };
}
// Follow one pointer drag until it ends, then drop every listener at once.
// It ends on release, on cancel, or when the element loses the pointer.
function drag(el, move, end) {
  const ac = new AbortController(), o = { signal: ac.signal };
  const stop = ev => { ac.abort(); end && end(ev); };
  el.addEventListener('pointermove', move, o);
  for (const t of ['pointerup', 'pointercancel', 'lostpointercapture']) el.addEventListener(t, stop, o);
}
// One throttle per target (an app, a device, an effect setting), so moving two at once loses neither.
// Keep one outstanding write and one latest value per target. File commands can
// flush the trailing value immediately without racing the outstanding write.
function throttleBy(keyOf, fn, ms) {
  const m = new Map();
  function schedule(k, t) {
    if (t.pending || t.timer) return;
    const wait = t.last + ms - Date.now();
    if (wait <= 0) fire(k, t);
    else t.timer = setTimeout(() => fire(k, t), wait);
  }
  function fire(k, t) {
    clearTimeout(t.timer);
    t.timer = null;
    const args = t.args;
    t.args = null;
    t.last = Date.now();
    const finished = () => {
      t.pending = null;
      if (t.args) schedule(k, t);
      else t.gc = setTimeout(() => m.delete(k), ms);
    };
    const result = fn(...args);
    if (result?.then) t.pending = result.finally(finished);
    else finished();
  }
  const send = (...args) => {
    const k = keyOf(...args);
    let t = m.get(k);
    if (!t) { t = { last: -Infinity }; m.set(k, t); }
    if (t.gc) { clearTimeout(t.gc); t.gc = null; }
    t.args = args;
    schedule(k, t);
  };
  send.busy = () => {
    for (const t of m.values()) if (t.args || t.pending) return true;
    return false;
  };
  send.flush = async () => {
    for (;;) {
      const writes = [];
      for (const [k, t] of m) {
        if (t.args && !t.pending) fire(k, t);
        if (t.pending) writes.push(t.pending);
      }
      if (!writes.length) return true;
      if ((await Promise.all(writes)).includes(false)) return false;
    }
  };
  return send;
}
// onRemove(key, el), when given, runs for every element that leaves, so callers can drop per-item
// state (ResizeObservers, peaks, selections) instead of leaking it when an item goes away (09-14).
function keyed(box, items, key, make, update, onRemove) {
  const old = new Map([...box.children].filter(e => e.dataset.key != null).map(e => [e.dataset.key, e]));
  let prev = null;
  for (const it of items) {
    const k = key(it);
    let el = old.get(k);
    if (el) old.delete(k); else { el = make(it); el.dataset.key = k; }
    update(el, it);
    const want = prev ? prev.nextElementSibling : box.firstElementChild;
    if (el !== want) box.insertBefore(el, want);
    prev = el;
  }
  old.forEach(e => { onRemove && onRemove(e.dataset.key, e); e.remove(); });
  [...box.children].filter(e => e.dataset.key == null).forEach(e => { onRemove && onRemove(e.dataset.key, e); e.remove(); });
}
// Plain names for sound devices. The VB driver's names never show: Matrix's
// cables appear by the names they have in Windows, and each channel of Etcher's
// sound card by where Matrix's fixed patch sends it (PATHS, from /app/devices).
let PATHS = null;
const VB_TAIL = /\s*\(VAIO \d+\)\s*\(VB-Audio Matrix VAIO\)\s*$/i;
const isAsio = n => /^asio:/i.test(n || '');
const asioChans = n => { const m = /\s(\d+)\/(\d+)$/.exec(n || ''); return m ? [+m[1], +m[2]] : null; };
// The channels an input choice on Etcher's sound card means: '' is 1/2, 'left' and 'right' are 1 and 2.
function chansOf(input) {
  const v = String(input || '');
  if (!v) return [1, 2];
  if (v === 'left') return [1];
  if (v === 'right') return [2];
  const m = /^(\d+)(?:\/(\d+))?$/.exec(v);
  return m ? (m[2] ? [+m[1], +m[2]] : [+m[1]]) : null;
}
// What these channels of Etcher's sound card are: 'in' is what Etcher hears, 'out' where it plays.
function pathName(side, chans) {
  const list = PATHS && PATHS[side === 'in' ? 'inputs' : 'outputs'];
  if (!list || !chans) return '';
  const a = chans[0], exact = list.find(x => x.first === a && x.count === chans.length);
  if (exact) return exact.name;
  if (chans.length !== 1) return '';
  const pair = list.find(x => x.count === 2 && (x.first === a || x.first + 1 === a));
  if (!pair) return '';
  const left = pair.first === a, hw = /(\d+)\/(\d+)$/.exec(pair.name);
  // A hardware pair names its own channels (in 3/4 gives in 3); a cable gets left or right.
  return hw ? pair.name.replace(/\d+\/\d+$/, left ? hw[1] : hw[2]) : `${pair.name} ${left ? 'left' : 'right'}`;
}
const chText = c => c.join('/');
const splitName = n => {
  n = String(n || '');
  if (VB_TAIL.test(n)) return [n.replace(VB_TAIL, ''), 'virtual cable'];
  if (isAsio(n)) {
    const ch = asioChans(n);
    if (!ch) return ['Etcher inputs', 'pick the channels below'];
    return [pathName('out', ch) || `Etcher out ${chText(ch)}`, `Etcher out ${chText(ch)}`];
  }
  const m = /^(.*?)\s*\((.*)\)\s*$/.exec(n);
  return m ? [m[1], m[2].replace(/^\d+-\s*/, '')] : [n, ''];
};
const initials = n => (n || '?').replace(/[^A-Za-z0-9 ]/g, ' ').trim().split(/\s+/).slice(0, 2).map(w => w[0]).join('').toUpperCase() || '?';
const level = p => p <= 0 ? 0 : Math.max(0, Math.min(1, (20 * Math.log10(p) + 60) / 60));
const fmtDb = d => { const t = (Math.abs(d) < 0.05 ? 0 : d).toFixed(1); return `${+t > 0 ? '+' : ''}${t} dB`; };
const db = g => g <= 0 ? 'Off' : fmtDb(20 * Math.log10(g));
const clock = ms => new Date(ms).toLocaleTimeString([], { hour: 'numeric', minute: '2-digit', second: '2-digit' }).toLowerCase();
const ago = s => s < 60 ? `${s} s` : s < 3600 ? `${Math.floor(s / 60)} min` : `${Math.floor(s / 3600)} h ${Math.floor(s % 3600 / 60)} min`;
function setRange(r, v) { if (!r._drag) r.value = v; fillRange(r); }
function fillRange(r) { const p = (r.value - r.min) / (r.max - r.min) * 100; r.style.setProperty('--p', p + '%'); }
document.addEventListener('pointerdown', e => { if (e.target.matches && e.target.matches('input[type=range]')) e.target._drag = true; });
for (const t of ['pointerup', 'pointercancel']) document.addEventListener(t, () => $$('input[type=range]').forEach(r => r._drag = false));
document.addEventListener('input', e => { if (e.target.matches('input[type=range]')) fillRange(e.target); });

function sw(on, label, onchange) {
  const b = h('button', { class: 'sw', role: 'switch', 'aria-checked': String(!!on), 'aria-label': label });
  b.addEventListener('click', () => { const v = b.getAttribute('aria-checked') !== 'true'; b.setAttribute('aria-checked', String(v)); onchange(v); });
  return b;
}
function seg(box, value, onpick) {
  $$('button', box).forEach(b => {
    const on = (b.dataset.v ?? b.dataset.t ?? b.dataset.m ?? b.dataset.f) === value;
    b.classList.toggle('on', on);
    if (b.getAttribute('role') === 'tab') b.setAttribute('aria-selected', String(on));
    b.onclick = () => onpick(b.dataset.v ?? b.dataset.t ?? b.dataset.m ?? b.dataset.f);
  });
}

/* tooltip: opaque Mocha pill in-page, crisp 3px gradient edge, no DWM shadow lag */
