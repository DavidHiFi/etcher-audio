'use strict';
// Effect chains and the device panel's effects.
/* ================================================================ effects */
const FX = { data: null, at: 0, open: new Set(), err: null, failures: 0 };
const kindOf = id => (FX.data && FX.data.kinds.find(k => k.id === id)) || null;
const WORK = { 'tube-compressor': 'Squeezing', 'de-esser': 'Softening', gate: 'Closing', limiter: 'Catching' };
async function loadFx() {
  const sent = fxSent, previous = FX.data;
  try {
    const next = await api('/app/fx');
    if (sent !== fxSent || previous !== FX.data) return;
    FX.data = next;
    FX.err = null;
    FX.at = Date.now();
  } catch (e) { FX.err = e.message; }
  paintFxViews();
}
function paintFxViews() {
  if (BR.open && BR.tab === 'plugins') paintPl();
  paintDev();
}
// A chain replacement copies the whole rack. Apply earlier power and parameter
// edits first so that copy cannot put an old setting back.
function queueFx(edit) {
  const next = (FX.saveQ || Promise.resolve()).then(edit).catch(e => {
    FX.failures++;
    toast(e.message, 'bad');
    return null;
  });
  FX.saveQ = next;
  next.then(() => { if (FX.saveQ === next) FX.saveQ = null; });
  return next;
}
function flushFx() {
  sendPathParam.flush();
  sendScPath.flush();
  queuedParams.clear();
  return FX.saveQ;
}
function fxPost(path, body, ok, onError) {
  if (path === '/app/fx/effect' && !body.step_id) {
    body.step_id = effAt(body.chain, body.path || [body.number - 1])?.id;
  }
  flushFx();
  return queueFx(() => writeFx(path, body, ok, onError));
}
async function writeFx(path, body, ok, onError) {
  const n = ++fxSent;
  try {
    const j = await api(path, body);
    fxTake(j, n);
    paintFxViews();
    if (ok) toast(typeof ok === 'function' ? ok(j) : ok, 'ok');
    return j;
  } catch (e) {
    FX.failures++;
    if (onError) onError(e.message);
    toast(e.message, 'bad');
    await loadFx();
    return null;
  }
}
const chainsCopy = () => JSON.parse(JSON.stringify(FX.data.chains));
// While a setting is being dragged, only the reply to the newest move is shown,
// so an older answer never pulls the control back under the pointer.
let fxSent = 0;
function fxTake(j, n) { if (n === fxSent) { FX.data = j; FX.at = Date.now(); } }
function sameSteps(a, b) {
  return a.length === b.length && a.every((step, i) =>
    step.id === b[i].id && sameSteps(step.effects || [], b[i].effects || []));
}
function saveChains(fn, ok) {
  const original = FX.data.chains;
  flushFx();
  return queueFx(() => {
    if (original !== FX.data.chains && original.some(c => {
      const current = FX.data.chains.find(x => x.name === c.name);
      return !current || !sameSteps(c.effects, current.effects);
    })) throw new Error('The rack changed. Try that edit again.');
    const chains = chainsCopy();
    if (fn(chains) === false) return null;
    return writeFx('/app/fx/chains', { chains }, ok);
  });
}
const isLog = p => p.kind === 'number' && p.unit === 'Hz' && p.min > 0 && p.max / p.min >= 10;
const toPos = (p, v) => isLog(p) ? Math.round(1000 * Math.log(v / p.min) / Math.log(p.max / p.min)) : v;
const fromPos = (p, x) => {
  if (!isLog(p)) return +x;
  const v = p.min * Math.pow(p.max / p.min, x / 1000);
  return v >= 1000 ? Math.round(v / 10) * 10 : Math.round(v);
};
function fmtVal(p, v) {
  if (p.kind === 'switch') return v >= .5 ? 'On' : 'Off';
  if (p.kind === 'pick') return p.choices[Math.round(v)] || '';
  if (p.unit === 'Hz' && v >= 1000) return `${(v / 1000).toFixed(v >= 10000 ? 1 : 2).replace(/\.?0+$/, '')} kHz`;
  const d = p.step >= 1 || p.macro != null ? 0 : p.step >= .1 ? 1 : 2;
  const s = (+v).toFixed(d);
  const sign = (p.unit === 'dB' || p.unit === 'semitones') && v > 0 ? '+' : '';
  return `${sign}${s}${p.unit === '%' ? '%' : p.unit === 'x' ? '×' : p.unit ? ' ' + p.unit : ''}`;
}
const valOf = (e, p) => p.macro != null ? 100 * (((e.macros || [])[p.macro] || {}).value || 0) : e.params && e.params[p.id] != null ? e.params[p.id] : p.def;
const effName = e => e.label || e.name || (kindOf(e.kind) || { name: e.kind }).name;
// A typed value may carry the unit it is shown with, so "2 kHz" and "2k" parse like the readout.
function parseTyped(t, pm) {
  const m = String(t).trim().match(/^([+-]?[\d.,]+)\s*(khz|hz|db|ms|semitones?|st|s|octaves?|cents?|%|x|×|q|k)?$/i);
  if (!m) return parseNum(t);
  const v = parseNum(m[1]);
  if (v == null) return null;
  return pm && pm.unit === 'Hz' && /^(k|khz)$/i.test(m[2] || '') ? v * 1000 : v;
}
function isPlug(x) { return x.kind === 'plugin' || x.kind === 'vst2'; }
function isTapeStop(x) {
  return x.kind === 'plugin' && (x.uid?.toUpperCase() === '3625D13E0062499B0008041B00A15772'
    || x.name?.trim().toLowerCase() === 'khs tape stop');
}
// The chain itself now lives in the device panel, so a repaint of that panel is the whole job.
function paintFx() { devSig = ''; paintDev(); }

// The chain menu: the device panel's "more" button, like the menu on a Live device title bar.
function selStrip() {
  const s = SM.data && SM.data.session; if (!s) return null;
  return SM.sel === 'master' ? { ...s.master, name: 'Main' } : s.returns.find(r => r.id === SM.sel) || s.tracks.find(t => t.id === SM.sel) || (s.groups || []).find(g => g.id === SM.sel) || null;
}
function selChain() {
  const st = selStrip(), f = FX.data;
  return f && st && st.effects ? f.chains.find(x => x.name === st.effects) || null : null;
}
function chainMenu(btn) {
  if (npJustClosed(btn)) return;
  const f = FX.data, c = selChain();
  showMenu([
    { label: 'New Chain', run: () => chainDialog(null) },
    { label: 'Rename', off: !c, run: () => c && chainDialog(c) },
    { label: 'Delete', off: !c, run: () => c && deleteChain(c) },
    { sep: true },
    { label: lsGet('etcher.chd') === 'open' ? 'Hide Chain Meters' : 'Show Chain Meters', run: chdToggle },
    { label: 'Reset Device Widths', off: !c || !Object.keys(DEVW).some(k => k.startsWith(c.name + '|')), run: () => c && devWReset(c.name) },
    { sep: true },
    { label: f && f.bypass ? 'Turn Devices On' : 'Turn All Devices Off', run: () => fxPost('/app/fx/bypass', {}, j => j.bypass ? 'All devices off. You hear plain sound.' : 'Devices back on.') },
    { label: f && f.muted ? 'Unmute' : 'Mute All Devices', run: () => fxPost('/app/fx/mute', {}, j => j.muted ? 'All devices muted.' : 'Unmuted.') },
    { sep: true },
    { label: 'Show in Explorer', run: () => api('/app/open', { what: 'effects' }).catch(e => toast(e.message, 'bad')) },
  ], btn);
}

