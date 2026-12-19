'use strict';
// One mixer strip.
/* ---- one strip */
// dB marks beside the meter, like Live's scale. Each sits on the fader's own curve, so a mark
// lines up with the cap and the meter at that level.
const DB_MARKS = [12, 6, 0, -6, -12, -18, -24, -36, -48, -60];
function dbScale() {
  const box = h('div', { class: 'dbs', 'aria-hidden': 'true' });
  for (const d of DB_MARKS) box.append(h('span', { class: d === 0 ? 'z' : null, text: d > 0 ? '+' + d : String(d), style: `top:calc(var(--ci) + (100% - 2 * var(--ci)) * ${(1 - gainToPos(Math.pow(10, d / 20))).toFixed(4)})` }));
  return box;
}
// Picked strips move together, like Live: each keeps its own level and takes the same change in dB.
function linkFaders(id, g, old) {
  if (!SM.multi.has(id) || !(old > 0) || !(g > 0) || !SM.data) return;
  // A group fader is its own level: it never drags its members' faders.
  if (stripKind(id) === 'group') return;
  const r = g / old, top = posToGain(1), s = SM.data.session;
  for (const oid of SM.multi) {
    if (oid === id || stripKind(oid) === 'group') continue;
    const o = stripEl(oid), x = [...s.tracks, ...s.returns].find(t => t.id === oid);
    if (!o || !x || !(x.volume > 0)) continue;
    const ng = Math.min(top, x.volume * r);
    x.volume = ng; o._fdr.set(ng); o._db.textContent = db(ng); sendSet(oid, { volume: ng });
  }
}
// Picked strips' pans and sends follow the grabbed one, like their faders:
// pan takes the same step (kept inside the ends), a send takes the same
// change in dB (its level times the grabbed send's ratio). Silent sends and
// groups are left out, as with faders.
function linkPans(id, v, old) {
  if (!SM.multi.has(id) || !SM.data || stripKind(id) === 'group') return;
  const d = Math.round((v - old) * 100) / 100;
  if (!d) return;
  const s = SM.data.session;
  for (const oid of SM.multi) {
    if (oid === id || stripKind(oid) === 'group') continue;
    const o = stripEl(oid), x = [...s.tracks, ...s.returns].find(t => t.id === oid);
    if (!o || !x) continue;
    const np = clamp((x.pan || 0) + d, -1, 1);
    if (np === (x.pan || 0)) continue;
    x.pan = np; o._pan.set(np); o._panPrev = np; sendSet(oid, { pan: np });
  }
}
function linkSends(id, rid, g, old) {
  if (!SM.multi.has(id) || !(old > 0) || !(g > 0) || !SM.data) return;
  const r = g / old, top = posToGain(1), s = SM.data.session;
  for (const oid of SM.multi) {
    if (oid === id || stripKind(oid) === 'group') continue;
    const o = stripEl(oid), x = s.tracks.find(t => t.id === oid), cur = x && (x.sends || {})[rid];
    if (!o || !cur || !(cur.level > 0)) continue;
    const ng = Math.min(top, cur.level * r);
    cur.level = ng; const k = o._sends && o._sends[rid]; if (k) k.set(ng); sendSet(oid, { sends: { [rid]: { level: ng } } });
  }
}
function stripKind(id) { const s = SM.data.session; return id === 'master' ? 'master' : s.returns.some(r => r.id === id) ? 'return' : (s.groups || []).some(g => g.id === id) ? 'group' : 'track'; }
function trackNow(id) { return SM.data && SM.data.session.tracks.find(t => t.id === id); }
function makeStrip(kind, id) {
  const el = h('div', { class: 'strip ' + kind, 'data-ctx': '' });
  el._id = id; el._kind = kind;
  // Clicking a strip selects it, like Live: its devices show under the desk.
  el.addEventListener('pointerdown', e => { if (e.button === 0 && !e.target.closest('button,input,.fader,.knob,.sbar,.sw,.menu')) setSel(id, e); });
  // Keys a knob or send bar handles itself must not also reach the document table:
  // Delete there resets the control, it must not delete the selected strip, and
  // typing a send level starting with 0 must not toggle mute on the way in.
  // Enter on a strip button must press that button, not launch the cursor slot.
  el.addEventListener('keydown', e => {
    if (!e.target.closest || e.target.matches('input,textarea')) return;
    const ctl = e.target.closest('.knob,.sbar');
    if (ctl && (['ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight', 'Home', 'Delete', 'Enter', 'F2'].includes(e.key)
      || (ctl.classList.contains('sbar') && !e.ctrlKey && !e.altKey && !e.metaKey && /^[0-9.,+-]$/.test(e.key)))) { e.stopPropagation(); return; }
    if (e.key === 'Enter' && e.target.closest('button') && !e.target.closest('.slot')) e.stopPropagation();
  });
  // Tracks and returns carry an icon: a stock one for the kind until it is changed.
  const sic = kind === 'master' ? null : h('button', { class: 'sic', type: 'button', 'aria-label': 'Icon', 'data-tip': 'Change Icon' });
  if (sic) {
    sic.addEventListener('click', e => { e.stopPropagation(); pickIcon(id); });
    sic.addEventListener('dblclick', e => e.stopPropagation());
  }
  // A held-back track says so on its name, and a click changes the delay.
  const dly = kind === 'master' ? null : h('button', { class: 'dly', type: 'button', hidden: true });
  if (dly) {
    dly.addEventListener('click', e => { e.stopPropagation(); askDelay(id, dly._ms || 0); });
    dly.addEventListener('dblclick', e => e.stopPropagation());
  }
  // A group's fold chevron hides or shows its tracks, like Live's group header.
  const fold = kind === 'group' ? h('button', { class: 'fold', type: 'button', text: '▾', 'aria-label': 'Fold group', 'data-tip': 'Hide or show this group\'s tracks' }) : null;
  if (fold) fold.onclick = e => { e.stopPropagation(); const g = (SM.data.session.groups || []).find(x => x.id === id); if (g) act(id, { collapsed: !g.collapsed }); };
  const still = kind === 'master';
  const head = h('div', { class: 'nm', draggable: still ? null : 'true' }, h('i', { class: 'dot' }), fold, sic, h('b'), dly);
  const cb = h('div', { class: 'cb', draggable: still ? null : 'true' });
  el.append(cb, head);
  head.addEventListener('dblclick', () => kind !== 'master' && renameStrip(el, head));
  // Clip slots on every strip so the rows line up: tracks hold clips, the
  // master's column fires scenes, returns keep the space empty.
  el._slots = h('div', { class: 'slots', role: kind === 'master' ? 'group' : 'list', 'aria-label': kind === 'master' ? 'Scenes' : 'Clips' });
  el._slots.addEventListener('scroll', () => syncSlotScroll(el._slots), { passive: true });
  el._cstop = h('button', { class: 'cstop', type: 'button' }, icon('stop'), kind === 'master' ? h('span', { text: 'Stop all' }) : null);
  if (kind === 'master') {
    el._cstop.dataset.tip = 'Stop All Clips';
    el._cstop.onclick = () => clipApi('/app/clips/stop', {});
  } else if (kind === 'track') {
    el._cstop.dataset.tip = 'Stop Clips';
    el._cstop.setAttribute('aria-label', 'Stop clip');
    el._cstop.onclick = () => clipApi('/app/clips/stop', { track: id });
  }
  el._sgrip = h('i', { class: 'sgrip', role: 'separator', 'aria-orientation': 'horizontal', 'aria-label': 'Drag to change the height of the clip rows', tabindex: '0', 'data-tip': 'Drag to show more or fewer clip rows. Double-click fits them again.' });
  el.append(el._slots, el._sgrip, el._cstop);
  if (kind === 'track') {
    el._from = Select({ options: [], value: '', placeholder: 'No Input', search: true, onChange: v => {
      const t = trackNow(id);
      if (t && t.kind === 'midi') act(id, { midi_from: v }); else pickAudio(id, 'from', v, el._from, kind);
    } });
    el._input = Select({ options: [], value: '', onChange: v => {
      const t = trackNow(id);
      if (t && t.kind === 'midi') act(id, { midi_channel: +v }); else act(id, { input: v });
    } });
    el._mon = h('button', { class: 'mon', type: 'button', text: 'IN', 'data-tip': 'Monitor: play this sound. Off keeps it silent but it still records.' });
    el._mon.onclick = () => act(id, { monitor: 'toggle' });
    // One wrapper for both routing rows, so In/Out shows or hides them together.
    el._fromLab = h('div', { class: 'lab', text: 'Audio From' });
    el._io = h('div', { class: 'iob' }, el._fromLab, el._from, h('div', { class: 'io' }, el._input, el._mon));
  } else {
    // Same height as a track's input rows, so every "Audio to" sits on one line, as in Live.
    el._io = h('div', { class: 'iosp iob' }, h('div', { class: 'lab', text: '.' }), h('div', { class: 'sel-b' }), h('div', { class: 'io' }, h('div', { class: 'sel-b' }), h('div', { class: 'mon' })));
  }
  el.append(el._io);
  el._to = Select({ options: [], value: '', onChange: v => pickAudio(id, 'to', v, el._to, kind) });
  el._io.append(h('div', { class: 'lab', text: 'Audio To' }), el._to, h('div', { class: 'gr', 'data-tip': 'How much the compressor or gate is turning it down' }, h('i')));
  el._knobs = h('div', { class: 'knobs' });
  el._pan = knob({ label: 'Pan', aria: 'Pan', def: 0, bipolar: true, toPos: v => (v + 1) / 2, fromPos: p => Math.round((p * 2 - 1) * 100) / 100, text: panText, editHint: 'enter a pan position', editBad: 'Enter a pan position (C, 25L, 25R, -25 to 25).', parse: t => { const s = String(t).trim().toUpperCase().replace(/\s+/g, ''); if (s === 'C') return 0; const m = /^(-?\d+(?:[.,]\d+)?)([LR])?$/.exec(s); if (!m) return null; const n = parseNum(m[1]); if (n == null) return null; if (m[2]) return clamp((m[2] === 'L' ? -1 : 1) * Math.abs(n) / 50, -1, 1); return Math.abs(n) > 1 ? clamp(n / 50, -1, 1) : clamp(n, -1, 1); }, onInput: v => { const old = el._panPrev === undefined ? ((trackNow(id) || {}).pan || 0) : el._panPrev; el._panPrev = v; sendSet(id, { pan: v }); linkPans(id, v, old); } });
  el._pan._ctx = () => [{ label: 'Centre', run: () => act(id, { pan: 0 }) }];
  // Sends live in their own handle inside the knobs block; pan stays out of it, so hiding the sends keeps pan.
  el._snds = h('div', { class: 'snds' });
  el._knobs.append(el._snds, el._pan);
  el._fdr = fader((g, old) => { el._db.textContent = db(g); sendSet(id, { volume: g }); linkFaders(id, g, old); });
  el._vm = h('div', { class: 'vm' }, vmCanvas());
  el._db = h('button', { class: 'dbv num', type: 'button', 'data-tip': 'Click to enter a level' });
  el._db.onclick = () => typeLevel(el._db, id);
  // Highest level reached, like Live's peak box above the meter. Click resets this one, Alt-click or Ctrl-click resets every strip.
  el._pk = h('button', { class: 'pk num', type: 'button', text: '-inf', 'aria-label': 'Highest level reached', 'data-tip': 'Highest level so far. Click to reset it. Alt-click resets every track.' });
  el._pk.onclick = e => resetPeaks(e.altKey || e.ctrlKey ? null : id);
  el.append(el._knobs, h('div', { class: 'mixb' }, h('div', { class: 'fdr' }, el._fdr, el._pk, el._vm, dbScale()), el._db));
  el._act = h('button', { class: 'tb act', type: 'button', 'data-tip': 'On or off (mute). Key 0 does the selected tracks.' });
  el._act.onclick = () => act(id, { mute: 'toggle' });
  el._arm = h('button', { class: 'tb arm', type: 'button', 'aria-label': 'Arm for recording', 'data-tip': 'Arm for recording. Key C does the selected tracks.' }, h('i', { class: 'rd' }), h('span', { class: 'rt' }));
  el._arm.onclick = () => act(id, { arm: 'toggle' });
  const btns = h('div', { class: 'btns' + (kind === 'master' ? ' two' : '') }, el._act);
  if (kind !== 'master') {
    el._solo = h('button', { class: 'tb solo', type: 'button', text: 'S', 'data-tip': soloTip() });
    el._solo.onclick = e => soloClick(id, !!S.solo_exclusive !== (e.ctrlKey || e.metaKey));
    btns.append(el._solo);
  }
  btns.append(el._arm);
  el._head = head;
  // Header nodes paintStrip used to re-query on every repaint.
  el._dot = head.querySelector('.dot'); el._nmB = head.querySelector('b');
  el._sic = sic; el._dly = dly; el._fold = fold; el._rt = el._arm.querySelector('.rt');
  el.append(btns);
  el._ctx = () => stripMenu(el);
  if (kind !== 'master') stripGrip(el);
  slotGrip(el);
  // Drag a strip by its colour bar or name to move it. A group drags the
  // same way: the drop on a track calls session/move with the group id,
  // which moves the whole block in one edit.
  for (const g of [cb, head]) g.addEventListener('dragstart', e => { e.dataTransfer.setData('text/etcher-strip', id); e.dataTransfer.effectAllowed = 'move'; el.classList.add('dragging'); SM.dragKind = kind; });
  el.addEventListener('dragend', () => { el.classList.remove('dragging'); SM.dragKind = null; });
  el.addEventListener('dragover', e => { if (kind !== 'master' && kind !== 'group' && (SM.dragKind === kind || (SM.dragKind === 'group' && kind === 'track'))) { e.preventDefault(); el.classList.add('drop'); } });
  el.addEventListener('dragleave', () => el.classList.remove('drop'));
  el.addEventListener('drop', e => {
    el.classList.remove('drop');
    if (kind === 'group') return;
    const from = e.dataTransfer.getData('text/etcher-strip');
    if (!from || from === id) return;
    e.preventDefault();
    const s = SM.data.session, list = kind === 'track' ? s.tracks : s.returns, ti = list.findIndex(x => x.id === id);
    if (ti < 0) return;
    // Left half lands before this strip, right half after it, so either end
    // of the lane is a drop target. The server counts from the list with the
    // dragged strip already out of it, hence the step back when moving down.
    const r = el.getBoundingClientRect(), ins = ti + (e.clientX > r.left + r.width / 2 ? 1 : 0);
    if ((s.groups || []).some(g => g.id === from)) {
      // A group lands as one block: the server wants its place among the non-members.
      moveStrip(from, list.slice(0, ins).filter(x => x.group !== from).length);
    } else {
      const fi = list.findIndex(x => x.id === from);
      moveStrip(from, fi >= 0 && fi < ins ? ins - 1 : ins);
    }
  });
  // An effect or plugin dragged from the Browser lands on this strip, like dropping a device on a Live track.
  el.addEventListener('dragover', e => { if (PL.drag) { e.preventDefault(); e.dataTransfer.dropEffect = 'copy'; el.classList.add('drop'); } });
  el.addEventListener('drop', e => { if (!PL.drag) return; e.preventDefault(); el.classList.remove('drop'); const it = PL.drag; PL.drag = null; addFx(it, id); });
  // The effort bar, like Live's per-track meter: how much of one block's real time this strip's effects took.
  el._perf = h('div', { class: 'perf', 'data-tip': 'Effort: CPU use for this track' }, h('i'));
  el.append(el._perf);
  return el;
}
// Strip width: drag the right edge. Least is the standard width, most about three times that. It is saved with the strip.
const STRIP_W = { track: 120, return: 120, group: 120 }, WIDE_AT = 150;
function stripWidth(el, w) {
  // A saved width under the standard size (younger than the 120px standard) sits at the
  // standard; a wider saved width is kept exactly. The session file is never rewritten here.
  const ew = w > (STRIP_W[el._kind] || 92) ? w : 0;
  const set = (k, v) => v == null ? el.style.removeProperty(k) : el.style.setProperty(k, v);
  set('flex', ew ? 'none' : null); set('width', ew ? ew + 'px' : null); set('min-width', ew ? ew + 'px' : null); set('max-width', ew ? ew + 'px' : null);
  el.classList.toggle('wide', ew >= WIDE_AT);
}
function stripGrip(el) {
  const g = h('i', { class: 'rsz', role: 'separator', 'aria-orientation': 'vertical', 'aria-label': 'Drag to change the width', 'data-tip': 'Drag to resize. Alt-drag for free sizing. Double-click to reset.' });
  el.append(g);
  const preview = w => {
    const wasWide = el.classList.contains('wide');
    stripWidth(el, w);
    if (wasWide !== el.classList.contains('wide')) paintSession(true);
  };
  const save = async w => {
    if (w === el._wd) return;
    if (!await act(el._id, { width: w }) && !el._rz) {
      el._wd = undefined;
      paintSession(true);
    }
  };
  g.addEventListener('pointerdown', e => {
    if (e.button !== 0 || !e.isPrimary || el._rz) return;
    e.preventDefault(); e.stopPropagation(); try { g.setPointerCapture(e.pointerId); } catch (_) { /* synthetic or already released */ }
    const min = STRIP_W[el._kind], max = min * 3, x0 = e.clientX, w0 = el.getBoundingClientRect().width, dir = el._kind === 'return' ? -1 : 1;
    let w = w0, raf = 0, nextX = x0, moved = false;
    el._rz = true; el.classList.add('rszing'); document.body.classList.add('rs-x');
    const apply = () => {
      raf = 0;
      w = Math.round(clamp((w0 + (nextX - x0) * dir - min) / (max - min)) * (max - min) + min);
      let best = null;
      if (!ev0.altKey) {
        const pts = [min, min * 1.5, min * 2, min * 2.5, max].map(Math.round);
        $$('#v-mixer .strip').forEach(o => { if (o !== el && o._kind !== 'master') pts.push(Math.round(o.getBoundingClientRect().width)); });
        for (const p of pts) if (p >= min && p <= max && Math.abs(p - w) <= 10 && (best == null || Math.abs(p - w) < Math.abs(best - w))) best = p;
        if (best != null) w = best;
      }
      el.classList.toggle('snap', best != null);
      preview(w);
    };
    let ev0 = e;
    const move = ev => {
      moved ||= Math.abs(ev.clientX - x0) > 2;
      if (!moved) return;
      ev0 = ev;
      nextX = ev.clientX;
      if (!raf) raf = requestAnimationFrame(apply);
    };
    const up = ev => {
      if (ev.type === 'pointerup') move(ev);
      if (raf) {
        cancelAnimationFrame(raf);
        if (ev.type === 'pointerup') apply();
      }
      el.classList.remove('snap');
      el._rz = false; el.classList.remove('rszing'); document.body.classList.remove('rs-x');
      if (ev.type !== 'pointerup') {
        el._wd = undefined;
        paintSession(true);
        return;
      }
      if (moved) save(w <= min ? 0 : w);
    };
    drag(g, move, up);
  });
  g.addEventListener('dblclick', e => {
    e.stopPropagation();
    el._rz = true;
    preview(0);
    el._rz = false;
    save(0);
  });
}
// Clip rows: drag the line under the slots to trade height with the rest of the strip.
// Every strip shares the one height, so the scene rows stay lined up.
const SLOT_H = { min: 54, max: 600 };
function slotsSize(v, save) {
  const vm = $('#v-mixer');
  const on = v != null;
  if (on) vm.style.setProperty('--slots-h', Math.round(clamp(v, SLOT_H.min, SLOT_H.max)) + 'px');
  else vm.style.removeProperty('--slots-h');
  vm.classList.toggle('slotsz', on);
  $$('#v-mixer .sgrip').forEach(g => g.setAttribute('aria-valuenow', on ? vm.style.getPropertyValue('--slots-h').replace('px', '') : ''));
  if (save) lsSet('etch.slotH', on ? vm.style.getPropertyValue('--slots-h').replace('px', '') : '');
}
function slotGrip(el) {
  const g = el._sgrip, slots = el._slots;
  const now = () => Math.round(slots.getBoundingClientRect().height);
  g.addEventListener('pointerdown', e => {
    if (e.button !== 0 || !e.isPrimary) return;
    e.preventDefault(); e.stopPropagation(); try { g.setPointerCapture(e.pointerId); } catch (_) { /* synthetic or already released */ }
    const y0 = e.clientY, h0 = now();
    const original = $('#v-mixer').style.getPropertyValue('--slots-h');
    document.body.classList.add('rs-y');
    let raf = 0, ny = y0;
    const apply = () => { raf = 0; slotsSize(h0 + ny - y0); };
    drag(g, ev => { ny = ev.clientY; if (!raf) raf = requestAnimationFrame(apply); }, ev => {
      if (raf) cancelAnimationFrame(raf);
      document.body.classList.remove('rs-y');
      if (ev.type !== 'pointerup') slotsSize(original ? parseFloat(original) : null);
      else if (ev.clientY !== y0 || ny !== y0) slotsSize(h0 + ev.clientY - y0, true);
    });
  });
  g.addEventListener('dblclick', e => { e.stopPropagation(); slotsSize(null, true); });
  g.addEventListener('keydown', e => {
    const d = { ArrowDown: 16, ArrowUp: -16, PageDown: 64, PageUp: -64 }[e.key];
    if (d) { e.preventDefault(); e.stopPropagation(); slotsSize(now() + d, true); }
    else if (e.key === 'Home') { e.preventDefault(); e.stopPropagation(); slotsSize(null, true); }
  });
}
// A Gate or Repeat clip sounds only while held (clips.js), so a press whose
// release never lands in the page sticks on: releasing Enter after focus has
// moved, or alt-tabbing mid-hold. Track held gate clips here and release them
// on focus loss; ordinary releases untrack without releasing twice.
const heldGates = new Set();
function gateSlotOf(t) {
  const b = t && t.closest && t.closest('.slot');
  if (!b || b._i == null) return null;
  const strip = b.closest('.strip');
  if (!strip || !strip._id || typeof clipAt !== 'function') return null;
  const c = clipAt(strip._id, b._i);
  return c && (c.mode === 'gate' || c.mode === 'repeat') ? strip._id + '|' + b._i : null;
}
function releaseHeldGates() {
  for (const k of [...heldGates]) {
    heldGates.delete(k);
    if (typeof slotPress !== 'function') continue;
    const sep = k.lastIndexOf('|');
    slotPress(k.slice(0, sep), +k.slice(sep + 1), false);
  }
}
document.addEventListener('keydown', e => {
  if (e.repeat || (e.key !== 'Enter' && e.key !== ' ')) return;
  const k = gateSlotOf(e.target); if (k) heldGates.add(k);
});
document.addEventListener('pointerdown', e => {
  if (e.button !== 0) return;
  const k = gateSlotOf(e.target); if (k) heldGates.add(k);
});
document.addEventListener('keyup', e => {
  if (e.key !== 'Enter' && e.key !== ' ') return;
  const k = gateSlotOf(e.target); if (k) heldGates.delete(k);
});
for (const ev of ['pointerup', 'pointercancel', 'lostpointercapture'])
  document.addEventListener(ev, e => { const k = gateSlotOf(e.target); if (k) heldGates.delete(k); });
