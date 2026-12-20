'use strict';
// The session mixer's data and its level maths.
/* ================================================================ session mixer */
// Ableton's session view: tracks, then returns, then the master pinned on the
// right. Each track has Audio From, its input, Monitor, Audio To, effects,
// a send knob per return, pan, a fader, a meter, and on, solo and record.
const COLORS = ['blue', 'mauve', 'pink', 'red', 'peach', 'yellow', 'green', 'teal', 'sky', 'lavender'];
// A colour is one of the named Mocha colours or a custom #rrggbb the owner typed.
function colCss(c) { return COLORS.includes(c) ? `var(--${c})` : /^#[0-9a-f]{6}$/i.test(c || '') ? c : ''; }
function parseColour(t) {
  t = String(t || '').trim().toLowerCase();
  let m = t.match(/^#?([0-9a-f]{3})$/);
  if (m) return '#' + [...m[1]].map(x => x + x).join('');
  m = t.match(/^#?([0-9a-f]{6})$/);
  if (m) return '#' + m[1];
  m = t.match(/^(?:rgba?\s*\()?\s*(\d{1,3})\s*[, ]\s*(\d{1,3})\s*[, ]\s*(\d{1,3})\s*(?:[,\/]\s*[\d.]+%?\s*)?\)?$/);
  if (m && m.slice(1, 4).every(v => +v <= 255)) return '#' + m.slice(1, 4).map(v => (+v).toString(16).padStart(2, '0')).join('');
  return '';
}
// The swatch grid plus a custom colour row, shared by every colour dialog.
function colourBox(cur, onPick) {
  const box = h('div', { class: 'cpk' });
  const custom = !COLORS.includes(cur) && colCss(cur) ? cur : '';
  const sw = h('button', { type: 'button', class: 'cust' + (custom ? ' sel' : ''), style: `--c:${custom || 'var(--s0)'}`, 'aria-label': 'Custom colour', 'data-tip': 'Your colour' });
  const inp = h('input', { class: 'in', type: 'text', spellcheck: 'false', placeholder: '#89B4FA or 137, 180, 250', value: custom.toUpperCase(), 'aria-label': 'Custom colour, hex or RGB' });
  for (const c of COLORS) {
    const b = h('button', { type: 'button', class: c === cur ? 'sel' : '', style: `--c:var(--${c})`, 'aria-label': c, 'data-tip': c[0].toUpperCase() + c.slice(1) });
    b.onclick = () => { $$('button', box).forEach(o => o.classList.toggle('sel', o === b)); inp.classList.remove('bad'); onPick(c); };
    box.append(b);
  }
  const use = () => { const v = parseColour(inp.value); inp.classList.toggle('bad', !!inp.value.trim() && !v); if (!v) return; sw.style.setProperty('--c', v); $$('button', box).forEach(o => o.classList.toggle('sel', o === sw)); onPick(v); };
  inp.oninput = use; inp.onchange = use; sw.onclick = () => { if (parseColour(inp.value)) use(); else inp.focus(); };
  box.append(h('div', { class: 'cpkc' }, h('span', { class: 'lab', text: 'Custom' }), sw, inp));
  return box;
}
// Safe storage helpers, used for every key on the page (defined before the
// state that reads them, so a blocked store can never blank the page).
// POPUP and post are declared later; both exist by the time anything calls lsSet.
const lsGet = k => { try { return localStorage.getItem(k); } catch (e) { return null; } };
const lsSet = (k, v) => {
  try { localStorage.setItem(k, v); } catch (e) {}
  if (typeof POPUP !== 'undefined' && POPUP && k.startsWith('etcher.motion.')) post({ t: 'relay', name: 'motion' });
};

const SM = { data: null, err: null, apps: [], devs: [], cables: [], listsAt: 0, optsVer: 0, hold: {}, peak: {}, sel: lsGet('etcher.sel') || 'master', tab: lsGet('etcher.tab') || 'session' };
const clamp = (v, a = 0, b = 1) => Math.min(b, Math.max(a, v));
// Faders and send knobs run from silent through -60 dB up to +12 dB, even in dB,
// so 0 dB sits about five sixths of the way up. LEVEL_MAX is +12 dB as a gain.
const LEVEL_MAX = 4;
const posToGain = p => p <= 0.002 ? 0 : Math.min(LEVEL_MAX, Math.pow(10, (p * 72 - 60) / 20));
const gainToPos = g => g <= 0.001 ? 0 : clamp((20 * Math.log10(g) + 60) / 72);
const panText = v => Math.abs(v) < 0.005 ? 'C' : `${Math.round(Math.abs(v) * 50)}${v < 0 ? 'L' : 'R'}`;
const letter = i => i < 26 ? String.fromCharCode(65 + i) : String(i + 1);

// One throttle per strip and field, so a fader and a pan moved together both land.
// Session replies can land out of order (a poll sent before a change answers after it).
// Each request takes a number when it is sent, and a reply older than the one shown is dropped.
let sessSent = 0, sessShown = 0;
const sessionWrites = new Set();
let sessionFailures = 0;
function sessionWrite(path, body) {
  return trackSessionWrite(api(path, body));
}
function trackSessionWrite(write) {
  sessionWrites.add(write);
  write.then(() => sessionWrites.delete(write), () => {
    sessionFailures++;
    sessionWrites.delete(write);
  });
  return write;
}
async function sessApi(path, body) {
  const n = ++sessSent;
  const j = await (body === undefined ? api(path) : sessionWrite(path, body));
  if (n > sessShown) {
    sessShown = n;
    SM.data = j;
    // Keep the fallback in step with the accepted session even while streaming.
    const live = Object.create(null);
    for (const strip of j.live?.strips || []) live[strip.id] = strip;
    MT.fb = live;
    if (!MT.live) meterKick();
  }
  return j;
}
let sendErrAt = 0;
const sendSet = throttleBy((id, body) => id + '|' + Object.keys(body).join(',') + '|' + Object.keys(body.sends || {}).sort().join(','), (id, body) => {
  sessShown = ++sessSent; // polls already on the way still hold the old value
  return sessionWrite('/app/session/set', { strip: id, ...body }).catch(e => {
    const now = Date.now();
    if (now - sendErrAt > 5000) { sendErrAt = now; toast(e.message, 'bad'); }
    return false;
  });
}, 50);
// desk.js paintSession skips its repaint when the saved session is unchanged, which
// leaves live strip state (status dot, playing slot) and the multi-selection stale.
// Force the repaint when that live state alone moves; ordinary calls keep the gate.
let lastLiveSig = null;
function livePaintSig() {
  const d = SM.data;
  if (!d) return '';
  const strips = ((d.live || {}).strips || []).map(x => [x.id, x.state, x.detail, x.rec != null ? 1 : 0, x.clip ? x.clip.slot : null]);
  const multi = SM.multi ? [...SM.multi].sort().join(',') : '';
  return JSON.stringify([strips, multi]);
}
function paintIfLiveChanged() {
  const sig = livePaintSig();
  const force = sig !== lastLiveSig;
  lastLiveSig = sig;
  paintSession(force || undefined);
}
async function act(id, body) {
  try { await sessApi('/app/session/set', { strip: id, ...body }); paintIfLiveChanged(); return true; }
  catch (e) { toast(e.message, 'bad'); return false; }
}
// Deleted strips leave nothing behind: their held peaks and any place in the
// multi-selection go too (the meter observer itself is meters.js's; see the
// fix report handoff for the missing teardown hook in keyed).
function pruneStaleStrips() {
  const s = SM.data.session;
  const live = new Set(['master', ...s.tracks.map(t => t.id), ...s.returns.map(r => r.id), ...((s.groups || []).map(g => g.id))]);
  for (const id of Object.keys(SM.peak)) if (!live.has(id)) delete SM.peak[id];
  if (SM.multi) for (const id of [...SM.multi]) if (!live.has(id)) SM.multi.delete(id);
}
async function loadSession() {
  try { await sessApi('/app/session'); SM.err = null; } catch (e) { SM.err = e.message; }
  if (SM.data && SM.data.session) pruneStaleStrips();
  if (Date.now() - SM.listsAt > 5000) { SM.listsAt = Date.now(); loadLists(); }
  paintIfLiveChanged();
  if (SM.tab === 'arr' && typeof arrPaint === 'function') arrPaint();
}
async function loadLists() {
  try {
    const [a, d, v] = await Promise.all([api('/app/apps'), api('/app/devices'), api('/app/vdev')]);
    const sig = JSON.stringify([a.apps, d.devices.map(x => [x.name, x.flow, x.channels]), (d.cables || []).map(x => [x.id, x.bound]), d.paths || null, d.asio_device, v.driver, v.assigned]);
    SM.apps = a.apps || []; SM.devs = (d.devices || []).filter(x => !x.etcher);
    SM.asioDevice = d.asio_device || ''; SM.vdev = v; SM.cables = d.cables || []; PATHS = d.paths || null;
    if (sig !== SM.listSig) { SM.listSig = sig; SM.optsVer++; paintSession(); }
  } catch (e) { /* the lists stay as they were */ }
}