function buildChain(box, c, used, heading = null) {
  box.innerHTML = '';
  box._rows = []; box._hdr = null; fitDirty = true;
  const uses = h('div', { class: 'chips' }, ...(used.length
    ? [h('span', { class: 'dim', text: 'Runs on' }), ...used.map(u => h('span', { class: 'chip ' + (u.enabled ? 'ok' : ''), text: u.route, 'data-tip': u.enabled ? 'This track is on' : 'This track is off' }))]
    : [h('span', { class: 'dim', text: 'No track uses this chain yet.' })]));
  const chMin = lsGet('etcher.chd') !== 'open';
  const chT = h('button', { class: 'icob chdt', type: 'button', 'aria-expanded': String(!chMin), 'aria-label': chMin ? 'Show the details' : 'Hide the details', 'data-tip': chMin ? 'Show the details' : 'Hide the details' }, icon('chev'));
  // Folded, the card is hidden outright: the dock bar already names the track, so a
  // one-line copy of that name only took height from the devices. The chain menu
  // (the dock's ... button) shows it again.
  chT.onclick = () => chdToggle();
  const inI = h('i'), outI = h('i'), lvnEl = h('small', { class: 'dim lvn' });
  const chd = h('div', { class: 'card chd' + (chMin ? ' min' : '') },
    h('div', { class: 'row wide' }, h('div', { class: 'lbl', 'data-tip': c.about || undefined }, h('b', { text: heading || c.name }), h('small', { text: c.about || 'No description.' })), chT),
    h('div', { class: 'sep' }),
    h('div', { class: 'uses' }, uses),
    h('div', { class: 'lv' },
      h('span', { class: 'dim', text: 'Going in' }), h('div', { class: 'meter', 'data-m': 'in' }, inI),
      h('span', { class: 'dim', text: 'Coming out' }), h('div', { class: 'meter', 'data-m': 'out' }, outI),
      lvnEl));
  box.append(chd);
  box._hdr = { inI, outI, lvn: lvnEl };
  const kinds = FX.data.kinds;
  const add = Select({ options: [...kinds.map(k => ({ value: k.id, label: k.name, group: { Voice: 'For your voice', Fun: 'Voice changers and sound toys', Tools: 'Tools' }[k.group] || k.group })), { value: '__rack', label: 'Rack', group: 'Tools' }], value: '', placeholder: 'Add a device', onChange: id => {
    add.set('');
    if (id === '__rack') { saveChains(cs => { cs.find(x => x.name === c.name).effects.push({ kind: 'group', on: true, label: 'Rack', effects: [] }); }, `Added a Rack to ${c.name}.`); return; }
    const k = kindOf(id); if (!k) return;
    saveChains(cs => { cs.find(x => x.name === c.name).effects.push({ kind: id, on: true, params: {} }); }, `Added ${k.name} to ${c.name}.`);
    FX.open.add(c.effects.length);
  } });
  add.classList.add('addfx');
  // The chain runs left to right as device boxes, like Live's device view.
  const list = h('div', { class: 'chain' });
  box.append(list);
  c.effects.forEach((e, i) => {
    const k = kindOf(e.kind);
    const out = h('div', { class: 'dev', 'data-chain': c.name, 'data-path': JSON.stringify([i]) });
    const up = h('button', { class: 'icob', 'aria-label': 'Move left', 'data-tip': 'Move left', html: '<svg class="i s" viewBox="0 0 24 24"><path d="m15 18-6-6 6-6"/></svg>' });
    const dn = h('button', { class: 'icob', 'aria-label': 'Move right', 'data-tip': 'Move right', html: '<svg class="i s" viewBox="0 0 24 24"><path d="m9 18 6-6-6-6"/></svg>' });
    const rm = h('button', { class: 'icob', 'aria-label': 'Remove', 'data-tip': 'Remove' }, icon('trash'));
    up.disabled = i === 0; dn.disabled = i === c.effects.length - 1;
    up.onclick = () => moveEffect(c, i, -1); dn.onclick = () => moveEffect(c, i, 1);
    rm.onclick = () => removeEffect(c, i);
    const win = isPlug(e) ? plugBtn(c.name, [i]) : null;
    const sub = e.kind === 'group' ? `Rack with ${(e.effects || []).length} device${(e.effects || []).length === 1 ? '' : 's'} inside` : e.kind === 'plugin' ? 'VST3 plug-in' : e.kind === 'vst2' ? 'VST2 plug-in' : k ? (e.label ? k.name : k.about) : 'Etcher does not know this device';
    const latEl = h('small', { class: 'lat' });
    const name = h('button', { class: 'nmb', type: 'button', 'aria-expanded': 'true' },
      h('span', { class: 'n num', text: String(i + 1) }),
      h('span', { class: 'tx' }, h('b', { text: effName(e) }), h('small', { text: sub }), latEl),
      icon('chev', 'i s cv'));
    const work = WORK[e.kind] ? h('div', { class: 'wk' }, h('small', { class: 'dim', text: WORK[e.kind] }), h('div', { class: 'meter' }, h('i'))) : h('div', { class: 'wk' });
    const workI = work.querySelector('.meter i');
    const s = h('button', { class: 'sw', role: 'switch', 'aria-label': `${effName(e)} on` });
    s.onclick = () => {
      const on = s.getAttribute('aria-checked') !== 'true';
      s.setAttribute('aria-checked', String(on)); s.setAttribute('aria-label', `${effName(e)} ${on ? 'on' : 'off'}`);
      s.disabled = true;
      fxPost('/app/fx/effect', { chain: c.name, number: i + 1, on }).then(() => { s.disabled = false; });
    };
    out.append(h('div', { class: 'fxe open', 'data-i': i }, name, work, h('div', { class: 'tools' }, ...(win ? [win] : []), ...(e.kind === 'group' ? [macroBtn(c.name, [i])] : []), up, dn, rm, foldBtn()), s));
    name.dataset.tip = isPlug(e)
      ? `${effName(e)}: ${sub}. Double-click to open its window, Shift and double-click to fold. Drag the title to move it.`
      : `${effName(e)}: ${sub}. Drag the title to move it along the chain.`;
    name.dataset.ctx = '';
    name.onclick = ev => {
      if (ev.detail !== 0) return;
      if (isPlug(e) && !ev.shiftKey) plOpen(c.name, [i]);
      else foldToggle(out);
    };
    // Rename and Back to Defaults live here now that the knob grid has no footer.
    name._ctx = () => miniCtx(c.name, [i]);
    // Drag a device by its title onto another to move it there, like Live's device view.
    name.draggable = true;
    name.addEventListener('dragstart', ev => { FX.dragDev = { chain: c.name, from: i }; ev.dataTransfer.setData('text/etcher-dev', String(i)); ev.dataTransfer.effectAllowed = 'move'; out.classList.add('lifted'); });
    name.addEventListener('dragend', () => { FX.dragDev = null; out.classList.remove('lifted'); $$('.dev.dropl, .dev.dropr, .dtail.dropt').forEach(x => x.classList.remove('dropl', 'dropr', 'dropt')); });
    const side = ev => { const r = out.getBoundingClientRect(); return ev.clientX < r.left + r.width / 2 ? 'dropl' : 'dropr'; };
    out.addEventListener('dragover', ev => {
      const d = FX.dragDev; if (!d || d.chain !== c.name || d.from === i) return;
      ev.preventDefault(); ev.dataTransfer.dropEffect = 'move';
      const s2 = side(ev); out.classList.toggle('dropl', s2 === 'dropl'); out.classList.toggle('dropr', s2 === 'dropr');
    });
    out.addEventListener('dragleave', ev => { if (!out.contains(ev.relatedTarget)) out.classList.remove('dropl', 'dropr'); });
    out.addEventListener('drop', ev => {
      const d = FX.dragDev; out.classList.remove('dropl', 'dropr');
      if (!d || d.chain !== c.name || d.from === i) return;
      ev.preventDefault(); FX.dragDev = null;
      let to = side(ev) === 'dropl' ? i : i + 1; if (d.from < to) to--;
      if (to !== d.from) dragEffect(c, d.from, to);
    });
    // Built-in devices show every setting as a knob grid, like Live's device view.
    const knobs = k ? knobBody(e, c.name, [i], k) : null;
    if (knobs) out.append(knobs);
    else if (isPlug(e)) {
      out.classList.add('plug');
      const body = plugBody(e, c.name, [i]);
      out._plugSync = body._sync;
      out.append(body);
    }
    else out.append(e.kind === 'group'
      ? h('div', { class: 'rkrow', 'data-rack': '' }, ...macroPanel(e, c.name, [i]), ...((e.effects || []).length ? e.effects.map((x, j) => miniDev(x, 1, c.name, [i, j])) : [h('span', { class: 'none', text: 'Nothing inside this rack yet.' })]))
      : h('div', { class: 'rk' }, h('small', { text: 'Etcher does not know this device, so sound passes through it untouched.' })));
    if (e.kind === 'group' && !k) out.classList.add('rack');
    out._refs = { sw: s, latEl, workI, syncs: knobs ? knobs._syncs : null };
    foldApply(out);
    devResize(out);
    out._minis = [...out.querySelectorAll('.mini')];
    box._rows.push(out);
    list.append(out);
  });
  const tail = h('div', { class: 'dtail' + (c.effects.length ? '' : ' only') }, h('span', { text: c.effects.length ? 'Add another device' : 'Chain empty. Add a device; it plays left to right.' }), add);
  // Dropping on the tail moves a device to the very end of the chain.
  tail.addEventListener('dragover', ev => {
    const d = FX.dragDev;
    if (!d || d.chain !== c.name || d.from === c.effects.length - 1) return;
    ev.preventDefault(); ev.dataTransfer.dropEffect = 'move'; tail.classList.add('dropt');
  });
  tail.addEventListener('dragleave', ev => { if (!tail.contains(ev.relatedTarget)) tail.classList.remove('dropt'); });
  tail.addEventListener('drop', ev => {
    const d = FX.dragDev; tail.classList.remove('dropt');
    if (!d || d.chain !== c.name) return;
    ev.preventDefault(); FX.dragDev = null;
    const to = c.effects.length - 1;
    if (to !== d.from) dragEffect(c, d.from, to);
  });
  list.append(tail);
}

