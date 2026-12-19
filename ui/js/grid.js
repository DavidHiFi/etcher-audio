'use strict';
// Channel grid: every input channel against every output channel.
/* ---- channel grid: every input channel against every output channel (the Matrix-style view).
   Rows are input channels grouped by device, columns are output channels grouped by device. Only the
   cells on screen exist in the page, one set of handlers sits on the scroller, and nothing runs on a timer. */
P.x = P.x || '<path d="M18 6 6 18M6 6l12 12"/>';
const GX = { on: false, state: 'idle', err: '', g: null, avail: { inputs: [], outputs: [] }, json: '', pts: new Map(),
  rows: [], cols: [], rg: [], cg: [], rowY: [], colX: [], rowAt: new Map(), colAt: new Map(), W: 0, H: 0,
  sc: null, note: null, lay: null, btns: [], rEls: new Map(), rowLbl: [], colLbl: [], win: '', sel: null, hover: null, hl: null, hlT: null, focEl: null,
  ctx: null, q: new Map(), loading: false, again: false, raf: 0, rl: 0, lt: 0, errAt: 0, wired: false, noteKey: '', sub: '' };
const MX_CW = 58, MX_CH = 42, MX_LW = 200, MX_GW = 128, MX_TH = 96, MX_GH = 26, MX_GG = 8;
const MX_SUB = 'Inputs down, outputs across. Click a square to connect.';
const mxDbOf = g => g > 0 ? 20 * Math.log10(g) : -60;
const mxTxt = g => { if (!(g > 0)) return '-inf'; const r = Math.round(20 * Math.log10(g) * 10) / 10; return r === 0 ? '0.0' : (r > 0 ? '+' : '') + r.toFixed(1); };
const mxKey = (r, c) => GX.rows[r].kb + GX.cols[c].kb;
const mxPName = p => p.name || devLabel(p.device) || p.id;
const mxOwn = d => /^etcher:/i.test(String(d || ''));
// Etcher's own devices first, everything else after, each list keeping its order.
const mxOwnFirst = (l, dev = x => x.device) => [...l.filter(x => mxOwn(dev(x))), ...l.filter(x => !mxOwn(dev(x)))];
const mxN = (n, w) => `${n} ${w}${n === 1 ? '' : 's'}`;
function mxChName(p, ch) {
  if (p.names && p.names[ch - 1]) return p.names[ch - 1];
  return p.n === 2 ? (ch === 1 ? 'Left' : 'Right') : p.n === 1 ? 'Mono' : 'Ch ' + ch;
}
function mxApply(j) {
  const cnt = v => { const n = typeof v === 'number' ? v : Array.isArray(v) ? v.length : parseInt(v, 10); return n >= 1 ? Math.min(128, Math.floor(n)) : 2; };
  const mk = l => (l || []).filter(p => p && p.id != null).map(p => ({ id: String(p.id), name: p.name || '', device: p.device || '', channels: p.channels, n: cnt(p.channels),
    names: Array.isArray(p.channels) ? p.channels.map(x => typeof x === 'string' ? x : (x && x.name) || '') : null }));
  const ins = mk(j.inputs), outs = mk(j.outputs);
  GX.g = { inputs: ins, outputs: outs };
  GX.avail = { inputs: (j.available && j.available.inputs) || [], outputs: (j.available && j.available.outputs) || [] };
  const lay = (ports, row) => {
    const list = [], groups = [], at = new Map(), pos = [];
    ports.forEach((p, gi) => {
      const first = list.length;
      for (let ch = 1; ch <= p.n; ch++) {
        const i = list.length, nm = mxChName(p, ch);
        list.push({ p, ch, gi, kb: row ? `${p.id}\t${ch}\t` : `${p.id}\t${ch}`, name: nm, label: `${mxPName(p)} ${nm}` });
        at.set(`${p.id}\t${ch}`, i);
        pos.push(row ? i * MX_CH + gi * MX_GG : MX_LW + i * MX_CW + gi * MX_GG);
      }
      groups.push({ p, first, n: p.n });
    });
    return { list, groups, at, pos };
  };
  const R = lay(mxOwnFirst(ins), true), C = lay(mxOwnFirst(outs), false);
  GX.rows = R.list; GX.rg = R.groups; GX.rowAt = R.at; GX.rowY = R.pos;
  GX.cols = C.list; GX.cg = C.groups; GX.colAt = C.at; GX.colX = C.pos;
  GX.W = MX_LW + C.list.length * MX_CW + outs.length * MX_GG + 4;
  GX.H = R.list.length * MX_CH + ins.length * MX_GG;
  GX.pts = new Map();
  for (const cp of j.crosspoints || []) {
    const r = GX.rowAt.get(`${cp.from}\t${cp.from_channel}`), c = GX.colAt.get(`${cp.to}\t${cp.to_channel}`);
    if (r === undefined || c === undefined) continue;
    GX.pts.set(mxKey(r, c), { id: cp.id || '', from: String(cp.from), from_channel: +cp.from_channel, to: String(cp.to), to_channel: +cp.to_channel,
      gain: typeof cp.gain === 'number' ? clamp(cp.gain, 0, LEVEL_MAX) : 1, muted: !!cp.muted, phase_invert: !!cp.phase_invert });
  }
  if (GX.sel && (GX.sel.r >= GX.rows.length || GX.sel.c >= GX.cols.length)) GX.sel = null;
  mxBuild();
}
// The headers: built once per change of devices. The cells are made by mxPaint, only for what is on screen.
function mxBuild() {
  const sc = GX.sc; if (!sc) return;
  GX.rEls.clear(); GX.win = ''; GX.focEl = null; GX.hl = null; GX.hlT = null; GX.rowLbl = []; GX.colLbl = []; GX.hover = null;
  if (!(GX.rows.length && GX.cols.length)) { sc.replaceChildren(); GX.lay = null; mxShow(); return; }
  const rm = (side, p) => h('button', { type: 'button', class: 'mxx', 'data-rm': side, 'data-id': p.id, 'aria-label': `Remove ${mxPName(p)} from grid`, 'data-tip': 'Remove from grid' }, icon('x', 'i'));
  const top = h('div', { class: 'mxtop', style: `width:${GX.W}px;height:${MX_TH}px` },
    h('div', { class: 'mxcorner', style: `width:${MX_LW}px;height:${MX_TH}px` }, h('span', { text: 'Outputs across' }), h('span', { text: 'Inputs down' })));
  for (const g of GX.cg) {
    const nm = mxPName(g.p);
    top.append(h('div', { class: 'mxgh', role: 'group', 'aria-label': `Output ${nm}`, 'data-tip': g.p.device || nm, style: `left:${GX.colX[g.first] + 2}px;top:2px;width:${g.n * MX_CW - 4}px;height:${MX_GH}px` }, h('span', { text: nm }), rm('out', g.p)));
  }
  GX.cols.forEach((c, i) => {
    const el = h('div', { class: 'mxch col', 'aria-hidden': 'true', text: c.name, style: `left:${GX.colX[i] + 2}px;top:${MX_GH + 6}px;width:${MX_CW - 4}px;height:${MX_TH - MX_GH - 8}px` });
    GX.colLbl.push(el); top.append(el);
  });
  const left = h('div', { class: 'mxleft', style: `width:${MX_LW}px;height:${GX.H}px` });
  for (const g of GX.rg) {
    const nm = mxPName(g.p);
    left.append(h('div', { class: 'mxgh', role: 'group', 'aria-label': `Input ${nm}`, 'data-tip': g.p.device || nm, style: `left:2px;top:${GX.rowY[g.first] + 2}px;width:${MX_GW}px;height:${g.n * MX_CH - 4}px` }, h('span', { text: nm }), rm('in', g.p)));
  }
  GX.rows.forEach((r, i) => {
    const el = h('div', { class: 'mxch row', 'aria-hidden': 'true', text: r.name, style: `left:${MX_GW + 6}px;top:${GX.rowY[i] + 2}px;width:${MX_LW - MX_GW - 8}px;height:${MX_CH - 4}px` });
    GX.rowLbl.push(el); left.append(el);
  });
  GX.lay = h('div', { class: 'mxlay', style: `width:${GX.W}px;height:${GX.H}px` });
  const main = h('div', { class: 'mxmain', style: `width:${GX.W}px;height:${GX.H}px` }, left, GX.lay);
  sc.replaceChildren(h('div', { class: 'mxsize', style: `width:${GX.W}px;height:${MX_TH + GX.H}px` }, top, main));
  sc.setAttribute('aria-rowcount', GX.rows.length); sc.setAttribute('aria-colcount', GX.cols.length);
  mxShow();
  mxPaint(true);
}
// What fills the area: the grid, or a quiet note when there is nothing to draw (older build, nothing added yet).
function mxShow() {
  const ok = GX.state === 'ok', has = !!(ok && GX.lay && GX.rows.length && GX.cols.length);
  GX.sc.hidden = !has; GX.note.hidden = has;
  for (const b of GX.btns) if (b.disabled !== !ok) b.disabled = !ok;
  if (has) return;
  const key = GX.state + '|' + (ok ? GX.g.inputs.length + ',' + GX.g.outputs.length : '');
  if (key === GX.noteKey) return;
  GX.noteKey = key;
  let n;
  if (GX.state === 'missing') n = empty('route', 'This version of Etcher has no channel grid', 'Update Etcher to get it. The Tracks view still works.');
  else if (GX.state === 'err') n = empty('warn', 'Could not load the grid', 'Etcher did not answer just now.', h('button', { class: 'btn sm', type: 'button', text: 'Try again', onclick: () => mxLoad(true) }));
  else if (ok) n = empty('route', GX.g.inputs.length ? 'Add an output to get columns' : GX.g.outputs.length ? 'Add an input to get rows' : 'Nothing in the grid yet',
    'Inputs down, outputs across. Add one of each above, or import your Matrix setup.');
  else n = empty('route', 'Loading the grid', 'One moment.');
  GX.note.replaceChildren(n);
}
function mxMakeCell(r, c) {
  const el = h('div', { class: 'mxc', role: 'gridcell', id: `mxc-${r}-${c}`, 'aria-colindex': c + 1 });
  el.style.cssText = `left:${GX.colX[c] + 2}px;top:2px;width:${MX_CW - 4}px;height:${MX_CH - 4}px`;
  el._r = r; el._c = c; el._s = null;
  mxPaintCell(el);
  return el;
}
function mxCellLabel(r, c, p) {
  const s = p ? ['connected', p.muted ? 'muted' : p.gain > 0 ? `level ${mxTxt(p.gain)} dB` : 'silent', p.phase_invert ? 'phase flipped' : ''].filter(Boolean).join(', ') : 'not connected';
  return `${GX.rows[r].label} to ${GX.cols[c].label}, ${s}`;
}
const mxShort = p => p.muted ? 'Muted' : p.gain > 0 ? mxTxt(p.gain) : 'Silent';
// Writes to the page only when what the square shows has changed.
function mxPaintCell(el) {
  const r = el._r, c = el._c, p = GX.pts.get(mxKey(r, c));
  const sig = p ? `${mxTxt(p.gain)}|${p.muted ? 1 : 0}${p.phase_invert ? 1 : 0}` : '';
  if (sig === el._s) return;
  el._s = sig;
  el.classList.toggle('on', !!p); el.classList.toggle('mu', !!(p && p.muted)); el.classList.toggle('ph', !!(p && p.phase_invert));
  el.replaceChildren();
  if (p) {
    el.append(h('i', { class: 'dot', 'aria-hidden': 'true' }), h('span', { class: 'mxlv', 'aria-hidden': 'true', 'data-tip': 'Level (dB). Click to change or mute.', text: mxShort(p) }));
    if (p.phase_invert) el.append(h('span', { class: 'phz', 'aria-hidden': 'true', text: 'Ø' }));
  }
  el.setAttribute('aria-label', mxCellLabel(r, c, p));
}
function mxRepaintCell(r, c) { const row = GX.rEls.get(r), el = row && row._cs.get(c); if (el) mxPaintCell(el); }
// Makes the rows and cells for the part of the grid in view (and a few more each way), drops the rest.
function mxPaint(force) {
  GX.raf = 0;
  const sc = GX.sc;
  if (!GX.on || !sc || sc.hidden || !GX.lay) return;
  const vw = sc.clientWidth, vh = sc.clientHeight;
  if (!vw || !vh) return;
  const sl = sc.scrollLeft, st = sc.scrollTop, padX = MX_CW * 3, padY = MX_CH * 3;
  const ya = st - padY, yb = st + vh - MX_TH + padY, xa = sl - padX, xb = sl + vw - MX_LW + padX;
  let r0 = -1, r1 = -1, c0 = -1, c1 = -1;
  for (let r = 0; r < GX.rowY.length; r++) if (GX.rowY[r] + MX_CH >= ya && GX.rowY[r] <= yb) { if (r0 < 0) r0 = r; r1 = r; }
  for (let c = 0; c < GX.colX.length; c++) { const x = GX.colX[c] - MX_LW; if (x + MX_CW >= xa && x <= xb) { if (c0 < 0) c0 = c; c1 = c; } }
  const key = r0 + ',' + r1 + ',' + c0 + ',' + c1;
  if (!force && key === GX.win) return;
  GX.win = key;
  for (const [r, el] of GX.rEls) if (r < r0 || r > r1) { el.remove(); GX.rEls.delete(r); }
  if (r0 >= 0 && c0 >= 0) for (let r = r0; r <= r1; r++) {
    let el = GX.rEls.get(r);
    if (!el) {
      el = h('div', { class: 'mxrow', role: 'row', 'aria-rowindex': r + 1, style: `top:${GX.rowY[r]}px;height:${MX_CH}px;width:${GX.W}px` });
      el._cs = new Map(); GX.rEls.set(r, el); GX.lay.append(el);
    }
    for (const [c, ce] of el._cs) if (c < c0 || c > c1) { ce.remove(); el._cs.delete(c); }
    for (let c = c0; c <= c1; c++) if (!el._cs.has(c)) { const ce = mxMakeCell(r, c); el._cs.set(c, ce); el.append(ce); }
  }
  mxFocus();
}
function mxFocus() {
  const s = GX.sc && GX.sel;
  let el = null;
  if (s) { const row = GX.rEls.get(GX.sel.r); el = (row && row._cs.get(GX.sel.c)) || null; }
  if (el !== GX.focEl) { if (GX.focEl) GX.focEl.classList.remove('foc'); if (el) el.classList.add('foc'); GX.focEl = el; }
  if (el) GX.sc.setAttribute('aria-activedescendant', el.id); else GX.sc.removeAttribute('aria-activedescendant');
  mxHL();
}
// The row and column names of the cell under the pointer (or the selected one) show brighter.
function mxHL() {
  const t = GX.hover || GX.sel, key = t ? t.r + ',' + t.c : '';
  if (key === GX.hl) return;
  const set = (a, on) => { if (!a) return; const rl = GX.rowLbl[a.r], cl = GX.colLbl[a.c]; if (rl) rl.classList.toggle('hl', on); if (cl) cl.classList.toggle('hl', on); };
  set(GX.hlT, false); GX.hlT = t ? { r: t.r, c: t.c } : null; set(GX.hlT, true); GX.hl = key;
}
function mxReveal(r, c) {
  const sc = GX.sc, cx = GX.colX[c] - MX_LW, vw = sc.clientWidth - MX_LW, y = GX.rowY[r], vh = sc.clientHeight - MX_TH;
  if (cx < sc.scrollLeft) sc.scrollLeft = Math.max(0, cx - 4); else if (cx + MX_CW > sc.scrollLeft + vw) sc.scrollLeft = cx + MX_CW - vw + 4;
  if (y < sc.scrollTop) sc.scrollTop = Math.max(0, y - 4); else if (y + MX_CH > sc.scrollTop + vh) sc.scrollTop = y + MX_CH - vh + 4;
}
function mxSelect(r, c, reveal) {
  GX.sel = { r, c };
  if (reveal) mxReveal(r, c);
  mxPaint(); mxFocus();
}
/* ---- changing a point: shown at once, sent in the background, newest change wins */
function mxTouch(k, r, c) {
  mxRepaintCell(r, c);
  const row = GX.rows[r], col = GX.cols[c];
  let q = GX.q.get(k);
  if (!q) { q = { busy: false, dirty: false, t: 0, ref: { from: row.p.id, fc: row.ch, to: col.p.id, tc: col.ch } }; GX.q.set(k, q); }
  q.dirty = true;
  if (!q.busy && !q.t) q.t = setTimeout(() => mxFlush(k), 0);
}
async function mxFlush(k) {
  const q = GX.q.get(k);
  if (!q) return;
  q.t = 0;
  if (q.busy || !q.dirty) return;
  q.busy = true; q.dirty = false;
  const p = GX.pts.get(k), ref = q.ref;
  const body = { from: ref.from, from_channel: ref.fc, to: ref.to, to_channel: ref.tc };
  if (p) { body.gain = p.gain; body.muted = !!p.muted; body.phase_invert = !!p.phase_invert; } else body.remove = true;
  let ok = true;
  try {
    const j = await api('/app/graph/point', body), sp = j && (j.point || j);
    if (j && j.sig) GX.sig = j.sig;
    if (p && !q.dirty && sp && GX.pts.get(k) === p) {
      if (sp.id) p.id = sp.id;
      if (typeof sp.gain === 'number' && Math.abs(sp.gain - p.gain) > 1e-4) {
        p.gain = clamp(sp.gain, 0, LEVEL_MAX);
        const r = GX.rowAt.get(`${ref.from}\t${ref.fc}`), c = GX.colAt.get(`${ref.to}\t${ref.tc}`);
        if (r !== undefined && c !== undefined) mxRepaintCell(r, c);
      }
    }
  } catch (e) {
    ok = false;
    const t = Date.now();
    if (t - GX.errAt > 4000) { GX.errAt = t; toast('Change not saved.', 'bad'); }
  }
  q.busy = false;
  if (!ok) { q.dirty = false; GX.q.delete(k); clearTimeout(GX.rl); GX.rl = setTimeout(() => mxLoad(true), 400); return; }
  if (q.dirty) q.t = setTimeout(() => mxFlush(k), 30); else GX.q.delete(k);
}
function mxSet(r, c, patch) {
  const row = GX.rows[r], col = GX.cols[c];
  if (!row || !col) return;
  const k = row.kb + col.kb;
  let p = GX.pts.get(k);
  if (!p) { p = { id: '', from: row.p.id, from_channel: row.ch, to: col.p.id, to_channel: col.ch, gain: 1, muted: false, phase_invert: false }; GX.pts.set(k, p); }
  Object.assign(p, patch);
  mxTouch(k, r, c);
}
function mxDrop(r, c) {
  if (!GX.rows[r] || !GX.cols[c]) return;
  const k = mxKey(r, c);
  if (GX.pts.delete(k)) mxTouch(k, r, c);
}
const mxToggle = (r, c) => GX.pts.has(mxKey(r, c)) ? mxDrop(r, c) : mxSet(r, c, {});
function mxFlag(r, c, f) { const p = GX.pts.get(mxKey(r, c)); if (p) mxSet(r, c, { [f]: !p[f] }); }
// Left goes with left, right with right: channels 1 and 2 are a pair, then 3 and 4, and so on.
function mxMates(r, c) {
  const row = GX.rows[r], col = GX.cols[c];
  const mate = (x, n) => { const m = x % 2 ? x + 1 : x - 1; return m >= 1 && m <= n ? m : 0; };
  const mf = mate(row.ch, row.p.n), mt = mate(col.ch, col.p.n);
  const r2 = mf ? GX.rowAt.get(`${row.p.id}\t${mf}`) : undefined, c2 = mt ? GX.colAt.get(`${col.p.id}\t${mt}`) : undefined;
  if (r2 !== undefined && c2 !== undefined) return [[r2, c2]];
  if (c2 !== undefined) return [[r, c2]];
  if (r2 !== undefined) return [[r2, c]];
  return [];
}
function mxPair(r, c) {
  const on = !GX.pts.has(mxKey(r, c));
  for (const [rr, cc] of [[r, c], ...mxMates(r, c)]) {
    const has = GX.pts.has(mxKey(rr, cc));
    if (on && !has) mxSet(rr, cc, {}); else if (!on && has) mxDrop(rr, cc);
  }
}
function mxCellMenu(r, c) {
  const p = GX.pts.get(mxKey(r, c)), it = [];
  if (!GX.rows[r] || !GX.cols[c]) return it;
  if (p) {
    it.push({ label: p.muted ? 'Unmute' : 'Mute', key: 'M', run: () => mxFlag(r, c, 'muted') });
    it.push({ label: 'Set Level...', key: 'L', run: () => mxAskLevel(r, c) });
    it.push({ label: p.phase_invert ? 'Put phase back' : 'Flip phase', run: () => mxFlag(r, c, 'phase_invert') });
    it.push({ label: 'Reset to 0 dB', run: () => mxSet(r, c, { gain: 1 }) });
    it.push({ sep: true });
    it.push({ label: 'Disconnect', key: 'Del', run: () => mxDrop(r, c) });
  } else {
    it.push({ label: 'Connect', key: 'Enter', run: () => mxSet(r, c, {}) });
    it.push({ label: 'Connect at Level...', key: 'L', run: () => mxAskLevel(r, c) });
  }
  if (mxMates(r, c).length) it.push({ label: p ? 'Disconnect left and right together' : 'Connect left and right together', run: () => mxPair(r, c) });
  return it;
}
function mxMenuAt(r, c) {
  const row = GX.rEls.get(r), el = row && row._cs.get(c);
  const b = el ? el.getBoundingClientRect() : GX.sc.getBoundingClientRect();
  showMenu(mxCellMenu(r, c), el || { x: b.left + 20, y: b.top + 20 });
}
function mxAskLevel(r, c) {
  const p = GX.pts.get(mxKey(r, c));
  if (!GX.rows[r] || !GX.cols[c]) return;
  let muted = !!(p && p.muted);
  const inp = h('input', { class: 'in', value: p ? (p.gain > 0 ? mxDbOf(p.gain).toFixed(1) : '-inf') : '0.0', inputmode: 'decimal', 'aria-label': 'Level in dB' });
  const go = () => {
    const g = parseLevel(inp.value);
    if (g == null) { toast('Enter a level in dB, like -6 or 0.', 'bad'); return false; }
    mxSet(r, c, { gain: g, muted });
  };
  const body = h('div', { class: 'stack' },
    h('p', { class: 'muted', text: `${GX.rows[r].label} to ${GX.cols[c].label}. 0 dB leaves it as it is, -6 is about half as loud, +12 is the loudest.` }), inp,
    h('div', { class: 'mxmute' }, h('span', { text: 'Mute' }), sw(muted, 'Mute', v => { muted = v; })));
  const d = dialog(p ? 'Level and mute' : 'Connect at Level', body, [{ label: 'Cancel', kind: 'ghost' }, { label: p ? 'Save' : 'Connect', kind: 'pri', run: go }]);
  inp.addEventListener('keydown', e => { if (e.key !== 'Enter') return; e.preventDefault(); if (go() !== false) d.close(); });
  setTimeout(() => { inp.focus(); inp.select(); }, 0);
}
/* ---- loading the graph, adding and taking out devices, bringing in the Matrix setup */
async function mxLoad(force) {
  if (GX.loading) { GX.again = true; GX.againForce = GX.againForce || !!force; return; }
  if (GX.q.size) { clearTimeout(GX.lt); GX.lt = setTimeout(() => mxLoad(force), 250); return; }
  GX.loading = true;
  if (!GX.g && GX.state === 'idle') { GX.state = 'loading'; mxShow(); }
  let j = null, st = 'ok';
  try {
    j = await api('/app/graph');
    if (!j || !Array.isArray(j.inputs) || !Array.isArray(j.outputs)) st = 'missing';
  } catch (e) {
    j = null;
    if (e.status === 404 || e.status === 405 || e.status === 501) st = 'missing';
    else {
      st = GX.g ? 'ok' : 'err';
      // The old grid stays up, but say once that it may be out of date.
      if (GX.g && !GX.staleSaid) { GX.staleSaid = true; toast(`Grid may be out of date. ${e.message}`, 'bad'); }
    }
  }
  if (j) GX.staleSaid = false;
  GX.loading = false;
  const was = GX.state;
  GX.state = st;
  if (st === 'ok' && j) {
    const s = JSON.stringify(j);
    GX.sig = j.sig || null;
    if (force || s !== GX.json || was !== 'ok') { GX.json = s; mxApply(j); } else mxShow();
  } else mxShow();
  if (GX.again) { const f = GX.againForce; GX.again = false; GX.againForce = false; mxLoad(f); }
}
// Sends the graph with the fingerprint it was built from; a 409 means someone else changed it, so reload.
async function mxPut(g) {
  const body = GX.sig ? { ...g, base: GX.sig } : g;
  const r = await fetch('/app/graph', { method: 'PUT', headers: { 'X-Etcher': '1', 'Content-Type': 'application/json' }, body: JSON.stringify(body) });
  const j = await r.json().catch(() => ({}));
  if (!r.ok) {
    if (r.status === 409) mxLoad(true);
    const e = new Error(j.error || `${r.status} ${r.statusText}`); e.status = r.status; throw e;
  }
  if (j.sig) GX.sig = j.sig;
  return j;
}
async function mxIdle() { for (let i = 0; i < 60 && GX.q.size; i++) await new Promise(ok => setTimeout(ok, 50)); }
// The whole graph as the server wants it back: devices, then every point that is on.
function mxGraph() {
  const port = p => ({ id: p.id, name: p.name, device: p.device, channels: p.channels });
  return { inputs: GX.g.inputs.map(port), outputs: GX.g.outputs.map(port), crosspoints: [...GX.pts.values()].map(p => {
    const o = { from: p.from, from_channel: p.from_channel, to: p.to, to_channel: p.to_channel, gain: p.gain, muted: p.muted, phase_invert: p.phase_invert };
    if (p.id) o.id = p.id;
    return o;
  }) };
}
// Devices that can go on one side, Etcher's own first. Etcher speakers are inputs to the grid; its mics and feeds are outputs.
async function mxDevices(side) {
  let d = null, v = null;
  try { [d, v] = await Promise.all([api('/app/devices'), api('/app/vdev').catch(() => null)]); } catch (e) { return []; }
  const kinds = side === 'in' ? ['output'] : ['input', 'feed'], flow = side === 'in' ? 'capture' : 'render';
  const own = Object.entries((v && v.assigned) || {}).filter(([, a]) => a && kinds.includes(String(a.kind).toLowerCase()))
    .map(([k, a]) => ({ device: 'etcher:' + k, name: a.name || 'Etcher device', channels: 2 }));
  const rest = ((d && d.devices) || []).filter(x => x && x.name && x.flow === flow && !x.etcher)
    .map(x => ({ device: x.name, name: devLabel(x.name), channels: x.channels || 2 }));
  return [...own, ...rest];
}
async function mxAddMenu(side, btn) {
  const have = new Set((side === 'in' ? GX.g.inputs : GX.g.outputs).map(p => p.device));
  let list = side === 'in' ? GX.avail.inputs : GX.avail.outputs;
  if (!list.length) list = await mxDevices(side);
  list = mxOwnFirst(list.filter(d => d && d.device && !have.has(d.device)));
  const items = [];
  list.forEach((d, i) => {
    if (i && mxOwn(list[i - 1].device) && !mxOwn(d.device)) items.push({ sep: true });
    items.push({ label: `${d.name || devLabel(d.device)}${d.channels ? ` (${mxN(d.channels, 'channel')})` : ''}`, run: () => mxAddDevice(side, d) });
  });
  if (!items.length) items.push({ label: 'Nothing to Add', off: true });
  showMenu(items, btn, { align: 'left' });
}
async function mxAddDevice(side, d) {
  const nm = d.name || devLabel(d.device);
  try {
    await mxIdle();
    const g = mxGraph(), taken = new Set([...g.inputs, ...g.outputs].map(p => p.id));
    const base = (side === 'in' ? 'in-' : 'out-') + (String(d.device).toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '').slice(0, 40) || 'device');
    let id = base, n = 1;
    while (taken.has(id)) id = base + '-' + (++n);
    (side === 'in' ? g.inputs : g.outputs).push({ id, name: nm, device: d.device, channels: d.channels || 2 });
    await mxPut(g);
    await mxLoad(true);
    toast(`${nm} added.`, 'ok');
  } catch (e) { toast(`Can't add ${nm}: ${e.message}`, 'bad'); }
}
function mxAskRemove(side, id) {
  const p = (side === 'in' ? GX.g.inputs : GX.g.outputs).find(x => x.id === id);
  if (!p) return;
  dialog(`Remove ${mxPName(p)} from grid?`, h('p', { class: 'muted', text: 'Connections cleared. Device untouched. You can add it again.' }), [
    { label: 'Cancel', kind: 'ghost' },
    { label: 'Remove', kind: 'pri', run: async () => {
      try {
        await mxIdle();
        const g = mxGraph();
        g[side === 'in' ? 'inputs' : 'outputs'] = g[side === 'in' ? 'inputs' : 'outputs'].filter(x => x.id !== id);
        g.crosspoints = g.crosspoints.filter(x => (side === 'in' ? x.from : x.to) !== id);
        await mxPut(g);
        await mxLoad(true);
      } catch (e) { toast(`Can't remove it: ${e.message}`, 'bad'); return false; }
    } }]);
}
async function mxImport() {
  let pre;
  try { pre = await api('/app/graph/import-matrix', { apply: false }); }
  catch (e) { toast(e.status === 404 ? 'This build can\'t import a Matrix setup yet.' : `Can't read Matrix setup: ${e.message}`, 'bad'); return; }
  const g = (pre && pre.graph) || {}, skipped = Array.isArray(pre && pre.skipped) ? pre.skipped : [];
  const warnings = Array.isArray(pre && pre.warnings) ? pre.warnings : [];
  const ins = g.inputs || [], outs = g.outputs || [], nc = (g.crosspoints || []).length;
  const body = h('div', { class: 'mxdlg' });
  const names = l => { const a = l.slice(0, 12).map(p => `${p.name || devLabel(p.device) || p.id}${p.channels ? ` (${mxN(typeof p.channels === 'number' ? p.channels : Array.isArray(p.channels) ? p.channels.length : p.channels, 'channel')})` : ''}`); if (l.length > 12) a.push(`and ${l.length - 12} more`); return a; };
  const why = s => typeof s === 'string' ? s : [s && (s.what || s.name || s.device || s.id), s && (s.reason || s.why)].filter(Boolean).join(': ') || JSON.stringify(s);
  const found = ins.length || outs.length || nc;
  if (!found) body.append(h('p', { text: 'No Matrix setup found.' }));
  else {
    body.append(h('p', { text: `Found ${mxN(ins.length, 'input device')}, ${mxN(outs.length, 'output device')} and ${mxN(nc, 'connection')}. Nothing changes until you press Import.` }));
    if (ins.length) body.append(h('h4', { text: 'Inputs' }), h('ul', {}, names(ins).map(t => h('li', { text: t }))));
    if (outs.length) body.append(h('h4', { text: 'Outputs' }), h('ul', {}, names(outs).map(t => h('li', { text: t }))));
  }
  if (skipped.length) body.append(h('h4', { text: `Left out (${skipped.length})` }), h('ul', {}, skipped.slice(0, 20).map(s => h('li', { text: why(s) })), skipped.length > 20 ? h('li', { text: `and ${skipped.length - 20} more` }) : null));
  if (warnings.length) body.append(h('h4', { text: `Not carried over exactly (${warnings.length})` }), h('ul', {}, warnings.slice(0, 20).map(w => h('li', { text: String(w) })), warnings.length > 20 ? h('li', { text: `and ${warnings.length - 20} more` }) : null));
  const acts = found ? [{ label: 'Cancel', kind: 'ghost' }, { label: 'Import', kind: 'pri', run: async () => {
    try { await api('/app/graph/import-matrix', { apply: true }); await mxLoad(true); toast('Matrix imported.', 'ok'); }
    catch (e) { toast(`Import failed: ${e.message}`, 'bad'); return false; }
  } }] : [{ label: 'Close', kind: 'ghost' }];
  dialog('Import Matrix Setup', body, acts);
}
/* ---- wiring: one set of handlers on the scroller, made the first time the grid is opened */
function mxWire() {
  if (GX.wired) return;
  GX.wired = true;
  const sc = GX.sc = h('div', { class: 'mxscroll', tabindex: '0', role: 'grid', 'aria-label': 'Channel grid. Inputs run down the left, outputs across the top.', 'data-ctx': '', hidden: true });
  GX.note = h('div', { class: 'mxnote' });
  $('#mxBody').append(GX.note, sc);
  GX.btns = [$('#mxAddIn'), $('#mxAddOut'), $('#mxImport')];
  $('#mxAddIn').onclick = e => { if (GX.g) mxAddMenu('in', e.currentTarget); };
  $('#mxAddOut').onclick = e => { if (GX.g) mxAddMenu('out', e.currentTarget); };
  $('#mxImport').onclick = () => mxImport();
  const cellOf = e => (e.target.closest && e.target.closest('.mxc')) || null;
  sc.addEventListener('scroll', () => { if (!GX.raf) GX.raf = requestAnimationFrame(() => mxPaint()); }, { passive: true });
  new ResizeObserver(() => { if (GX.on && !GX.raf) GX.raf = requestAnimationFrame(() => mxPaint(true)); }).observe(sc);
  sc.addEventListener('pointerdown', e => {
    const el = cellOf(e);
    if (!el || e.button !== 0) return;
    e.preventDefault();
    sc.focus({ preventScroll: true });
    mxSelect(el._r, el._c, false);
  });
  sc.addEventListener('click', e => {
    const t = e.target, b = t.closest && t.closest('.mxx');
    if (b) { mxAskRemove(b.dataset.rm, b.dataset.id); return; }
    const el = cellOf(e);
    if (!el || !GX.rows[el._r] || !GX.cols[el._c]) return;
    if (t.closest('.mxlv')) mxAskLevel(el._r, el._c); else mxToggle(el._r, el._c);
  });
  sc.addEventListener('pointerover', e => {
    const el = cellOf(e), hv = el ? { r: el._r, c: el._c } : null;
    if (hv ? (GX.hover && GX.hover.r === hv.r && GX.hover.c === hv.c) : !GX.hover) return;
    GX.hover = hv; mxHL();
  });
  sc.addEventListener('pointerleave', () => { if (GX.hover) { GX.hover = null; mxHL(); } });
  sc.addEventListener('contextmenu', e => {
    const el = cellOf(e);
    GX.ctx = el ? { r: el._r, c: el._c } : null;
    if (el) mxSelect(el._r, el._c, false);
  });
  sc._ctx = () => GX.ctx ? mxCellMenu(GX.ctx.r, GX.ctx.c) : [];
  sc.addEventListener('focus', () => { if (!GX.sel && GX.rows.length) mxSelect(0, 0, false); else mxFocus(); });
  sc.addEventListener('keydown', e => {
    if (e.target !== sc || e.ctrlKey || e.metaKey || e.altKey || !GX.rows.length || !GX.sel) return;
    const nr = GX.rows.length, nc = GX.cols.length, s = GX.sel, k = e.key;
    const go = (r, c) => { e.preventDefault(); mxSelect(clamp(r, 0, nr - 1), clamp(c, 0, nc - 1), true); };
    const page = Math.max(1, Math.floor((sc.clientHeight - MX_TH) / MX_CH) - 1);
    if (k === 'ArrowUp') go(s.r - 1, s.c);
    else if (k === 'ArrowDown') go(s.r + 1, s.c);
    else if (k === 'ArrowLeft') go(s.r, s.c - 1);
    else if (k === 'ArrowRight') go(s.r, s.c + 1);
    else if (k === 'Home') go(s.r, 0);
    else if (k === 'End') go(s.r, nc - 1);
    else if (k === 'PageUp') go(s.r - page, s.c);
    else if (k === 'PageDown') go(s.r + page, s.c);
    else if (k === 'Enter' || k === ' ') { e.preventDefault(); mxToggle(s.r, s.c); }
    else if (k === 'm' || k === 'M') { e.preventDefault(); mxFlag(s.r, s.c, 'muted'); }
    else if (k === 'l' || k === 'L' || k === 'F2') { e.preventDefault(); mxAskLevel(s.r, s.c); }
    else if (k === 'Delete' || k === 'Backspace') { e.preventDefault(); mxDrop(s.r, s.c); }
    else if (k === 'ContextMenu' || (e.shiftKey && k === 'F10')) { e.preventDefault(); GX.ctx = { r: s.r, c: s.c }; mxMenuAt(s.r, s.c); }
  });
}
function mxEnter() { if (GX.on) { mxWire(); mxLoad(); } }
function mxMode(grid, init) {
  GX.on = !!grid;
  lsSet('etcher.patchmode', GX.on ? 'grid' : 'tracks');
  for (const b of $$('#pbMode button')) { const on = (b.dataset.m === 'grid') === GX.on; b.classList.toggle('on', on); b.setAttribute('aria-pressed', String(on)); }
  $('.patchwrap').classList.toggle('mxon', GX.on);
  $('#mxWrap').hidden = !GX.on;
  $('#pbSub').textContent = GX.on ? MX_SUB : GX.sub;
  if (init) return;
  if (GX.on) mxEnter(); else { patchSig = ''; paintPatch(); }
}
GX.sub = $('#pbSub').textContent;
$('#pbMode').addEventListener('click', e => { const b = e.target.closest('button[data-m]'); if (b && (b.dataset.m === 'grid') !== GX.on) mxMode(b.dataset.m === 'grid'); });
{ let pm = lsGet('etcher.patchmode'); mxMode(pm === 'grid', true); }

$$('.vtab-b').forEach(b => b.onclick = () => setTab(b.dataset.t));
rove($('#topbar [role=tablist].vtabs'));
setTab(SM.tab);

$('#mAddTrack').onclick = () => addStrip('track');
$('#mAddReturn').onclick = () => addStrip('return');
