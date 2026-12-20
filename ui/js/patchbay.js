'use strict';
// Patchbay: every input against every place it can play.
/* ---- patchbay grid: every input row against every place it can play */
// A short plain name for a device, for headers and sentences.
function devLabel(name) {
  let n = String(name || '').trim();
  if (!n) return '';
  if (n === 'default') return 'Windows default';
  const own = ownLabel(n); if (own) return own;
  if (isAsio(n) || VB_TAIL.test(n)) n = splitName(n)[0];
  return n.replace(/\s*\(\d+-\s*[^)]*\)\s*$/, '').replace(/\(High Definition Audio Device\)/i, '(HD Audio)').replace(/\(Steam Streaming Speakers\)/i, '(Steam)').trim();
}
// An output worth a column: a patched pair on Etcher's sound card, or a device
// that does not already show as one of those pairs.
const outShown = n => isAsio(n) ? !PATHS || !!pathName('out', asioChans(n)) : !viaCard(n) && !byCard(n);
const PG = { m: null, cells: new Map(), tab: null, focus: null, hover: null, wired: false, bub: null };
const pgNum = g => { if (!(g > 0)) return ''; const r = Math.round(20 * Math.log10(g) * 10) / 10; return r === 0 ? '0.0' : (r > 0 ? '+' : '') + r.toFixed(1); };
const pgLv = g => g > 0 ? Math.max(0, Math.min(1, (20 * Math.log10(g) + 48) / 54)) : 0;
const pgHint = 'Enter a level in dB (-6, 0, +3). Off switches a send off (its level stays); on other wires it disconnects. Empty Enter cancels. Delete disconnects.';
function pgModel() {
  const s = SM.data && SM.data.session;
  if (!s) return null;
  const masterDev = String(s.master.to || '').replace(/^device:/, '').trim();
  const devOf = to => to === 'master' ? masterDev : String(to || '').startsWith('device:') ? to.slice(7).trim() : '';
  // Groups with no members left show nothing in Session, so they get no row
  // here either; a group's members are named in its row tip below.
  const membersOf = gid => [...s.tracks.filter(t => t.group === gid), ...s.returns.filter(r => r.group === gid)];
  const rows = [...s.tracks.map(t => ({ id: t.id, name: t.name, kind: 'track', st: t })), ...(s.groups || []).filter(g => membersOf(g.id).length).map(g => ({ id: g.id, name: g.name, kind: 'group', st: g, members: membersOf(g.id).map(x => x.name) })), ...s.returns.map(r => ({ id: r.id, name: r.name, kind: 'return', st: r }))];
  const cols = s.returns.map(r => ({ key: 'r:' + r.id, kind: 'ret', id: r.id, name: r.name, label: r.name }));
  const outs = [];
  const add = d => { if (d && !outs.includes(d)) outs.push(d); };
  (SM.devs || []).filter(d => d.flow === 'render' && outShown(d.name)).forEach(d => add(d.name));
  add(masterDev); [...s.tracks, ...s.returns, ...(s.groups || [])].forEach(x => add(devOf(x.to)));
  // Same words as the output pickers: a cable goes by its own name.
  outs.forEach((d, i) => { const cb = cableFor('render', d), lb = cb ? cableLabel(cb) : devLabel(d), rawSub = isAsio(d) ? splitName(d)[1] : cb ? 'virtual cable' : ''; const sub = rawSub && rawSub !== lb && !lb.includes(rawSub) && !rawSub.includes(lb) ? rawSub : ''; cols.push({ key: 'd:' + d, kind: 'dev', id: d, name: lb + (sub ? ` (${sub})` : ''), label: lb, first: i === 0, master: d === masterDev }); });
  for (const c of cols) c.used = rows.some(r => pgWire(r, c, devOf).g > 0);
  return { rows, cols, devOf };
}
// What one cell holds: g is the linear level, 0 for no wire. A send can also be switched off.
function pgWire(row, col, devOf) {
  const st = row.st;
  if (col.kind === 'ret') {
    if (row.kind !== 'track') return { g: 0, na: true };
    const sd = (st.sends || {})[col.id];
    return sd ? { g: sd.level, off: !!sd.off, pre: !!sd.pre } : { g: 0 };
  }
  // A grouped track or return plays through its group: its own output wire
  // does nothing (patch() refuses it), so the cell is not patchable. Its
  // sends above still are. A group's own row patches like a return's.
  if (st.group) return { g: 0, na: true };
  return { g: devOf(st.to) === col.id ? st.volume : 0 };
}
function pgPaintCell(cell) {
  if (cell._drag || cell._ed || cell._busy) return;
  const m = PG.m, row = m.rows[cell._r], col = m.cols[cell._c], w = pgWire(row, col, m.devOf);
  const lit = w.g > 0 && !w.off, txt = pgNum(w.g), where = col.kind === 'ret' ? col.name : devLabel(col.name);
  const tip = w.na ? (col.kind === 'ret' ? `${row.kind === 'group' ? 'Group' : 'Return'}: outputs only. No sending to returns.` : `${row.name} plays through its group, so this output does nothing. Patch the group's output instead.`)
    : lit ? `${row.name} to ${where}: ${txt} dB. Drag to change, click to enter.${col.kind === 'dev' ? ' Main fader.' : ''}${w.pre ? ' Before the fader.' : ''}${col.kind === 'ret' ? ' O switches it off.' : ''}`
    : w.off ? `${row.name} to ${where}: off at ${txt} dB.${w.pre ? ' Before the fader.' : ''} Click to enter a level, O switches it back on.`
    : `${row.name} to ${where}: no wire. Click to enter a level, double-click for 0 dB.`;
  const sig = [w.na, lit, w.off, !!w.pre, txt, tip].join('|');
  if (cell._sig === sig) return;
  cell._sig = sig; cell._w = w;
  cell.classList.toggle('on', lit); cell.classList.toggle('off', !!w.off); cell.classList.toggle('pre', !!w.pre); cell.classList.toggle('na', !!w.na);
  cell.style.setProperty('--lv', lit ? pgLv(w.g) : 0);
  cell.textContent = txt;
  cell.dataset.tip = tip; cell.setAttribute('aria-label', tip);
  if (PG.hover === cell) $('#mHint').textContent = tip;
}
function pgBuild(grid, m) {
  const hadFocus = grid.contains(document.activeElement);
  grid.innerHTML = ''; PG.cells.clear(); PG.tab = null;
  const g = h('div', { class: 'pgrid', role: 'grid', 'aria-rowcount': String(m.rows.length + 1), 'aria-colcount': String(m.cols.length + 1), 'aria-label': 'Patchbay', style: `grid-template-columns:168px repeat(${m.cols.length},54px)` });
  g.append(h('div', { class: 'pgx', role: 'columnheader', 'aria-rowindex': '1', 'aria-colindex': '1', text: 'From' }));
  m.cols.forEach((c, ci) => {
    const tip = c.kind === 'ret' ? `${c.name}: a return. Tracks send into it.` : `${c.name}${c.master ? ' (Main plays here)' : ''}`;
    // Vertical text clips long names with no ellipsis, so shorten in JS and
    // keep the full name on the header for assistive tech and the tip.
    const short = c.label.length > 28 ? c.label.slice(0, 27).trim() + '…' : c.label;
    g.append(h('div', { class: 'pgh' + (c.kind === 'ret' ? ' ret' : '') + (c.used ? ' used' : '') + (c.first ? ' first' : ''), role: 'columnheader', 'aria-rowindex': '1', 'aria-colindex': String(ci + 2), 'aria-label': tip, 'data-tip': tip },
      h('span', { text: short })));
  });
  m.rows.forEach((r, ri) => {
    const gap = r.kind !== 'track' && m.rows[ri - 1] && m.rows[ri - 1].kind === 'track';
    const rtip = r.kind === 'group' && r.members && r.members.length ? `${r.name}: a group with ${r.members.join(', ')}.` : `${r.name}: a ${r.kind}.`;
    g.append(h('div', { class: 'pgr' + (r.kind !== 'track' ? ' ret' : '') + (gap ? ' gap' : ''), role: 'rowheader', 'aria-rowindex': String(ri + 2), 'aria-colindex': '1', 'data-tip': rtip }, ...(r.kind === 'group' ? [icon('layers', 'i')] : []), h('b', { text: r.name })));
    m.cols.forEach((c, ci) => {
      const cell = h('div', { class: 'pc' + (c.first ? ' first' : '') + (gap ? ' gap' : ''), role: 'gridcell', tabindex: '-1', 'aria-rowindex': String(ri + 2), 'aria-colindex': String(ci + 2) });
      cell._r = ri; cell._c = ci; PG.cells.set(ri + ',' + ci, cell); g.append(cell);
    });
  });
  grid.append(g);
  // Narrow windows: shrink the columns to fit the card instead of slicing the last
  // outputs off its edge. At the 54px standard width the grid still scrolls sideways
  // inside .patch whenever even the narrowest columns cannot fit.
  const pgFit = () => {
    const avail = grid.clientWidth, n = m.cols.length;
    if (!avail || !n) return;
    const cw = 168 + n * 54 + n * 3 + 6 <= avail + 2 ? 54 : Math.max(34, Math.floor((avail - 6 - 168 - n * 3) / n));
    const cols = `168px repeat(${n},${cw}px)`;
    if (g.style.gridTemplateColumns !== cols) g.style.gridTemplateColumns = cols;
  };
  pgFit();
  if (PG.ro) PG.ro.disconnect();
  PG.ro = new ResizeObserver(() => requestAnimationFrame(pgFit));
  PG.ro.observe(grid);
  const f = PG.focus && PG.cells.get(PG.focus.r + ',' + PG.focus.c) || PG.cells.get('0,0');
  if (f) { f.tabIndex = 0; PG.tab = f; if (hadFocus) f.focus({ preventScroll: true }); }
}
// Switch a send off or on without losing its level or pre/post, like the strip switch.
function pgToggleSend(cell) {
  const m = PG.m, row = m && m.rows[cell._r], col = m && m.cols[cell._c], w = cell._w;
  if (!row || !col || col.kind !== 'ret') return;
  // Toggling a send that does not exist would invent one; O only flips a real send.
  if (!w || !(w.g > 0 || w.off)) return;
  act(row.id, { sends: { [col.id]: { off: 'toggle' } } }).then(() => paintPatch());
}
// Change one cell on the real mixer. The latest value wins, one request at a time.
function pgPush(cell, g) {
  cell._next = { g };
  if (cell._busy) return;
  cell._busy = true;
  (async () => {
    const m = PG.m, row = m.rows[cell._r], col = m.cols[cell._c];
    while (cell._next) {
      const { g } = cell._next; cell._next = null;
      try {
        const j = await sessionWrite('/app/patch/set', { from: row.id, to: col.kind === 'ret' ? col.id : 'device:' + col.id, level: g });
        if (j && j.session) { sessShown = ++sessSent; SM.data = j; }
        cell._err = false;
        if (j && j.replaced) toast(`${row.name} now goes to ${devLabel(col.name)} (was ${devLabel(j.replaced)}).`, 'ok');
      } catch (e) { if (!cell._err) { cell._err = true; toast(e.message, 'bad'); } cell._next = null; }
    }
    cell._busy = false; cell._sig = ''; paintSession(); paintPatch();
  })();
}
function pgShow(cell, g) {
  cell.classList.toggle('on', g > 0); cell.style.setProperty('--lv', pgLv(g));
  cell.textContent = pgNum(g);
}
function pgEdit(cell, first) {
  if (cell._ed || cell.classList.contains('na')) return;
  const w = cell._w || { g: 0 };
  // No inputmode="decimal": "off" has to be typeable on touch keyboards too.
  const inp = h('input', { class: 'num', value: first != null ? first : w.g > 0 ? pgNum(w.g) : '', placeholder: 'dB', 'aria-label': 'Enter a level in dB', spellcheck: 'false', autocomplete: 'off' });
  inp._at = performance.now(); cell._ed = inp; cell.textContent = ''; cell.classList.add('edit'); cell.append(inp); inp.focus();
  if (first == null) inp.select(); else inp.setSelectionRange(inp.value.length, inp.value.length);
  let done = false;
  const close = () => { done = true; cell._ed = null; cell.classList.remove('edit', 'bad'); inp.remove(); cell._sig = ''; pgPaintCell(cell); if (!document.activeElement || document.activeElement === document.body) cell.focus({ preventScroll: true }); };
  const finish = (ok, blur) => {
    if (done) return;
    const t = inp.value.trim();
    if (ok && t) {
      let g = parseLevel(t);
      // Typed levels stop where the drag stops: at or below -60 dB is off,
      // not an inaudible wire.
      if (g != null && g > 0 && 20 * Math.log10(g) <= -60) g = 0;
      if (g == null) {
        if (!blur) { cell.classList.add('bad'); $('#mHint').textContent = pgHint; return; }
        close(); toast(pgHint, 'bad'); return;
      }
      close();
      if (g > 0) pgPush(cell, g);
      else if (PG.m && PG.m.cols[cell._c].kind === 'ret') { if (!w.off && w.g > 0) pgToggleSend(cell); }
      else if (w.g > 0 || w.off) pgPush(cell, null);
      return;
    }
    close();
  };
  inp._finish = finish;
  inp.addEventListener('input', () => cell.classList.remove('bad'));
  inp.addEventListener('keydown', e => { e.stopPropagation(); if (e.key === 'Enter') { e.preventDefault(); finish(true); } else if (e.key === 'Escape') { e.preventDefault(); finish(false); } });
  inp.addEventListener('blur', () => finish(true, true));
}
function pgDrag(cell, e) {
  const w = cell._w || { g: 0 }, y0 = e.clientY;
  let y = y0, moved = false, dbv = w.g > 0 ? 20 * Math.log10(w.g) : 0;
  cell.focus({ preventScroll: true }); cell.setPointerCapture(e.pointerId);
  const bubble = () => {
    const r = cell.getBoundingClientRect();
    if (!PG.bub) { PG.bub = h('div', { class: 'pgbub' }); document.body.append(PG.bub); }
    PG.bub.style.left = (r.left + r.width / 2) + 'px'; PG.bub.style.top = r.top + 'px';
    PG.bub.textContent = pgNum(Math.pow(10, dbv / 20)) + ' dB';
  };
  // Pushes are throttled while dragging (one per ~80 ms, latest value wins in
  // pgPush) plus one final push on release, so a drag does not rewrite the
  // whole session to disk on every pointer move.
  let lastAt = 0, pushTimer = null, pending = null;
  const flushDrag = () => { pushTimer = null; if (pending == null) return; const g = pending; pending = null; lastAt = performance.now(); pgPush(cell, g); };
  const move = ev => {
    if (!moved && Math.abs(ev.clientY - y0) < 3) return;
    if (!moved) { moved = true; cell._drag = true; cell.classList.add('drag'); }
    dbv = Math.max(-60, Math.min(12, dbv + (y - ev.clientY) * (ev.shiftKey ? 0.05 : 0.25))); y = ev.clientY;
    const g = Math.pow(10, dbv / 20);
    pgShow(cell, g); bubble();
    pending = g;
    const wait = 80 - (performance.now() - lastAt);
    if (wait <= 0) flushDrag(); else if (!pushTimer) pushTimer = setTimeout(flushDrag, wait);
  };
  const up = ev => {
    if (pushTimer) { clearTimeout(pushTimer); pushTimer = null; }
    if (PG.bub) { PG.bub.remove(); PG.bub = null; }
    if (moved) { flushDrag(); cell._drag = false; cell.classList.remove('drag'); cell._sig = ''; if (!cell._busy) pgPaintCell(cell); }
    else if (ev.type === 'pointerup') pgEdit(cell);
  };
  drag(cell, move, up);
}
function pgWire0() {
  const grid = $('#patchGrid');
  const cellOf = e => e.target.closest && e.target.closest('.pc');
  grid.addEventListener('pointerdown', e => {
    const cell = cellOf(e);
    if (!cell || e.button !== 0 || e.target.closest('input') || cell.classList.contains('na')) return;
    e.preventDefault(); pgDrag(cell, e);
  });
  grid.addEventListener('dblclick', e => {
    const cell = cellOf(e);
    if (!cell || cell.classList.contains('na')) return;
    const ed = cell._ed;
    if (ed) { if (performance.now() - ed._at > 700) return; ed._finish(false); }
    pgPush(cell, 1);
  });
  grid.addEventListener('pointerover', e => { PG.hover = cellOf(e) || null; });
  grid.addEventListener('pointerleave', () => { PG.hover = null; });
  grid.addEventListener('focusin', e => {
    const cell = cellOf(e);
    if (!cell) return;
    if (PG.tab && PG.tab !== cell) PG.tab.tabIndex = -1;
    cell.tabIndex = 0; PG.tab = cell; PG.focus = { r: cell._r, c: cell._c };
  });
  grid.addEventListener('keydown', e => {
    const cell = cellOf(e);
    if (!cell || e.target !== cell) return;
    const step = { ArrowUp: [-1, 0], ArrowDown: [1, 0], ArrowLeft: [0, -1], ArrowRight: [0, 1] }[e.key];
    if (step) {
      e.preventDefault(); e.stopPropagation();
      const n = PG.cells.get((cell._r + step[0]) + ',' + (cell._c + step[1]));
      if (n) { n.focus({ preventScroll: true }); n.scrollIntoView({ block: 'nearest', inline: 'nearest' }); }
    } else if (e.key === 'Delete' || e.key === 'Backspace') {
      e.preventDefault(); e.stopPropagation();
      const w = cell._w || { g: 0 };
      if (w.g > 0 || w.off) pgPush(cell, null);
    } else if (e.key === 'Home') { e.preventDefault(); e.stopPropagation(); if (!cell.classList.contains('na')) pgPush(cell, 1); }
    else if (e.key === 'Enter' || e.key === 'F2') { e.preventDefault(); e.stopPropagation(); pgEdit(cell); }
    else if ((e.key === 'o' || e.key === 'O') && !e.ctrlKey && !e.altKey && !e.metaKey) {
      e.preventDefault(); e.stopPropagation();
      if (PG.m && PG.m.cols[cell._c].kind === 'ret' && !cell.classList.contains('na')) pgToggleSend(cell);
    }
    else if (!e.ctrlKey && !e.altKey && !e.metaKey && /^[0-9.,+-]$/.test(e.key)) { e.preventDefault(); e.stopPropagation(); pgEdit(cell, e.key); }
  });
}
async function paintPatch() {
  if (GX.on) return;
  const grid = $('#patchGrid'), m = pgModel();
  if (!m || !m.rows.length) {
    const emptySig = m ? 'empty' : 'offline|' + (SM.err || '');
    if (patchSig !== emptySig) {
      patchSig = emptySig; PG.m = null; PG.cells.clear(); grid.innerHTML = '';
      grid.append(m ? empty('lines', 'Nothing routed yet', 'Start the mixer and add tracks; every wire shows up here.') : empty('warn', "Couldn't reach the mixer", SM.err || 'Waiting for the mixer to answer.'));
    }
    return;
  }
  if (!PG.wired) { PG.wired = true; pgWire0(); }
  const sig = JSON.stringify([m.rows.map(r => [r.id, r.name, r.kind, r.members || null]), m.cols.map(c => [c.key, c.label, c.used, c.first, c.master])]);
  const busy = [...PG.cells.values()].some(c => c._ed || c._drag || c._busy);
  if (sig !== patchSig && !(busy && PG.m)) { patchSig = sig; PG.m = m; pgBuild(grid, m); }
  else if (sig === patchSig) PG.m = m;
  PG.cells.forEach(pgPaintCell);
}