// The chain card with its meters and the tracks that use the chain.
function chdToggle() {
  const min = lsGet('etcher.chd') === 'open';
  lsSet('etcher.chd', min ? 'min' : 'open');
  $$('#devBody .chd').forEach(chd => {
    chd.classList.toggle('min', min);
    const t = chd.querySelector('.chdt'); if (!t) return;
    t.setAttribute('aria-expanded', String(!min)); t.dataset.tip = min ? 'Show the details' : 'Hide the details'; t.setAttribute('aria-label', t.dataset.tip);
  });
  fitDirty = true; fitMinis();
}
// The small button that folds a device away, as well as a double-click on its title.
function foldBtn() {
  const b = h('button', { class: 'icob fdb', type: 'button', 'aria-label': 'Fold this device', 'data-tip': 'Fold or unfold' }, icon('chev'));
  b.onclick = ev => { ev.stopPropagation(); foldToggle(b.closest('.dev, .mini')); };
  return b;
}
// Folded devices, by chain and place in it, kept between sessions. The key moved
// to .fold2 on 18 Dec so devices folded under the old pill look all open again.
const FOLD = new Set((() => { try { return JSON.parse(lsGet('etcher.fold2') || '[]'); } catch (e) { return []; } })());
const foldKey = el => el.dataset.chain + '|' + el.dataset.path;
function foldApply(el) {
  const folded = FOLD.has(foldKey(el));
  el.classList.toggle('fold', folded);
  const nm = el.querySelector(':scope > .fxe .nmb');
  if (nm) nm.setAttribute('aria-expanded', String(!folded));
  const fb = el.querySelector(':scope > .fxe .fdb, :scope > .mh .fdb');
  if (fb) fb.setAttribute('aria-label', folded ? 'Unfold this device' : 'Fold this device');
}
// Device and rack widths, dragged by the right edge like Live, kept between sessions.
const DEVW = (() => { try { return JSON.parse(lsGet('etcher.devw') || '{}'); } catch (e) { return {}; } })();
// Leave space for the title controls, even at the narrowest setting.
const devWMin = el => el.classList.contains('mini') ? 140 : 210;
const devWMax = () => Math.max(1600, Math.round((window.innerWidth || 1600) - 40));
const devWClamp = (el, w) => Math.round(clamp(w, devWMin(el), devWMax()));
function devWApply(el) {
  const w = DEVW[foldKey(el)];
  if (el.classList.contains('fold') || !w) { el.style.width = ''; el.classList.remove('sized'); return; }
  el.style.width = devWClamp(el, w) + 'px'; el.classList.add('sized');
}
// Every dragged width on one chain back to its natural size.
function devWReset(chain) {
  Object.keys(DEVW).forEach(k => { if (k.startsWith(chain + '|')) delete DEVW[k]; });
  lsSet('etcher.devw', JSON.stringify(DEVW));
  $$('#devBody .dev, #devBody .mini').forEach(el => { if (el.dataset.chain === chain) devWApply(el); });
  fitDirty = true; fitMinis();
}
// Fold, width and the picked device are keyed by chain and path, so every reorder
// must move them with their device or they land on whatever took its place.
function remapPathState(chain, mapPath) {
  const pref = chain + '|';
  const mapKey = k => {
    if (!k.startsWith(pref)) return k;
    let p; try { p = JSON.parse(k.slice(pref.length)); } catch (e) { return k; }
    const n = mapPath(p);
    return n ? pref + JSON.stringify(n) : null;
  };
  const fold = new Set(); FOLD.forEach(k => { const n = mapKey(k); if (n) fold.add(n); });
  FOLD.clear(); fold.forEach(k => FOLD.add(k));
  lsSet('etcher.fold2', JSON.stringify([...FOLD]));
  const widths = {};
  Object.keys(DEVW).forEach(k => { const n = mapKey(k); if (n) widths[n] = DEVW[k]; });
  Object.keys(DEVW).forEach(k => delete DEVW[k]); Object.assign(DEVW, widths);
  lsSet('etcher.devw', JSON.stringify(DEVW));
  try {
    if (typeof DSEL !== 'undefined' && DSEL && DSEL.chain === chain) {
      const n = mapKey(chain + '|' + DSEL.path);
      if (n) DSEL.path = n.slice(pref.length); else DSEL = null;
    }
  } catch (e) { /* the pick is not declared yet while scripts are loading */ }
}
const pathHasPref = (p, pref) => pref.every((v, k) => p[k] === v);
function remapTopState(chain, fn) { remapPathState(chain, p => { const n = fn(p[0]); return n == null ? null : [n, ...p.slice(1)]; }); }
function remapLevelState(chain, parent, fn) {
  remapPathState(chain, p => {
    if (p.length <= parent.length || !pathHasPref(p, parent)) return p;
    const n = fn(p[parent.length]);
    return n == null ? null : [...p.slice(0, parent.length), n, ...p.slice(parent.length + 1)];
  });
}
function renamePathState(from, to) {
  if (!from || !to || from === to) return;
  const mv = k => k.startsWith(from + '|') ? to + k.slice(from.length) : k;
  const fold = new Set([...FOLD].map(mv)); FOLD.clear(); fold.forEach(k => FOLD.add(k));
  lsSet('etcher.fold2', JSON.stringify([...FOLD]));
  const widths = {};
  Object.keys(DEVW).forEach(k => { widths[mv(k)] = DEVW[k]; });
  Object.keys(DEVW).forEach(k => delete DEVW[k]); Object.assign(DEVW, widths);
  lsSet('etcher.devw', JSON.stringify(DEVW));
  try { if (typeof DSEL !== 'undefined' && DSEL && DSEL.chain === from) DSEL.chain = to; } catch (e) { /* not declared yet */ }
}
function devResize(el) {
  const g = h('i', { class: 'drz', role: 'separator', 'aria-orientation': 'vertical', 'aria-label': 'Resize this device', 'aria-valuemin': String(devWMin(el)), 'aria-valuemax': String(devWMax()), 'aria-valuenow': String(devWMin(el)), tabindex: '0', 'data-tip': 'Drag to resize. Double-click resets. Arrow keys nudge, Shift for bigger steps.' });
  const now = () => String(Math.round(el.getBoundingClientRect().width));
  const set = (w, save) => {
    w = devWClamp(el, w);
    el.classList.add('sized'); el.style.width = w + 'px';
    g.setAttribute('aria-valuemax', String(devWMax())); g.setAttribute('aria-valuenow', String(w));
    if (save) { DEVW[foldKey(el)] = w; lsSet('etcher.devw', JSON.stringify(DEVW)); }
  };
  g.addEventListener('pointerdown', e => {
    if (e.button !== 0 || el.classList.contains('fold')) return;
    e.preventDefault(); e.stopPropagation(); try { g.setPointerCapture(e.pointerId); } catch (_) { /* synthetic or already released */ }
    const x0 = e.clientX, w0 = el.getBoundingClientRect().width;
    let moved = false;
    document.body.classList.add('rs-x');
    drag(g, ev => {
      if (ev.pointerId !== e.pointerId || (!moved && ev.clientX === x0)) return;
      moved = true;
      set(w0 + ev.clientX - x0);
    }, () => {
      document.body.classList.remove('rs-x');
      if (!moved) return;
      set(el.getBoundingClientRect().width, true);
      fitDirty = true; fitMinis();
    });
  });
  const reset = () => { delete DEVW[foldKey(el)]; lsSet('etcher.devw', JSON.stringify(DEVW)); devWApply(el); g.setAttribute('aria-valuenow', now()); fitDirty = true; fitMinis(); };
  g.addEventListener('dblclick', e => { e.stopPropagation(); e.preventDefault(); reset(); });
  g.addEventListener('keydown', e => {
    if (el.classList.contains('fold')) return;
    const d = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
    if (d) { e.preventDefault(); e.stopPropagation(); set(el.getBoundingClientRect().width + d * (e.shiftKey ? 96 : 16), true); fitDirty = true; fitMinis(); }
    else if (e.key === 'Home' || e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); reset(); }
  });
  el.append(g);
  devWApply(el);
  requestAnimationFrame(() => g.setAttribute('aria-valuenow', now()));
}
function foldToggle(el) {
  const k = foldKey(el);
  if (FOLD.has(k)) FOLD.delete(k); else FOLD.add(k);
  lsSet('etcher.fold2', JSON.stringify([...FOLD]));
  foldApply(el);
  devWApply(el);
  fitDirty = true; fitMinis();
}
$('#devBody').addEventListener('dblclick', e => {
  const head = e.target.closest('.dev>.fxe, .mini>.mh');
  if (!head || head.parentElement.classList.contains('macs') || e.target.closest('.sw, .mpw, .tools, .icob, input, .meter')) return;
  e.preventDefault();
  const el = head.parentElement;
  // A plug-in opens its own window on a double-click, folded or not, the quickest way
  // in. Shift and double-click still folds it; the arrow button folds it too.
  if (el.classList.contains('plug') && !e.shiftKey && el.dataset.chain) {
    let p; try { p = JSON.parse(el.dataset.path); } catch (_) { p = null; }
    if (p) { plOpen(el.dataset.chain, p); return; }
  }
  foldToggle(el);
});