document.addEventListener('focusout', e => {
  const k = gateSlotOf(e.target);
  if (!k || !heldGates.has(k)) return;
  heldGates.delete(k);
  if (typeof slotPress === 'function') { const sep = k.lastIndexOf('|'); slotPress(k.slice(0, sep), +k.slice(sep + 1), false); }
});
addEventListener('blur', releaseHeldGates);
document.addEventListener('visibilitychange', () => { if (document.hidden) releaseHeldGates(); });
// A height picked last time comes back with the page.
(() => { const v = +(lsGet('etch.slotH') || 0); if (v) slotsSize(v); })();
// The mixer repaints every second, so attributes are only written when they change.
function setAttr(el, k, v) { if (el.getAttribute(k) !== v) v == null ? el.removeAttribute(k) : el.setAttribute(k, v); }
function paintStrip(el, s, idx, live) {
  const d = SM.data, kind = el._kind, id = s.id;
  if (kind !== 'master' && !el._rz && el._wd !== (s.width | 0)) { el._wd = s.width | 0; stripWidth(el, el._wd); }
  const cv = colCss(s.color) || `var(--${kind === 'master' ? 'mauve' : kind === 'return' ? 'teal' : COLORS[idx % COLORS.length]})`;
  if (el.style.getPropertyValue('--c') !== cv) el.style.setProperty('--c', cv);
  const name = kind === 'master' ? 'Main' : s.name;
  if (el._nmB && el._nmB.textContent !== name) el._nmB.textContent = name;
  const sic = el._sic;
  if (sic) { const ic = stripIcon(s, kind); if (sic._ic !== ic) { sic._ic = ic; const g = icon(ic, 'i'); g.setAttribute('viewBox', '-10 -10 44 44'); sic.replaceChildren(g); } }
  const dly = el._dly;
  if (dly) {
    const ms = Math.round((s.delay_ms || 0) * 10) / 10;
    if (dly._ms !== ms) {
      dly._ms = ms; dly.hidden = !(ms > 0);
      dly.textContent = ms > 0 ? `+${ms >= 10 ? Math.round(ms) : ms} ms` : '';
      setAttr(dly, 'data-tip', ms > 0 ? `Held back ${ms} ms. Click to change it.` : null);
      setAttr(dly, 'aria-label', ms > 0 ? `Track delay ${ms} ms` : null);
    }
  }
  // Switching a track on or off redraws its meter at once, even while no readings are coming in.
  if (el.classList.contains('muted') !== !!s.mute) { el.classList.toggle('muted', !!s.mute); if (typeof meterKick === 'function') meterKick(); }
  el.classList.toggle('sel', SM.sel === id);
  el.classList.toggle('msel', SM.multi.has(id));
  const L = live[id];
  const midiTrack = s.kind === 'midi';
  if (midiTrack) loadMidiPorts();
  const fromV = midiTrack ? (s.midi_from || '') : fromValue(s), inV = midiTrack ? String(s.midi_channel || 0) : (s.input || '');
  // MIDI ports land async and loadMidiPorts does not bump optsVer (devpics.js),
  // so a changed port list must rebuild this strip's pick lists on its own.
  const portsSig = midiTrack ? ((typeof MIDI_PORTS !== 'undefined' ? MIDI_PORTS : null) || []).join('|') : '';
  if (el._optsVer !== SM.optsVer || el._portsSig !== portsSig || el._fromV !== fromV || el._toV !== s.to || el._inV !== inV) {
    el._optsVer = SM.optsVer; el._portsSig = portsSig; el._fromV = fromV; el._toV = s.to; el._inV = inV;
    if (el._from) {
      el._from.setOptions(midiTrack ? midiFromOptions(s) : fromOptions(s));
      el._input.setOptions(midiTrack ? MIDI_CHANNELS : inputOptions(s));
    }
    el._to.setOptions(toOptions(kind, s.to, id));
  }
  if (el._from) {
    el._from.set(fromV); el._input.set(inV);
    el._fromLab.textContent = midiTrack ? 'MIDI From' : 'Audio From';
    const mt = s.monitor !== false ? 'IN' : 'OFF';
    el._mon.classList.toggle('on', s.monitor !== false); if (el._mon.textContent !== mt) el._mon.textContent = mt;
    setAttr(el._mon, 'aria-pressed', String(s.monitor !== false));
  }
  el._to.set(s.to);
  // A pick list narrower than its name ellipsises the words; carry the full name as its
  // tip (and status-line text) whenever the words are actually cut, like the name header.
  for (const sel of [el._from, el._input, el._to]) {
    if (!sel) continue;
    const sp = sel.querySelector('span');
    setAttr(sel, 'data-tip', sp && sp.scrollWidth > sp.clientWidth + 1 ? sp.textContent : null);
  }
  el._fdr.set(s.volume);
  setAttr(el._fdr, 'aria-label', name + ' volume');
  if (!el._fdr._drag && document.activeElement !== el._db) el._db.textContent = db(s.volume);
  el._pan.set(s.pan || 0);
  if (!el._pan._drag) el._panPrev = s.pan || 0;
  // Send knobs, one per return, lettered like Ableton's.
  if (kind === 'track') {
    const wide = el.classList.contains('wide'), rs = d.session.returns, rsig = rs.map(r => r.id).join(',') + (wide ? '|knobs' : '');
    if (el._rsig !== rsig) {
      el._rsig = rsig; el._snds.innerHTML = ''; el._sends = {};
      // Wide: the knobs sit three across and the block is as tall as the bars were, so every strip lines up.
      const host = wide ? h('div', { class: 'sg' }) : el._snds;
      rs.forEach((r, i) => {
        // Wide enough: round knobs like Live's. Otherwise the thin bars.
        const k = (wide ? knob : sendBar)({ label: letter(i), aria: `Send to ${r.name}`, labelTip: `Send to ${r.name}. Click to switch it off or on.`, def: 1, toPos: gainToPos, fromPos: posToGain, parse: parseLevel, text: g => g <= 0 ? '-inf' : db(g).replace(' dB', ''), onInput: g => { const pv = el._sendPrev || (el._sendPrev = {}); const old = pv[r.id] === undefined ? ((((trackNow(id) || {}).sends || {})[r.id] || {}).level || 0) : pv[r.id]; pv[r.id] = g; sendSet(id, { sends: { [r.id]: { level: g } } }); linkSends(id, r.id, g, old); }, onLabel: () => act(id, { sends: { [r.id]: { off: 'toggle' } } }) });
        k._ctx = () => { const sd = (SM.data.session.tracks.find(t => t.id === id) || {}).sends || {}, x = sd[r.id] || {}; return [
          { label: x.pre ? 'Take it after the fader' : 'Take it before the fader', run: () => act(id, { sends: { [r.id]: { pre: !x.pre } } }) },
          { label: x.off ? 'Switch this send on' : 'Switch this send off', run: () => act(id, { sends: { [r.id]: { off: 'toggle' } } }) },
          { label: 'Reset to 0 dB', run: () => act(id, { sends: { [r.id]: { level: 1 } } }) },
          { label: 'Remove this send', run: () => act(id, { sends: { [r.id]: null } }) }]; };
        el._sends[r.id] = k; host.append(k);
      });
      if (wide && rs.length) el._snds.append(host);
    }
    d.session.returns.forEach(r => {
      const k = el._sends[r.id], x = (s.sends || {})[r.id] || { level: 0 };
      k.set(x.level || 0); k.classList.toggle('off', !!x.off); k.classList.toggle('pre', !!x.pre);
      if (!k._drag) (el._sendPrev || (el._sendPrev = {}))[r.id] = x.level || 0;
      const kl = k.querySelector('.kl'), lt = letter(d.session.returns.indexOf(r));
      if (kl.textContent !== lt) kl.textContent = lt;
      setAttr(k, 'data-tip', x.pre ? `Send to ${r.name}, taken before the fader` : null);
    });
  } else if (!el._knobs.contains(el._pan)) el._knobs.append(el._pan);
  // The meters, held peak and gain reduction are drawn every frame by meterFrame.
  paintPk(el);
  const fold = el._fold;
  if (fold) { const ch = s.collapsed ? '▸' : '▾'; if (fold.textContent !== ch) fold.textContent = ch; setAttr(fold, 'aria-label', s.collapsed ? 'Unfold group' : 'Fold group'); }
  const at = kind === 'master' ? 'M' : kind === 'return' ? letter(idx) : kind === 'group' ? 'G' + (idx + 1) : String(idx + 1);
  if (el._act.textContent !== at) el._act.textContent = at;
  el._act.classList.toggle('on', !s.mute);
  setAttr(el._act, 'aria-pressed', String(!s.mute));
  setAttr(el._act, 'data-tip', (s.mute ? 'Off. Click to turn it on.' : 'On. Click to mute.') + (kind === 'master' ? '' : ' Key 0 does the selected tracks.'));
  // In cue mode S listens on the headphones instead of silencing Main (soloTip says so too).
  if (el._solo) { el._solo.classList.toggle('on', !!s.solo); el._solo.classList.toggle('cue', !!S.cue_device); setAttr(el._solo, 'aria-pressed', String(!!s.solo)); setAttr(el._solo, 'data-tip', soloTip()); }
  el._arm.classList.toggle('on', !!s.arm); setAttr(el._arm, 'aria-pressed', String(!!s.arm));
  // What the strip is doing shows in the dot by its name, and in words on the name's tip, as in Live.
  const rec = L && L.rec != null;
  let why = '', cls = '';
  if (rec) { why = `Recording, ${fmtLen(L.rec)}`; cls = 'rec'; }
  else if (kind === 'track' && !s.from) { why = 'Select where its sound comes from.'; cls = 'warn'; }
  else if (!d.running) why = s.mute ? 'Off' : 'Ready';
  else if (L) { why = L.detail || (L.state === 'live' ? 'Playing' : L.state === 'waiting' ? 'Waiting for sound' : L.state === 'error' ? 'Not working' : 'Off'); cls = L.state === 'live' ? 'on' : L.state === 'error' ? 'bad' : L.state === 'waiting' ? 'warn' : ''; }
  else why = s.mute ? 'Off' : 'Ready';
  const dot = el._dot, dc = 'dot' + (cls ? ' ' + cls : '');
  if (dot && dot.className !== dc) dot.className = dc;
  const tip = `${name}: ${why}`;
  if (el._head.dataset.tip !== tip) { el._head.dataset.tip = tip; el._head.setAttribute('aria-label', tip); }
  el._arm.classList.toggle('rec', !!rec);
  const rt = rec ? fmtLen(L.rec) : '';
  if (el._rt && el._rt.textContent !== rt) el._rt.textContent = rt;
  setAttr(el._arm, 'data-tip', rec ? why : (s.arm ? 'Armed. Click to disarm.' : 'Arm for recording.') + ' Key C does the selected tracks.');
  paintSlots(el, s, L);
}
const fmtLen = s => `${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, '0')}`;
const soloTip = () => (S.solo_exclusive ? 'Solo: only this. Ctrl-click adds more.' : 'Solo: add this. Ctrl-click: only this.') + ' Key S: selected tracks.' + (S.cue_device ? ' To Cue output.' : '');
// Solo. Alone: unsolo every other track, return and group first, then solo this one (on stays on).
async function soloClick(id, alone) {
  const ses = SM.data && SM.data.session;
  if (!alone || !ses) return act(id, { solo: 'toggle' });
  const me = [...(ses.tracks || []), ...(ses.returns || []), ...(ses.groups || [])].find(s => s.id === id);
  const others = [...(ses.tracks || []), ...(ses.returns || []), ...(ses.groups || [])].filter(s => s.id !== id && s.solo);
  if (me && me.solo && !others.length) return act(id, { solo: false });
  // One request, so the whole solo change is one undo step.
  return act(id, { solo: true, solo_alone: true });
}
// Key S goes through the solo logic here, not keys.js selToggle: with
// Exclusive Solo on it must isolate like the solo button, and either way the
// selected strips are set one after another with plain values read fresh, so
// concurrent toggles cannot race each other. Exclusive on: all selected
// already solo (and none outside) turns them off; otherwise the first
// selected solos alone and the rest of the selection follows after it lands.
function selSoloKey(e) {
  if (e.repeat || e.ctrlKey || e.metaKey || e.altKey || e.shiftKey || e.code !== 'KeyS' || e.defaultPrevented) return;
  if (typeof S === 'undefined' || !S || !SM.data || SM.tab !== 'session') return;
  if (typeof BUBBLE !== 'undefined' && BUBBLE) return;
  if (typeof POPUP !== 'undefined' && POPUP) return;
  if (typeof typingIn === 'function' && typingIn(e.target)) return;
  if (typeof dialogUp === 'function' && dialogUp()) return;
  if (e.target.closest && e.target.closest('#browser,#prefs,#devBody,#clipArea,#patchArea')) return;
  if (typeof mixerOn === 'function' && !mixerOn()) return;
  if (typeof sessionOn === 'function' && !sessionOn()) return;
  if (!soloSelected()) return;
  e.preventDefault(); e.stopPropagation();
}
// The selection's solo change itself, shared with the keys table's S row
// (keys.js) so the command palette reaches the same logic. False: nothing to solo.
function soloSelected() {
  const els = (typeof selIds === 'function' ? selIds(true) : []).map(id => typeof stripEl === 'function' ? stripEl(id) : null).filter(el => el && el._solo);
  if (!els.length) return false;
  if (typeof closeMenu === 'function') closeMenu();
  const soloOf = id => { const s = SM.data.session; return [...(s.tracks || []), ...(s.returns || []), ...(s.groups || [])].find(x => x.id === id); };
  const seq = async steps => { for (const fn of steps) await fn(); };
  if (S.solo_exclusive) {
    const all = [...(SM.data.session.tracks || []), ...(SM.data.session.returns || []), ...(SM.data.session.groups || [])];
    const wasSolo = new Set(all.filter(x => x.solo).map(x => x.id));
    const picked = new Set(els.map(el => el._id));
    if (els.every(el => wasSolo.has(el._id)) && ![...wasSolo].some(id => !picked.has(id)))
      seq(els.map(el => () => act(el._id, { solo: false })));
    else
      seq([() => act(els[0]._id, { solo: true, solo_alone: true }), ...els.slice(1).map(el => () => act(el._id, { solo: true }))]);
    return true;
  }
  // Toggle each selected strip on its own, reading it fresh before its turn:
  // concurrent "toggle" requests could otherwise land on a stale copy.
  seq(els.map(el => async () => { const cur = soloOf(el._id); if (cur) await act(el._id, { solo: !cur.solo }); }));
  return true;
}
document.addEventListener('keydown', selSoloKey, true);
function paintPk(el) {
  const v = SM.peak[el._id] || 0, x = v > 0 ? 20 * Math.log10(v) : null;
  const t = x == null ? '-inf' : Math.abs(x) < 0.05 ? '0.0' : (x > 0 ? '+' : '') + x.toFixed(1);
  if (el._pk.textContent !== t) el._pk.textContent = t;
  el._pk.classList.toggle('hot', v >= 1);
}
// Clicking the peak number clears it and drops the meter's held peak line with it.
function resetPeaks(id) {
  if (id) delete SM.peak[id]; else SM.peak = {};
  $$('.sess .strip').forEach(el => { if (!id || el._id === id) { if (el._mt) el._mt.hv = [0, 0]; } paintPk(el); });
  if (typeof meterKick === 'function') meterKick();
}