// The wrench that opens a plug-in's own window. It stays on the folded strip too.
function plugBtn(chain, path) {
  const b = h('button', { class: 'icob plg', type: 'button', 'aria-label': 'Open the plug-in window', 'data-tip': 'Open the plug-in window (or double-click the name)' }, icon('wrench'));
  b.onclick = ev => { ev.stopPropagation(); plOpen(chain, path); };
  b.ondblclick = ev => ev.stopPropagation();
  return b;
}
function miniDev(x, depth, chain, path) {
  const k = kindOf(x.kind), off = x.on === false, isRack = x.kind === 'group', plug = isPlug(x);
  const box = h('div', { class: 'mini' + (off ? ' off' : '') + (isRack ? ' rack' : '') + (plug ? ' plug' : ''), 'data-chain': chain, 'data-path': JSON.stringify(path) });
  box._path = path; box._miniSyncs = [];
  // Every device and rack inside a rack switches on and off from its dot, like Live's.
  const pw = h('button', { class: 'mpw', type: 'button', role: 'switch', 'aria-checked': String(!off), 'aria-label': `${effName(x)} ${off ? 'off' : 'on'}`, 'data-tip': off ? `${effName(x)} is off. Click to switch it on.` : `${effName(x)} is on. Click to switch it off.` });
  pw.onclick = ev => {
    ev.stopPropagation();
    const on = pw.getAttribute('aria-checked') !== 'true';
    pw.setAttribute('aria-checked', String(on)); pw.setAttribute('aria-label', `${effName(x)} ${on ? 'on' : 'off'}`);
    pw.dataset.tip = on ? `${effName(x)} is on. Click to switch it off.` : `${effName(x)} is off. Click to switch it on.`;
    pw.disabled = true;
    fxPost('/app/fx/effect', { chain, path, on }).then(() => { pw.disabled = false; });
  };
  box._miniSyncs.push(e2 => {
    const off2 = e2.on === false;
    if (box.classList.contains('off') !== off2) box.classList.toggle('off', off2);
    if (pw.getAttribute('aria-checked') !== String(!off2)) {
      pw.setAttribute('aria-checked', String(!off2));
      pw.setAttribute('aria-label', `${effName(e2)} ${off2 ? 'off' : 'on'}`);
      pw.dataset.tip = off2 ? `${effName(e2)} is off. Click to switch it on.` : `${effName(e2)} is on. Click to switch it off.`;
    }
  });
  const lookP = k && k.params.find(p => p.id === 'lookahead');
  const lookMs = lookP ? valOf(x, lookP) : 0;
  const mh = h('div', { class: 'mh' },
    pw,
    h('b', { text: effName(x), 'data-tip': plug ? `${effName(x)}: double-click to open its window, Shift and double-click to fold.` : effName(x) }),
    ...(lookMs > 0 && !off ? [h('small', { class: 'lat', text: `${lookMs.toFixed(1)} ms` })] : []),
    ...(plug ? [plugBtn(chain, path)] : []), ...(isRack ? [macroBtn(chain, path)] : []), foldBtn());
  mh.dataset.ctx = '';
  mh._ctx = () => miniCtx(chain, path);
  box.append(mh);
  foldApply(box);
  devResize(box);
  if (plug) {
    const body = plugBody(x, chain, path);
    box._plugSync = body._sync;
    box.append(body);
    return box;
  }
  if (isRack) {
    const kids = x.effects || [];
    box.append(h('div', { class: 'rkrow' }, ...macroPanel(x, chain, path), ...(kids.length ? kids.map((y, j) => miniDev(y, depth + 1, chain, [...path, j])) : [h('span', { class: 'none', text: 'Nothing inside yet.' })])));
    return box;
  }
  let body;
  if (k) { body = knobBody(x, chain, path, k); box._miniSyncs.push(...body._syncs); }
  else body = h('div', { class: 'mb' }, h('small', { text: 'Etcher does not know this device, so it passes sound through untouched.' }));
  if (!body.querySelector('.mp')) box.classList.add('note');
  box.append(body);
  return box;
}
// Every setting of a built-in device as a knob, switch or pick cell, in a grid
// that flows into more columns when the panel is short.
function knobBody(x, chain, path, k) {
  const body = h('div', { class: 'mb' });
  body._syncs = [];
  k.params.forEach(pm => { const mp = miniParam(x, pm, chain, path); if (mp._sync) body._syncs.push(mp._sync); body.append(mp); });
  if (x.kind === 'tube-compressor' || x.kind === 'gate') { const scr = scRow(x, chain, path, true); if (scr._scSync) body._syncs.push(scr._scSync); body.append(scr); }
  if (!k.params.length) body.append(h('small', { text: k.about }));
  return body;
}
function tapePlaying(params) {
  // An untouched Tape Stop starts playing. Older sets can store "play".
  const value = params?.Play ?? Object.entries(params || {}).find(([key]) => key.toLowerCase() === 'play')?.[1];
  return Number(value ?? 1) >= .5;
}
// The plug-in window is available here and on the folded device's wrench.
function plugBody(x, chain, path) {
  const open = h('button', { class: 'btn sm pgo', type: 'button', 'aria-label': `Open the ${effName(x)} window`, 'data-tip': 'Open the plug-in window to change its settings' }, icon('wrench'), h('span', { text: 'Open window' }));
  open.onclick = ev => { ev.stopPropagation(); plOpen(chain, path); };
  const body = h('div', { class: 'pgb' }, h('small', { class: 'pgf', text: x.kind === 'vst2' ? 'VST2' : 'VST3' }));
  if (!isTapeStop(x)) {
    body.append(open);
    return body;
  }
  const play = h('button', { class: 'btn sm pgo', type: 'button', 'aria-pressed': 'false' }, icon('play'), 'Play');
  const powerText = h('span');
  const power = h('button', { class: 'btn sm pgo', type: 'button' }, powerText);
  const status = h('small', { class: 'pgstatus', role: 'status' });
  body.append(h('div', { class: 'pgtools' }, power, play), open, status);
  let pending = false;
  let error = '';
  let device = x;
  let rackOff = false;
  let running = false;
  const sync = () => {
    const on = device.on !== false;
    const reason = !on ? 'Tape Stop is bypassed.'
      : rackOff ? 'Turn on the enclosing rack.'
      : FX.data?.bypass ? 'Turn all devices on.'
      : !running ? 'Turn on the mixer to use Play.'
      : FX.data?.used && !FX.data.used[chain]?.length ? 'Choose this chain on a track.'
      : FX.data?.used && !FX.data.used[chain].some(route => route.enabled) ? 'Turn on a track using this chain.'
      : '';
    const message = error || (pending ? 'Saving…' : reason);
    const powerLabel = on ? 'Bypass' : 'Enable';
    if (powerText.textContent !== powerLabel) powerText.textContent = powerLabel;
    power.disabled = pending;
    play.disabled = pending || !!reason;
    const pressed = String(tapePlaying(device.params));
    if (play.getAttribute('aria-pressed') !== pressed) play.setAttribute('aria-pressed', pressed);
    if (status.textContent !== message) status.textContent = message;
    status.hidden = !message;
    status.classList.toggle('error', !!error);
  };
  const change = async values => {
    pending = true;
    error = '';
    sync();
    await fxPost('/app/fx/effect', { chain, path, step_id: device.id, ...values }, null, message => { error = message; });
    pending = false;
    sync();
  };
  power.onclick = ev => { ev.stopPropagation(); change({ on: device.on === false }); };
  play.onclick = ev => { ev.stopPropagation(); change({ params: { Play: 'toggle' } }); };
  body._sync = (saved, insideOff, mixerOn) => {
    device = saved;
    rackOff = insideOff;
    running = mixerOn;
    sync();
  };
  sync();
  return body;
}
// One setting of a device inside a rack. Drag across it or scroll on it to
// change it, double-click to go back to the default, click the number to type
// one. Switches and pick lists change with a click.
// Keep one waiting value per knob while the mixer is busy. A rack edit or
// file command ends the group, so later moves never jump ahead of it.
const queuedParams = new Map();
function writeParameter(body, macro) {
  const key = JSON.stringify([body.chain, body.step_id || body.path, Object.keys(body.params || {})]);
  const waiting = queuedParams.get(key);
  if (waiting) { Object.assign(waiting, body); return; }
  queuedParams.set(key, body);
  queueFx(async () => {
    if (queuedParams.get(key) === body) queuedParams.delete(key);
    const n = ++fxSent;
    const j = await api('/app/fx/effect', body);
    fxTake(j, n);
    if (macro) syncMinis(body.chain);
    return j;
  });
}
const sendPathParam = throttleBy((chain, path, id, value, step) => JSON.stringify([chain, step || path, id]), (chain, path, id, value, step) => {
  writeParameter({ chain, path, step_id: step, params: { [id]: value } }, /^macro\d$/.test(id));
}, 90);
// A compressor/gate sidechain pick rides beside the params, through the same route.
const sendScPath = throttleBy((chain, path, src, post, step) => JSON.stringify([chain, step || path]), (chain, path, sc_src, sc_post, step) => {
  writeParameter({ chain, path, step_id: step, sc_src, sc_post });
}, 90);
const SC_HELP = 'Pick your voice; the game ducks under it. Post-fader = after fader. Before effects = at the door.';
function scStrips() {
  const s = SM.data && SM.data.session;
  const opts = [{ value: '', label: 'None' }];
  if (s) {
    (s.tracks || []).forEach(t => opts.push({ value: t.id, label: t.name || t.id, group: 'Tracks' }));
    (s.returns || []).forEach(r => opts.push({ value: r.id, label: r.name || r.id, group: 'Returns' }));
  }
  opts.push({ value: 'master', label: 'Main' });
  return opts;
}
function scStripName(id) {
  if (!id) return 'Itself';
  if (id === 'master') return 'Main';
  const s = SM.data && SM.data.session;
  const st = s && [...(s.tracks || []), ...(s.returns || [])].find(x => x.id === id);
  if (st) return st.name || st.id;
  // A group strip exists but the engine cannot tap it yet, so say that instead of claiming it is gone.
  return s && (s.groups || []).some(x => x.id === id) ? 'Group — not wired yet' : 'No longer there';
}
// "Listens to" row for the Tube compressor and Noise gate: pick a strip and
// whether to hear it after its fader or before its effects. A picked strip
// that has been deleted shows as no longer there and behaves as None (the
// effect listens to itself).
function scRow(e, chain, path, mini) {
  let src = e.sc_src || '', post = e.sc_post !== false;
  const stepId = effAt(chain, path)?.id;
  const save = () => sendScPath(chain, path, src, post, stepId);
  const opts = scStrips();
  if (src && !opts.some(o => o.value === src)) opts.splice(1, 0, { value: src, label: scStripName(src) });
  const sel = Select({ options: opts, value: src, onChange: v => { src = v; paint(); save(); } });
  if (mini) sel.setAttribute('style', 'width:104px;height:24px;font-size:11px;padding:0 6px');
  else sel.setAttribute('style', 'flex:1 1 150px;min-width:0');
  const segBox = h('div', { class: 'seg scseg', 'aria-label': 'Sidechain tap point' },
    h('button', { type: 'button', 'data-v': 'post', text: mini ? 'Post' : 'Post-fader' }),
    h('button', { type: 'button', 'data-v': 'pre', text: mini ? 'Pre' : 'Before effects' }));
  const val = h('span', { class: 'val num', style: 'cursor:default' });
  function paint() {
    seg(segBox, post ? 'post' : 'pre', v => { post = v === 'post'; paint(); save(); });
    $$('button', segBox).forEach(b => b.disabled = !src);
    const nm = scStripName(src);
    if (val.textContent !== nm) val.textContent = nm;
  }
  paint();
  let row;
  if (mini) {
    // Two ordinary mini rows, so the rack fit counts them like any setting.
    row = document.createDocumentFragment();
    row.append(h('div', { class: 'mp scmrow', 'data-tip': SC_HELP }, h('span', { text: 'Listens to', 'data-tip': SC_HELP }), sel), h('div', { class: 'mp scmrow', 'data-tip': SC_HELP }, h('span', { text: 'Tap point', 'data-tip': SC_HELP }), segBox));
  } else {
    row = h('div', { class: 'prm sc scrow' }, h('div', { class: 'lbl' }, h('b', { text: 'Listens to' }), h('small', { text: SC_HELP })), h('div', { class: 'ctl' }, sel, segBox), val);
  }
  // Keep the row in step when the saved pick changes elsewhere (undo, a reload).
  row._scSync = e2 => {
    src = e2.sc_src || ''; post = e2.sc_post !== false;
    const o2 = scStrips();
    if (src && !o2.some(o => o.value === src)) o2.splice(1, 0, { value: src, label: scStripName(src) });
    const key = o2.map(o => o.value).join('|') + '|' + src;
    if (row._scKey !== key) { row._scKey = key; sel.setOptions(o2); }
    if (sel.get() !== src) sel.set(src);
    paint();
  };
  if (row.firstChild) row.firstChild._scSync = row._scSync;
  return row;
}
var MINI = { busy: 0 };
const KNOB_ARC = 'M9.39 30.61A15 15 0 1 1 30.61 30.61';
const KNOB_SVG = `<svg viewBox="0 0 40 40" aria-hidden="true"><path class="kt" d="${KNOB_ARC}" pathLength="100"/><path class="kv" d="${KNOB_ARC}" pathLength="100"/><line class="kp" x1="20" y1="20" x2="20" y2="8"/></svg>`;
var fitDirty = true;
function miniParam(x, pm, chain, path) {
  const drv = pm.macro == null ? macroOver(chain, path, pm.id) : null;
  const now = e => { const d = drv && macroOver(chain, path, pm.id); return d ? macroSets(d, pm) : valOf(e, pm); };
  let v = now(x);
  const num = h('em', { class: 'num', text: fmtVal(pm, v) });
  const isKnob = pm.kind !== 'switch' && pm.kind !== 'pick' && pm.max > pm.min;
  const row = h('div', { class: 'mp ' + (isKnob ? 'kn' : pm.kind === 'switch' ? 'tg' : 'pk'), tabindex: '0', role: pm.kind === 'switch' ? 'switch' : 'slider', 'aria-label': pm.label }, h('span', { text: pm.label }));
  // The knob: a 270 degree track, the value arc and a pointer. A setting that runs
  // either side of zero (gain, pan) fills from zero, like Live.
  const knob = isKnob ? h('i', { html: KNOB_SVG }) : null;
  const bar = knob && knob.querySelector('.kv'), ptr = knob && knob.querySelector('.kp');
  if (knob) row.append(knob);
  row.append(num);
  const frac = t => clamp(isLog(pm) ? toPos(pm, t) / 1000 : (t - pm.min) / (pm.max - pm.min));
  const f0 = isKnob && !isLog(pm) && pm.min < 0 && pm.max > 0 ? frac(0) : 0;
  const snap = t => { if (isLog(pm)) return t; const s = pm.step || 0; return s ? Math.round((t - pm.min) / s) * s + pm.min : t; };
  const show = () => {
    num.textContent = fmtVal(pm, v);
    if (bar) {
      const f = frac(v), a = Math.min(f, f0) * 100, b = Math.max(f, f0) * 100;
      bar.style.strokeDasharray = `0 ${a.toFixed(2)} ${(b - a).toFixed(2)} 200`;
      ptr.style.transform = `rotate(${(-135 + f * 270).toFixed(1)}deg)`;
    }
    if (pm.kind === 'switch') row.setAttribute('aria-checked', String(v >= .5));
    else {
      row.setAttribute('aria-valuetext', fmtVal(pm, v));
      if (pm.kind === 'pick') { row.setAttribute('aria-valuemin', '0'); row.setAttribute('aria-valuemax', String((pm.choices || []).length - 1)); row.setAttribute('aria-valuenow', String(Math.round(v))); }
      else if (bar) { row.setAttribute('aria-valuemin', String(pm.min)); row.setAttribute('aria-valuemax', String(pm.max)); row.setAttribute('aria-valuenow', String(v)); }
    }
  };
  const stepId = effAt(chain, path)?.id;
  const set = t => { v = pm.kind === 'pick' || pm.kind === 'switch' ? t : clamp(+snap(t).toFixed(4), pm.min, pm.max); show(); sendPathParam(chain, path, pm.id, pm.macro != null ? v / 100 : v, stepId); };
  const fromFrac = f => isLog(pm) ? fromPos(pm, clamp(f) * 1000) : pm.min + clamp(f) * (pm.max - pm.min);
  row.dataset.tip = pm.kind === 'switch' ? `${pm.label}: click to switch` : pm.kind === 'pick' ? `${pm.label}: click for the next choice` : `${pm.label}: drag up or down (Shift for fine) or scroll to change, double-click for the default, click the number to type`;
  if (pm.help) row.dataset.tip += ' ' + pm.help;
  show();
  if (pm.macro == null && path.length > 1) { row.dataset.ctx = ''; row._ctx = () => paramCtx(chain, path, pm); }
  row._sync = e2 => { if (row._drag || row._ed) return; const nv = now(e2); if (nv !== v) { v = nv; show(); } };
  if (drv) {
    row.classList.add('driven'); row.setAttribute('aria-disabled', 'true');
    row.dataset.tip = `${pm.label}: moved by ${macroName(drv.m, drv.i)}. Right-click to take it off.`;
    return row;
  }
  if (pm.kind === 'switch') { row.onclick = () => set(v >= .5 ? 0 : 1); row.onkeydown = ev => { if (ev.key === 'Enter' || ev.key === ' ') { ev.preventDefault(); row.onclick(); } }; return row; }
  if (pm.kind === 'pick') {
    const n = (pm.choices || []).length || 1;
    row.onclick = () => set((Math.round(v) + 1) % n);
    row.onkeydown = ev => { if (ev.key === 'Enter' || ev.key === ' ' || ev.key === 'ArrowRight' || ev.key === 'ArrowUp') { ev.preventDefault(); row.onclick(); } else if (ev.key === 'ArrowLeft' || ev.key === 'ArrowDown') { ev.preventDefault(); set((Math.round(v) + n - 1) % n); } };
    return row;
  }
  if (!bar) return row;
  const nudge = (dir, fine) => set(fromFrac(frac(v) + dir * (fine ? .002 : .01)));
  row.onpointerdown = ev => {
    if (ev.button !== 0 || ev.target === num) return;
    ev.preventDefault(); row.focus();
    // Up or right turns it up; 200px of travel covers the whole range, Shift is five times finer.
    const x0 = ev.clientX, y0 = ev.clientY, fs = frac(v);
    MINI.busy++; row._drag = true; row.classList.add('drag'); try { row.setPointerCapture(ev.pointerId); } catch (_) { /* synthetic or already released */ }
    row.onpointermove = e => set(fromFrac(fs + ((e.clientX - x0) - (e.clientY - y0)) / 200 * (e.shiftKey ? .2 : 1)));
    row.onpointerup = row.onpointercancel = row.onlostpointercapture = () => { row.onpointermove = row.onpointerup = row.onpointercancel = row.onlostpointercapture = null; row._drag = false; row.classList.remove('drag'); MINI.busy = Math.max(0, MINI.busy - 1); };
  };
  row.onwheel = ev => { ev.preventDefault(); nudge(ev.deltaY < 0 ? 1 : -1, ev.shiftKey); };
  row.ondblclick = ev => { if (ev.target !== num) set(pm.def); };
  row.onkeydown = ev => {
    const d = { ArrowRight: 1, ArrowUp: 1, ArrowLeft: -1, ArrowDown: -1 }[ev.key];
    if (d) { ev.preventDefault(); nudge(d, ev.shiftKey); } else if (ev.key === 'Enter') { ev.preventDefault(); num.click(); }
  };
  num.onclick = ev => {
    ev.stopPropagation();
    const inp = h('input', { class: 'in mpin num', value: String(+v.toFixed(3)), 'aria-label': `${pm.label} value` });
    MINI.busy++; row._ed = inp;
    const done = ok => { if (!inp.isConnected) return; row._ed = null; MINI.busy = Math.max(0, MINI.busy - 1); if (ok) { const t = parseTyped(inp.value, pm); if (t == null) toast('Enter a number, like 1.5 or 2 kHz.', 'bad'); else set(t); } inp.replaceWith(num); };
    inp.onkeydown = e => { e.stopPropagation(); if (e.key === 'Enter') done(true); else if (e.key === 'Escape') done(false); };
    inp.onblur = () => done(true);
    inp.onpointerdown = e => e.stopPropagation();
    num.replaceWith(inp); inp.focus(); inp.select();
  };
  return row;
}
/* ---- macro knobs: one knob on a rack that moves settings of the devices inside it ---- */
const MAX_MACROS = 8;
const macroName = (m, i) => m.name || `Macro ${i + 1}`;
// Buttons that act once, and the Looper's transport, are pressed and not held.
const macroCanHold = (kind, id) => !(id === 'clear' || id === 'undo' || (kind === 'looper' && ['capture', 'overdub', 'play'].includes(id)));
// The macro that moves one setting. The outermost rack wins, then the later macro, as in the engine.
function macroOver(chain, path, id) {
  const x = effAt(chain, path); if (!x || !x.id) return null;
  for (let d = 1; d < path.length; d++) {
    const at = path.slice(0, d), ms = (effAt(chain, at) || {}).macros || [];
    for (let i = ms.length - 1; i >= 0; i--) {
      const map = (ms[i].maps || []).filter(m => m.step === x.id && m.param === id).pop();
      if (map) return { path: at, i, m: ms[i], map };
    }
  }
  return null;
}
function macroSets(d, pm) {
  const v = clamp(d.map.min + (d.map.max - d.map.min) * (d.m.value || 0), pm.min, pm.max);
  return pm.kind === 'switch' ? +(v >= .5) : pm.kind === 'pick' ? Math.round(v) : v;
}
// The knob position that leaves a setting where it is now.
const macroStart = (map, v) => map.max === map.min ? 0 : clamp((v - map.min) / (map.max - map.min));
// Settings a macro moves follow it while it is still being dragged; the full repaint waits for the drag to end.
function syncMinis(chain) {
  $$('#devBody .mini').forEach(b => {
    const dev = b._path && b.closest('.dev');
    const x = dev && dev.dataset.chain === chain && effAt(chain, b._path);
    if (x) b._miniSyncs.forEach(fn => fn(x));
  });
}
function macroBtn(chain, path) {
  const b = h('button', { class: 'icob', type: 'button', 'aria-label': 'Add a macro knob', 'data-tip': 'Add a macro knob' }, icon('plus'));
  b.onclick = ev => { ev.stopPropagation(); askMacro(chain, path, -1); };
  return b;
}
function macroPanel(x, chain, path) {
  const ms = x.macros || [];
  if (!ms.length) return [];
  const box = h('div', { class: 'mini macs', role: 'group', 'aria-label': `Macros of ${effName(x)}` }, h('div', { class: 'mh' }, h('b', { text: 'Macros' })));
  box._path = path; box._miniSyncs = [];
  const body = h('div', { class: 'mb' });
  ms.forEach((m, i) => {
    const row = miniParam(x, { id: `macro${i + 1}`, macro: i, label: macroName(m, i), kind: 'number', unit: '%', min: 0, max: 100, step: .1, def: 0 }, chain, path);
    const n = (m.maps || []).length;
    row.dataset.tip = `${macroName(m, i)}: moves ${n} setting${n === 1 ? '' : 's'}. Drag or scroll to turn it, right-click to edit it.`;
    row.dataset.ctx = '';
    row._ctx = () => [{ label: 'Edit macro', run: () => askMacro(chain, path, i) }, { sep: true }, { label: `Remove ${macroName(m, i)}`, run: () => saveAtPath(chain, path, (l, j) => { l[j].macros.splice(i, 1); }, `Removed ${macroName(m, i)}.`) }];
    box._miniSyncs.push(row._sync);
    body.append(row);
  });
  box.append(body);
  return [box];
}
// Right-click on a setting inside a rack: hand it to one of the rack's macros, or take it back.
function paramCtx(chain, path, pm) {
  const x = effAt(chain, path); if (!x || !x.id || !macroCanHold(x.kind, pm.id)) return [];
  const d = macroOver(chain, path, pm.id);
  if (d) return [{ label: `Take off ${macroName(d.m, d.i)}`, run: () => saveAtPath(chain, d.path, (l, j) => { const m = l[j].macros[d.i]; m.maps = m.maps.filter(q => q.step !== x.id || q.param !== pm.id); }) }];
  const at = path.slice(0, -1), ms = (effAt(chain, at) || {}).macros || [];
  const map = { step: x.id, param: pm.id, min: pm.min, max: pm.max };
  const items = ms.map((m, i) => ({ label: `Move with ${macroName(m, i)}`, run: () => saveAtPath(chain, at, (l, j) => { const t = l[j].macros[i]; (t.maps = t.maps || []).push(map); }) }));
  if (ms.length < MAX_MACROS) items.push({ label: 'Move with a new macro', run: () => saveAtPath(chain, at, (l, j) => { (l[j].macros = l[j].macros || []).push({ name: pm.label.slice(0, 40), value: macroStart(map, valOf(x, pm)), maps: [map] }); }) });
  return items;
}
// The settings a rack's macro can move: those of Etcher's own devices anywhere inside it.
function macroTargets(rack) {
  const out = [], seen = {};
  const walk = es => (es || []).forEach(e => {
    if (e.kind === 'group') return walk(e.effects);
    const k = kindOf(e.kind); if (!k || !e.id) return;
    const nm = effName(e), n = seen[nm] = (seen[nm] || 0) + 1;
    k.params.filter(p => macroCanHold(e.kind, p.id)).forEach(pm => out.push({ e, pm, dev: n > 1 ? `${nm} ${n}` : nm, key: `${e.id}|${pm.id}` }));
  });
  walk(rack.effects);
  return out;
}
function askMacro(chain, path, at) {
  const x = effAt(chain, path); if (!x) return;
  const ms = x.macros || [], isNew = at < 0;
  if (isNew && ms.length >= MAX_MACROS) { toast(`A rack holds up to ${MAX_MACROS} macros.`, 'info'); return; }
  const was = isNew ? { value: 0, maps: [] } : ms[at]; if (!was) return;
  const all = macroTargets(x), maps = (was.maps || []).map(m => ({ ...m }));
  const name = h('input', { class: 'in', value: was.name || '', maxlength: 40, placeholder: macroName({}, isNew ? ms.length : at), 'aria-label': 'Macro name' });
  const list = h('div', { class: 'macmaps' });
  const end = (map, key, t) => {
    const { pm } = t, label = `${t.dev} ${pm.label}, knob at ${key === 'min' ? 0 : 100}%`;
    if (pm.kind !== 'number') {
      const opts = pm.kind === 'switch' ? ['Off', 'On'] : pm.choices || [];
      const s = Select({ options: opts.map((c, i) => ({ value: i, label: c })), value: Math.round(map[key]), onChange: v => { map[key] = v; } });
      s.setAttribute('aria-label', label);
      return s;
    }
    const shown = () => fmtVal(pm, map[key]).replace(/ semitones?$/, ' st'); // the long word doesn't fit the field
    const inp = h('input', { class: 'in num', value: shown(), 'aria-label': label });
    inp.onchange = () => { const v = parseTyped(inp.value, pm); if (v == null) toast('Enter a number, like 1.5 or 2 kHz.', 'bad'); else map[key] = clamp(v, pm.min, pm.max); inp.value = shown(); };
    return inp;
  };
  const draw = () => {
    const rows = maps.map(map => ({ map, t: all.find(t => t.key === `${map.step}|${map.param}`) })).filter(r => r.t);
    const pick = Select({ options: all.filter(t => !rows.some(r => r.t === t)).map(t => ({ value: t.key, label: t.pm.label, group: t.dev })), value: '', search: true, placeholder: all.length ? 'Add a setting' : 'No settings in this rack', onChange: key => {
      const t = all.find(t => t.key === key); if (!t) return;
      maps.push({ step: t.e.id, param: t.pm.id, min: t.pm.min, max: t.pm.max }); draw();
    } });
    pick.disabled = !all.length;
    list.replaceChildren(
      ...(rows.length ? [h('div', { class: 'macmap muted' }, h('span', { text: 'Setting' }), h('span', { text: 'At 0%' }), h('span', { text: 'At 100%' }), h('span'))] : []),
      ...rows.map(({ map, t }) => {
        const rm = h('button', { class: 'icob', type: 'button', 'aria-label': `Remove ${t.dev} ${t.pm.label}`, 'data-tip': 'Remove' }, icon('trash'));
        rm.onclick = () => { maps.splice(maps.indexOf(map), 1); draw(); };
        return h('div', { class: 'macmap' }, h('span', {}, h('b', { text: t.pm.label }), h('small', { class: 'muted', text: t.dev })), end(map, 'min', t), end(map, 'max', t), rm);
      }), pick);
  };
  draw();
  const save = () => {
    const t = maps[0] && all.find(t => t.key === `${maps[0].step}|${maps[0].param}`);
    const value = isNew && t ? macroStart(maps[0], valOf(t.e, t.pm)) : null;
    return saveAtPath(chain, path, (l, j) => {
      const ml = l[j].macros = l[j].macros || [], old = ml[at];
      const m = { name: name.value.trim(), value: value ?? (old ? old.value : 0), maps };
      if (isNew) ml.push(m); else if (old) ml[at] = m; else return false;
    });
  };
  dialog(isNew ? 'New macro' : 'Edit macro', h('div', { class: 'stack' }, h('div', { class: 'f' }, h('label', { text: 'Name' }), name), list), [
    { label: 'Cancel', kind: 'ghost' }, { label: 'Save', kind: 'pri', run: save },
  ]);
}
// Settings in a small device flow into as many rows as fit, then into more
// columns, so the device grows wider instead of cutting text off at its edge.
function fitMinis() {
  const root = $('#devBody');
  if (!root) return;
  // Polls call this every paint; only a resize, a fold, a device resize or a rebuild needs a refit.
  if (!fitDirty) return;
  fitDirty = false;
  const bodies = [...root.querySelectorAll('.mini:not(.note) > .mb, .dev > .mb')];
  // Bodies whose size and row count are unchanged since the last fit keep their
  // rows: measuring again forced a layout pass for every mini on every paint.
  const todo = bodies.filter(b => {
    const k = [b.clientWidth, b.clientHeight, b.querySelectorAll('.mp').length].join('|');
    if (b._fitKey === k) return false;
    b._fitKey = k;
    return true;
  });
  if (!todo.length) return;
  // Full-size cells are measured first. A body too short for one row of them switches
  // to the slim cells (.tight: knob beside its label and value) and is measured again.
  todo.forEach(b => { b.style.setProperty('--rows', '1'); b.classList.remove('tight'); });
  const measure = list => list.map(b => {
    const st = getComputedStyle(b), row = b.querySelector('.mp');
    const room = b.clientHeight - parseFloat(st.paddingTop) - parseFloat(st.paddingBottom);
    const rowH = row ? row.offsetHeight : 0, gap = parseFloat(st.rowGap) || 0, n = b.querySelectorAll('.mp').length;
    return { b, n, fit: rowH ? Math.floor((room + gap) / (rowH + gap)) : n };
  });
  const sizes = measure(todo);
  const tight = sizes.filter(s => s.fit < 1).map(s => s.b);
  tight.forEach(b => b.classList.add('tight'));
  const slim = new Map(measure(tight).map(s => [s.b, s.fit]));
  sizes.forEach(({ b, n, fit }) => {
    const rows = String(Math.max(1, Math.min(n, slim.has(b) ? slim.get(b) : fit)));
    b.style.setProperty('--rows', rows);
  });
}
var DEVRO = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(() => { fitDirty = true; clearTimeout(DEVRO._t); DEVRO._t = setTimeout(fitMinis, 30); });

function updateChain(box, c, live, running) {
  const li = live || { input: 0, output: 0, reduction: [], latency_ms: [] };
  // Write only when the value moved: this runs on every effects poll. Rows and
  // controls were cached at build time, so a poll walks those instead of querying.
  const setT = (el, v) => { const s = `scaleX(${v})`; if (el._tx !== s) { el._tx = s; el.style.transform = s; } };
  const setT2 = (el, t) => { if (el._tt !== t) { el._tt = t; el.textContent = t; } };
  const hdr = box._hdr || (box._hdr = { inI: box.querySelector('[data-m="in"] i'), outI: box.querySelector('[data-m="out"] i'), lvn: box.querySelector('.lvn') });
  if (hdr.inI) setT(hdr.inI, level(running ? li.input : 0));
  if (hdr.outI) setT(hdr.outI, level(running ? li.output : 0));
  const sl = SM.data && SM.data.live && (SM.data.live.strips || []).find(x => x.id === SM.sel);
  const comp = running && sl && sl.comp_ms > 0 ? sl.comp_ms : 0;
  if (hdr.lvn) setT2(hdr.lvn, comp ? `Held back ${comp.toFixed(1)} ms to line up.` : running ? '' : 'The meters move while routing is on and a route runs this chain.');
  if (!c.effects) return;
  c.effects.forEach((e, i) => {
    const row = (box._rows && box._rows[i]) || box.querySelector(`.fxe[data-i="${i}"]`); if (!row) return;
    const rf = row._refs || {};
    row.classList.toggle('off', !e.on);
    const swEl = rf.sw || row.querySelector('.sw');
    if (swEl) {
      const swV = String(e.on);
      if (swEl.getAttribute('aria-checked') !== swV) { swEl.setAttribute('aria-checked', swV); swEl.setAttribute('aria-label', `${effName(e)} ${e.on ? 'on' : 'off'}`); }
    }
    if (rf.workI) setT(rf.workI, running && e.on ? Math.min(1, (li.reduction[i] || 0) / 18) : 0);
    const latEl = rf.latEl || row.querySelector('.lat');
    if (latEl) setT2(latEl, running && e.on && !(FX.data && FX.data.bypass) && li.latency_ms && li.latency_ms[i] > 0 ? `${li.latency_ms[i].toFixed(1)} ms` : '');
    // A built-in device's knobs, sidechain pick included, follow the saved values.
    if (rf.syncs) rf.syncs.forEach(fn => fn(e));
    if (row._plugSync) row._plugSync(e, false, running);
    // Devices inside racks sync in place the same way, sidechain picks included.
    (row._minis || [...row.querySelectorAll('.mini')]).forEach(mb => {
      const mp = mb._path; if (!mp) return;
      let cur = c.effects[mp[0]];
      let rackOff = false;
      for (let d = 1; d < mp.length && cur; d++) {
        rackOff = rackOff || cur.on === false;
        cur = cur.effects && cur.effects[mp[d]];
      }
      if (cur && mb._miniSyncs) mb._miniSyncs.forEach(fn => fn(cur));
      if (cur && mb._plugSync) mb._plugSync(cur, rackOff, running);
    });
  });
}

function moveEffect(c, i, d) {
  const j = i + d;
  saveChains(cs => { const e = cs.find(x => x.name === c.name).effects; [e[i], e[j]] = [e[j], e[i]]; });
  const a = FX.open.has(i), b = FX.open.has(j);
  FX.open.delete(i); FX.open.delete(j); if (a) FX.open.add(j); if (b) FX.open.add(i);
  remapTopState(c.name, x => x === i ? j : x === j ? i : x);
}
// Move one device from slot `from` to slot `to`, keeping which ones are unfolded with them.
function dragEffect(c, from, to) {
  saveChains(cs => { const cc = cs.find(x => x.name === c.name); if (!cc) return false; const [m] = cc.effects.splice(from, 1); cc.effects.splice(to, 0, m); });
  const ord = c.effects.map((_, k) => k); const [m] = ord.splice(from, 1); ord.splice(to, 0, m);
  FX.open = new Set(ord.map((old, k) => FX.open.has(old) ? k : -1).filter(k => k >= 0));
  remapTopState(c.name, x => x === from ? to : from < to && x > from && x <= to ? x - 1 : to < from && x >= to && x < from ? x + 1 : x);
}
function removeEffect(c, i) {
  const n = effName(c.effects[i]);
  // Instant like the Delete key, with Undo on the toast (no confirm box).
  FX.open = new Set([...FX.open].filter(x => x !== i).map(x => x > i ? x - 1 : x));
  remapTopState(c.name, x => x === i ? null : x > i ? x - 1 : x);
  saveChains(cs => { const cc = cs.find(x => x.name === c.name); if (!cc) return false; cc.effects.splice(i, 1); }).then(j => j && toast(`Removed ${n}.`, 'ok', { label: 'Undo', run: () => undoStep(false) }));
}
/* ---- devices inside racks, and grouping: every action goes by path through the same chain saves a top device uses ---- */
function effAt(chain, path) {
  const c = FX.data && FX.data.chains.find(x => x.name === chain);
  let e = c && c.effects[path[0]];
  for (let d = 1; d < path.length && e; d++) e = e.effects && e.effects[path[d]];
  return e || null;
}
function navParent(list, path) {
  let l = list;
  for (const k of path.slice(0, -1)) { const p = l && l[k]; if (!p || !p.effects) return null; l = p.effects; }
  return l;
}
function saveAtPath(chain, path, fn, ok) {
  return saveChains(cs => {
    const c = cs.find(x => x.name === chain); if (!c) return false;
    const l = navParent(c.effects, path); if (!l || !l[path[path.length - 1]]) return false;
    return fn(l, path[path.length - 1]);
  }, ok);
}
function wrapInRack(chain, path) {
  if (!effAt(chain, path)) return;
  remapPathState(chain, p => {
    if (p.length > path.length && pathHasPref(p, path)) return [...p.slice(0, path.length), 0, ...p.slice(path.length)];
    return p;
  });
  saveAtPath(chain, path, (l, i) => { l.splice(i, 1, { kind: 'group', on: true, label: 'Rack', effects: [l[i]] }); }, 'Grouped into a rack.');
}
function duplicateDevAt(chain, path) {
  const x = effAt(chain, path); if (!x) return;
  const parent = path.slice(0, -1), idx = path[path.length - 1];
  remapLevelState(chain, parent, v => v > idx ? v + 1 : v);
  saveAtPath(chain, path, (l, i) => { l.splice(i + 1, 0, JSON.parse(JSON.stringify(l[i]))); }, `Duplicated ${effName(x)}.`);
}
function moveMini(chain, path, d) {
  const c = FX.data && FX.data.chains.find(x => x.name === chain);
  const parent = navParent(c && c.effects, path); if (!parent) return;
  const i = path[path.length - 1], j = i + d;
  if (j < 0 || j >= parent.length) return;
  remapLevelState(chain, path.slice(0, -1), v => v === i ? j : v === j ? i : v);
  saveAtPath(chain, path, l => { [l[i], l[j]] = [l[j], l[i]]; });
}
function removeMini(chain, path, nm) {
  // Instant like the Delete key, with Undo on the toast (no confirm box).
  const idx = path[path.length - 1];
  remapLevelState(chain, path.slice(0, -1), v => v === idx ? null : v > idx ? v - 1 : v);
  return saveAtPath(chain, path, (l, i) => { l.splice(i, 1); }).then(j => j && toast(`Removed ${nm}.`, 'ok', { label: 'Undo', run: () => undoStep(false) }));
}
function renameMini(chain, path) {
  const x = effAt(chain, path); if (!x) return;
  const inp = h('input', { class: 'in', value: x.label || '', maxlength: 40, placeholder: effName(x), 'aria-label': 'Your name for this device' });
  dialog(`Rename ${effName(x)}`, h('div', { class: 'f' }, h('label', { text: 'Name' }), inp), [
    { label: 'Cancel', kind: 'ghost' },
    { label: 'Save', kind: 'pri', run: () => saveAtPath(chain, path, (l, i) => { l[i].label = inp.value.trim(); }) },
  ]);
}
function miniCtx(chain, path) {
  const x = effAt(chain, path); if (!x) return [];
  const c = FX.data.chains.find(z => z.name === chain);
  const parent = navParent(c && c.effects, path) || [];
  const idx = path[path.length - 1], nm = effName(x);
  const items = [{ label: 'Rename', run: () => renameMini(chain, path) }];
  if (kindOf(x.kind)) items.push({ label: 'Back to Defaults', run: () => saveAtPath(chain, path, (l, i) => { l[i].params = {}; }, `${nm} is back to its defaults.`) });
  if (x.kind === 'group') items.push({ label: 'Add a macro knob', run: () => askMacro(chain, path, -1) });
  if (x.kind !== 'group') items.push({ label: 'Group into Rack', run: () => wrapInRack(chain, path) });
  if (idx > 0) items.push({ label: 'Move Left', run: () => moveMini(chain, path, -1) });
  if (idx < parent.length - 1) items.push({ label: 'Move Right', run: () => moveMini(chain, path, 1) });
  items.push({ sep: true }, { label: `Remove ${nm}`, run: () => removeMini(chain, path, nm) });
  return items;
}
/* ---- keyboard scope in the dock: with focus on a device, keys mean that device, like Live ---- */
function devElAt(el) {
  const b = el && el.closest && el.closest('#devBody .mini, #devBody .dev');
  return b && b.dataset.chain ? b : null;
}
function syncDsel(b) {
  if (!b) return false;
  try { DSEL = { sel: SM.sel, chain: b.dataset.chain, path: b.dataset.path }; markPick(); } catch (e) { return false; }
  return true;
}
$('#devBody').addEventListener('focusin', e => { syncDsel(devElAt(e.target)); });
document.addEventListener('keydown', e => {
  if (e.metaKey || e.altKey || !e.target.closest || !e.target.closest('#devBody')) return;
  if (e.target.closest('input, textarea, select, [contenteditable]')) return;
  const b = devElAt(e.target);
  if (b && (e.key === 'ContextMenu' || (e.shiftKey && e.key === 'F10'))) {
    e.preventDefault(); e.stopPropagation();
    showMenu(miniCtx(b.dataset.chain, JSON.parse(b.dataset.path)), e.target);
    return;
  }
  if (e.key === 'Delete') {
    e.preventDefault(); e.stopPropagation();
    // Act on the focused device itself, never a stale pick or the track behind the dock.
    // deleteDevice remaps level state itself (sets.js), so no second remap here.
    if (b && syncDsel(b)) deleteDevice();
    else toast('Select a device first.', 'info');
    return;
  }
  if (e.ctrlKey && (e.key === 'd' || e.key === 'D' || e.code === 'KeyD')) {
    e.preventDefault(); e.stopPropagation();
    if (b) syncDsel(b);
    const t = b || (DSEL && DSEL.sel === SM.sel && $$('#devBody .dev, #devBody .mini').find(x => x.dataset.chain === DSEL.chain && x.dataset.path === DSEL.path));
    if (t) duplicateDevAt(t.dataset.chain, JSON.parse(t.dataset.path)); else toast('Select a device first.', 'info');
    return;
  }
  if (e.ctrlKey && (e.key === 'g' || e.key === 'G' || e.code === 'KeyG')) {
    e.preventDefault(); e.stopPropagation();
    if (b) wrapInRack(b.dataset.chain, JSON.parse(b.dataset.path));
    return;
  }
  if (!e.ctrlKey && (e.key === 's' || e.key === 'S' || e.key === 'c' || e.key === 'C' || e.key === '0')) { e.preventDefault(); e.stopPropagation(); }
}, true);
// Strips name their chain, so renaming or deleting one updates the mixer too.
function retargetRoutes(from, to) {
  return trackSessionWrite(moveRoutes(from, to));
}
async function moveRoutes(from, to) {
  const s = (await api('/app/session')).session;
  let n = 0;
  for (const x of [...s.tracks, ...s.returns, ...(s.groups || []), { ...s.master, id: 'master' }]) {
    if ((x.effects || '').toLowerCase() !== from.toLowerCase()) continue;
    await api('/app/session/set', { strip: x.id, effects: to }); n++;
  }
  if (n) last.mixer = 0;
  return n;
}
function chainDialog(c) {
  const name = h('input', { class: 'in', value: c ? c.name : '', placeholder: 'Like "Stream voice"', maxlength: 40 });
  const about = h('input', { class: 'in', value: c ? c.about || '' : '', placeholder: 'Optional, what it is for', maxlength: 120 });
  let from = 'empty';
  const cur = selChain();
  const fromSeg = h('div', { class: 'seg' }, h('button', { type: 'button', 'data-v': 'empty' }, 'Empty'), cur ? h('button', { type: 'button', 'data-v': 'copy' }, `A copy of ${cur.name}`) : null);
  const bindFrom = () => seg(fromSeg, from, v => { from = v; bindFrom(); });
  bindFrom();
  const body = h('div', { style: 'display:grid;gap:16px' },
    h('div', { class: 'f' }, h('label', { text: 'Name' }), name),
    h('div', { class: 'f' }, h('label', { text: 'Description' }), about),
    c ? null : h('div', { class: 'f' }, h('label', { text: 'Start with' }), fromSeg));
  dialog(c ? `Rename ${c.name}` : 'New Chain', body, [
    { label: 'Cancel', kind: 'ghost' },
    { label: c ? 'Save' : 'Make chain', kind: 'pri', run: async () => {
      const n = name.value.trim();
      if (!n) { toast('Enter a chain name.', 'info'); return false; }
      if (FX.data.chains.some(x => x.name.toLowerCase() === n.toLowerCase() && x !== c)) { toast(`${n} is already used.`, 'info'); return false; }
      const old = c && c.name;
      const ok = await saveChains(cs => {
        if (c) { const x = cs.find(x => x.name === old); x.name = n; x.about = about.value.trim(); }
        else cs.push({ name: n, about: about.value.trim(), effects: from === 'copy' && cur ? JSON.parse(JSON.stringify(cur.effects)) : [] });
      });
      if (!ok) return false;
      FX.open.clear();
      if (old && old !== n) renamePathState(old, n);
      if (old && old !== n) {
        try { const k = await retargetRoutes(old, n); if (k) toast(`Renamed. ${k} track${k === 1 ? '' : 's'} now use${k === 1 ? 's' : ''} ${n}.`, 'ok'); }
        catch (e) {
          // A strip could not follow the new name, so put everything back the way it was.
          await saveChains(cs => { const x = cs.find(x => x.name === n); if (x) x.name = old; });
          await retargetRoutes(n, old).catch(() => 0);
          renamePathState(n, old);
          toast(`Could not rename it, so it is still ${old}. ${e.message}`, 'bad');
        }
      }
      else if (c) toast('Saved.', 'ok');
      else { const st = selStrip(); if (st) { act(SM.sel, { effects: n }); toast(`Created ${n} on ${SM.sel === 'master' ? 'Main' : st.name || 'Main'}.`, 'ok'); } else toast(`Created ${n}.`, 'ok'); }
      paintFx();
    } },
  ]);
}
function deleteChain(c) {
  const used = (FX.data.used[c.name] || []).length;
  dialog(`Delete ${c.name}?`, h('p', { class: 'muted', text: used ? `${used} track${used === 1 ? ' uses' : 's use'} this chain. ${used === 1 ? 'It' : 'They'} will keep playing, with no devices.` : 'Its devices and settings go with it.' }), [
    { label: 'Cancel', kind: 'ghost' },
    { label: 'Delete', kind: 'bad', run: async () => {
      const ok = await saveChains(cs => { const i = cs.findIndex(x => x.name === c.name); if (i < 0) return false; cs.splice(i, 1); });
      if (!ok) return;
      // Each strip that moved off the chain is its own step, so Undo takes them all back with the chain.
      let moved = 0;
      if (used) { try { moved = await retargetRoutes(c.name, ''); } catch (e) { toast(e.message, 'bad'); } }
      FX.open.clear(); remapPathState(c.name, () => null); toast(`Deleted ${c.name}.`, 'ok', { label: 'Undo', run: () => undoStep(false, moved + 1) }); paintFx();
    } },
  ]);
}
