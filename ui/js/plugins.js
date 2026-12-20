'use strict';
// The plug-in browser list.
/* Plugins: Live's browser list. Etcher's own effects and every installed plugin; double-click one or drag it onto a track. */
const PL_GROUPS = { Voice: 'For your voice', Fun: 'Voice changers and sound toys', Tools: 'Tools' };
// The most search hits shown at once: the plugin_cap setting (200 until settings load).
const plCap = () => sNum('plugin_cap', 200, 10, 2000);
const PL = { data: null, err: null, q: '', open: new Set(['fx', 'inst', 'plug']), cur: null, sig: '', drag: null, items: new Map() };
try { const o = JSON.parse(lsGet('etcher.browser.plOpen') || 'null'); if (Array.isArray(o)) PL.open = new Set(o); } catch (e) {}
// Favourites: the plug-ins and effects kept at the top of the browser, like Live's collections.
const PL_FAV = new Set(String(lsGet('etcher.browser.fav') || '').split('\n').filter(Boolean));
const plFav = it => PL_FAV.has(it.key);
function plToggleFav(it) {
  if (PL_FAV.has(it.key)) PL_FAV.delete(it.key); else PL_FAV.add(it.key);
  lsSet('etcher.browser.fav', [...PL_FAV].join('\n'));
  paintPl();
}
const plScanning = () => !!(PL.data && (PL.data.scanning || (PL.data.vst2 || {}).scanning));
async function loadPl() {
  try { PL.data = await api('/app/plugins'); PL.err = null; } catch (e) { PL.err = e.message; }
  paintPl();
}
function plItems() {
  const d = PL.data || {}, kinds = (FX.data && FX.data.kinds) || [];
  const fx = kinds.map(k => ({ key: 'k:' + k.id, t: 'fx', name: k.name, tip: k.about, grp: PL_GROUPS[k.group] || k.group || 'Other', add: { kind: k.id, on: true, params: {} } }));
  const cat = c => String(c || '').split('|').filter(x => x && x !== 'Fx').join(', ');
  const v3 = (d.plugins || []).map(p => ({ key: 'p:' + p.uid, t: 'vst3', name: p.name, vendor: p.vendor || '', sub: cat(p.category), inst: /instrument|synth/i.test(p.category || ''), add: { kind: 'plugin', uid: p.uid, name: p.name, on: true } }));
  const v2 = ((d.vst2 || {}).plugins || []).map(p => ({ key: 'v2:' + p.uid + ':' + p.path, t: 'vst2', name: p.name, vendor: p.vendor || '', sub: 'VST2', inst: !!p.instrument, add: { kind: 'vst2', uid: String(p.uid), path: p.path, name: p.name, on: true } }));
  const all = [...v3, ...v2].sort((a, b) => a.name.localeCompare(b.name, undefined, { sensitivity: 'base' }));
  // Instruments get their own folder, the way Live keeps them apart from audio effects.
  return { fx, plugs: all.filter(p => !p.inst), inst: all.filter(p => p.inst) };
}
// The rows on screen: folders and, inside open folders only, their items. Searching shows a flat list instead.
function plRows() {
  const { fx, plugs, inst } = plItems(), rows = [];
  PL.items = new Map([...fx, ...inst, ...plugs].map(x => [x.key, x]));
  const words = PL.q.trim().toLowerCase().split(/\s+/).filter(Boolean);
  if (words.length) {
    const hit = it => { const s = `${it.name} ${it.vendor || ''} ${it.sub || ''} ${it.grp || ''}`.toLowerCase(); return words.every(w => s.includes(w)); };
    const lists = [['Etcher effects', fx.filter(hit)], ['Instruments', inst.filter(hit)], ['Plug-ins', plugs.filter(hit)]];
    const total = lists.reduce((n, [, l]) => n + l.length, 0);
    const cap = plCap();
    let left = cap;
    for (const [title, list] of lists) {
      if (!list.length) continue;
      rows.push({ note: `${title} (${list.length})` });
      list.slice(0, left).forEach(it => rows.push({ d: 0, it, flat: true }));
      left -= Math.min(list.length, left);
    }
    if (total > cap) rows.push({ note: `${total - cap} more. Enter more letters to narrow it.` });
    return rows;
  }
  const fold = (key, name, n, d, kids) => { const open = PL.open.has(key); rows.push({ d, fold: key, name, n, open, top: d === 0 }); if (open) kids(); };
  const favs = [...PL.items.values()].filter(plFav);
  if (favs.length) fold('fav', 'Favourites', favs.length, 0, () => favs.forEach(it => rows.push({ d: 1, it })));
  const byGroup = (list, keyOf, prefix) => {
    const m = new Map();
    for (const it of list) { const g = keyOf(it); if (!m.has(g)) m.set(g, []); m.get(g).push(it); }
    return [...m].sort((x, y) => x[0].localeCompare(y[0], undefined, { sensitivity: 'base' })).map(([g, l]) => [prefix + g, g, l]);
  };
  fold('fx', 'Etcher effects', fx.length, 0, () => {
    const order = Object.values(PL_GROUPS);
    byGroup(fx, it => it.grp, 'g:').sort((x, y) => (order.indexOf(x[1]) + 1 || 99) - (order.indexOf(y[1]) + 1 || 99))
      .forEach(([k, g, l]) => fold(k, g, l.length, 1, () => l.forEach(it => rows.push({ d: 2, it }))));
  });
  if (inst.length) fold('inst', 'Instruments', inst.length, 0, () => {
    byGroup(inst, it => it.vendor || 'Unknown maker', 'iv:').forEach(([k, g, l]) => fold(k, g, l.length, 1, () => l.forEach(it => rows.push({ d: 2, it }))));
  });
  fold('plug', 'Plug-ins', plugs.length, 0, () => {
    if (!plugs.length) {
      rows.push({ d: 1, busy: !PL.err && plScanning(), note: PL.err ? `Couldn't read your plug-ins: ${PL.err}` : plScanning() ? 'Scanning Plug-ins...' : 'No plug-ins found. Install some, then Rescan.' });
      return;
    }
    byGroup(plugs, it => it.vendor || 'Unknown maker', 'v:').forEach(([k, g, l]) => fold(k, g, l.length, 1, () => l.forEach(it => rows.push({ d: 2, it }))));
  });
  return rows;
}
function plRow(r) {
  if (r.note) return h('div', { class: 'plr note' + (r.busy ? ' loading' : ''), role: 'none', style: `--d:${r.d || 0}` }, h('span', { class: 'nm', text: r.note }));
  if (r.fold) return h('div', { class: 'plr fold' + (r.top ? ' top' : ''), role: 'treeitem', 'aria-level': String(r.d + 1), 'aria-expanded': String(r.open), tabindex: '-1', 'data-key': r.fold, style: `--d:${r.d}` },
    icon('chev', 'i s cv'), h('span', { class: 'nm', text: r.name }), h('small', { class: 'num', text: String(r.n) }));
  const it = r.it, sub = r.flat ? [it.vendor, it.sub].filter(Boolean).join(', ') : it.sub;
  const add = h('button', { class: 'add icob', type: 'button', tabindex: '-1', 'aria-label': `${PLV.on ? 'Preview' : 'Add'} ${it.name}`, 'data-tip': PLV.on ? 'Preview on your cue output' : 'Add to the selected track' }, icon(PLV.on ? 'play' : 'plus'));
  const fav = h('button', { class: 'fav icob' + (plFav(it) ? ' on' : ''), type: 'button', tabindex: '-1', 'aria-label': (plFav(it) ? 'Remove ' : 'Add ') + it.name + (plFav(it) ? ' from favourites' : ' to favourites'), 'data-tip': plFav(it) ? 'Remove from favourites (F)' : 'Keep in favourites (F)' }, icon('star'));
  fav.onclick = e => { e.stopPropagation(); plToggleFav(it); };
  return h('div', { class: 'plr' + (PL.cur === it.key ? ' cur' : ''), role: 'treeitem', 'aria-level': String(r.d + 1), 'aria-selected': String(PL.cur === it.key), 'aria-keyshortcuts': 'f', tabindex: '-1', draggable: 'true', 'data-key': it.key, style: `--d:${r.d}`, 'data-tip': it.tip || `${it.name}${it.vendor ? ' by ' + it.vendor : ''}` },
    h('i', { class: 'pk' + (it.t === 'fx' ? '' : ' ' + it.t), 'aria-hidden': 'true' }), h('span', { class: 'nm', text: it.name }), sub ? h('small', { text: sub }) : null, fav, add);
}
function plRoving() {
  const rs = $$('.plr[tabindex]', $('#plTree'));
  const pick = rs.find(r => r.dataset.key === PL.cur) || rs[0];
  rs.forEach(r => {
    r.tabIndex = r === pick ? 0 : -1;
    // Only the current row's star and plus join the tab order: one tab stop row, then its two buttons.
    $$('.fav,.add', r).forEach(b => { b.tabIndex = r === pick ? 0 : -1; });
  });
}
// Catalogue identity for the repaint signature: a same-count swap (a plug-in replaced, an effect renamed) must still repaint.
function plCatSig() {
  const d = PL.data || {}, kinds = (FX.data && FX.data.kinds) || [], v2 = d.vst2 || {};
  return [
    ...kinds.map(k => ['k', k.id, k.name, PL_GROUPS[k.group] || k.group || '', k.about || ''].join(':')),
    ...(d.plugins || []).map(p => ['p', p.uid, p.name, p.vendor || '', p.category || ''].join(':')),
    ...(v2.plugins || []).map(p => ['v2', p.uid, p.path, p.name, p.vendor || '', p.instrument ? 1 : 0].join(':')),
  ].join('\n');
}
// What one on-screen row shows, so paintPl can reuse its element while that stays true (the same idea as keyed() in core.js).
function plRowSig(r) {
  if (r.fold) return JSON.stringify(['f', r.fold, r.name, r.n, r.open, r.d, r.top]);
  const it = r.it;
  return JSON.stringify(['i', it.key, it.t, it.name, it.vendor || '', it.sub || '', it.grp || '', it.tip || '', it.inst ? 1 : 0, plFav(it) ? 1 : 0, PL.cur === it.key ? 1 : 0, r.d, r.flat ? 1 : 0, PLV.on ? 1 : 0, it.add]);
}
function paintPl() {
  if (!BR.open || BR.tab !== 'plugins') return;
  const tree = $('#plTree'), d = PL.data, v2 = (d && d.vst2) || {};
  const n = d ? (d.plugins || []).length + (v2.plugins || []).length : 0;
  $('#plCount').textContent = plScanning() ? 'Scanning Plug-ins...' : d ? `${n} plug-in${n === 1 ? '' : 's'}` : '';
  $('#plRescan').disabled = plScanning();
  plFor();
  const sig = JSON.stringify([PL.q, plCatSig(), [...PL.open].sort(), [...PL_FAV].sort(), PL.err, d && d.scanned, v2.scanned, plScanning(), plCap(), PLV.on]);
  if (sig === PL.sig) return;
  PL.sig = sig;
  const ae = document.activeElement, inTree = ae && tree.contains(ae);
  const had = inTree ? ae.dataset.key : null, hadBtn = inTree && ae.classList.contains('fav') ? 'fav' : inTree && ae.classList.contains('add') ? 'add' : null, top = tree.scrollTop;
  const rows = plRows();
  if (!rows.length) { tree.innerHTML = ''; tree.append(empty('info', 'Nothing matches', 'Try another word, or clear the search with Esc.')); }
  else {
    // Reuse the row elements whose shown content is unchanged; only new or changed rows are rebuilt.
    const old = new Map($$('.plr[data-key]', tree).map(el => [el.dataset.key, el]));
    const els = rows.map(r => {
      const k = r.fold || (r.it && r.it.key), sg = k ? plRowSig(r) : null;
      let el = k && old.get(k);
      if (el && el._rsig === sg) { old.delete(k); return el; }
      el = plRow(r);
      if (k) { el._rsig = sg; old.delete(k); }
      return el;
    });
    const keep = new Set(els);
    old.forEach(el => el.remove());
    [...tree.children].forEach(el => { if (!keep.has(el)) el.remove(); });
    tree.append(...els);
  }
  tree.scrollTop = top;
  plRoving();
  if (had) { const r = $(`.plr[data-key="${CSS.escape(had)}"]`, tree); const t = r && hadBtn ? $(`.${hadBtn}`, r) || r : r; if (t) t.focus(); }
}
function plFor() {
  const el = $('#plFor'); if (!el) return;
  const st = stripOf(SM.sel), name = st ? st.name || 'Main' : '';
  const sig = JSON.stringify([name, PLV.on]);
  if (el._sig === sig) return; el._sig = sig;
  el.innerHTML = '';
  if (name && PLV.on) el.append('Double-click to hear a device on ', h('b', { text: name }), ' through your cue output. Drag to add it.');
  else if (name) el.append('Double-click to add to ', h('b', { text: name }), ', or drag onto any track.');
  else el.append('Select a track, then double-click a device to add it.');
}
function stripOf(id) {
  const s = SM.data && SM.data.session; if (!s) return null;
  if (id === 'master') return { ...s.master, id: 'master', name: 'Main' };
  return s.returns.find(r => r.id === id) || s.tracks.find(t => t.id === id) || (s.groups || []).find(g => g.id === id) || null;
}
// Add an effect or plugin to the end of a strip's chain, like dropping a device in Live. A strip with no chain gets its own.
async function addFx(it, sid = SM.sel) {
  if (!FX.data) await loadFx();
  const st = stripOf(sid);
  if (!FX.data || !st) { toast('Select a track first.', 'info'); return; }
  if (it.inst && st.kind !== 'midi') { toast('Instruments need a MIDI track (Ctrl+Shift+T).', 'info'); return; }
  const name = st.name || 'Main', step = JSON.parse(JSON.stringify(it.add));
  let chain = st.effects && FX.data.chains.some(x => x.name === st.effects) ? st.effects : '', at = 0;
  if (chain) {
    const others = (FX.data.used[chain] || []).map(u => u.route).filter(r => r !== name);
    // An instrument goes first, since the first plugin on a MIDI track is the one that plays the notes.
    if (it.inst) remapTopState(chain, x => x + 1); // everything else shifts down one, and fold/width/pick follow it
    const j = await saveChains(cs => { const c = cs.find(x => x.name === chain); if (it.inst) { at = 0; c.effects.unshift(step); } else { at = c.effects.length; c.effects.push(step); } },
      `Added ${it.name} to ${name}.` + (others.length ? ` ${others.join(', ')} share${others.length === 1 ? 's' : ''} this chain too.` : ''));
    if (!j) return;
  } else {
    const taken = new Set(FX.data.chains.map(x => x.name.toLowerCase()));
    let n = name, i = 2;
    while (taken.has(n.toLowerCase())) n = `${name} ${i++}`;
    const j = await saveChains(cs => { cs.push({ name: n, about: '', effects: [step] }); });
    if (!j) return;
    chain = n;
    if (!(await act(sid, { effects: n }))) return;
    toast(`Added ${it.name} to ${name}.`, 'ok');
  }
  if (sid !== SM.sel) setSel(sid);
  if (!DK.open) dockShow(true);
  if (DK.tab !== 'dev') dockTab('dev');
  // A plugin opens its own window as it lands, the way Live shows a new plugin.
  if (it.t !== 'fx') plOpen(chain, [at]);
}
/* ---- preview listen: try a device on the selected track, heard only on the cue output. Nothing is saved. */
const PLV = { on: lsGet('etcher.preview.on') === '1', now: null, active: null, write: null, busy: false, seq: 0 };
const plPick = it => PLV.on ? previewFx(it) : addFx(it);
// The mixer has one preview slot. Finish each write before sending the next one.
function pvWrite(run) {
  const job = PLV.write ? PLV.write.catch(() => {}).then(run) : run();
  PLV.write = job;
  return job.finally(() => { if (PLV.write === job) PLV.write = null; });
}
const pvClear = () => pvWrite(async () => {
  await api('/app/preview/clear', {});
  PLV.active = null;
});
async function previewFx(it) {
  const st = stripOf(SM.sel);
  if (!st) { toast('Select a track first.', 'info'); return; }
  if (it.inst) { toast('Instruments preview after adding them to a MIDI track.', 'info'); return; }
  const seq = ++PLV.seq, now = { it, sid: SM.sel, name: st.name || 'Main' };
  try {
    await pvWrite(async () => {
      if (seq !== PLV.seq) return;
      await api('/app/preview/set', { strip: now.sid, effect: it.add });
      PLV.active = now;
    });
  } catch (e) { if (seq === PLV.seq) toast(e.message, 'info'); }
  if (seq !== PLV.seq) return;
  PLV.now = PLV.active; paintPv(); pvSync();
  if (PLV.now === now && it.t !== 'fx') plOpen('__preview', [0]);
}
function pvStop() {
  const seq = ++PLV.seq;
  if (!PLV.active && !PLV.write) return Promise.resolve();
  PLV.now = null; paintPv();
  return pvClear().catch(e => {
    if (seq === PLV.seq) { PLV.now = PLV.active; paintPv(); }
    toast(e.message, 'bad');
  });
}
// A preview belongs to the track it started on, and needs the mixer and a cue output.
function pvSync() {
  if (PLV.now && !PLV.busy && (SM.sel !== PLV.now.sid || !stripOf(PLV.now.sid) || !SM.data.running || !S.cue_device)) pvStop();
}
async function pvKeep() {
  const p = PLV.now, seq = PLV.seq; if (!p || PLV.busy || PLV.write) return;
  PLV.busy = true; paintPv();
  try {
    const it = { ...p.it, add: { ...p.it.add } };
    if (it.t !== 'fx') {
      let j = null;
      try { j = await api('/app/preview/state'); } catch (e) { /* told below */ }
      if (j && j.preview && j.state) { it.add.state = j.state; if (j.ctrl) it.add.ctrl = j.ctrl; }
      else toast(`Couldn't carry over the settings you changed. ${it.name} starts fresh.`, 'info');
    }
    if (p !== PLV.now || seq !== PLV.seq) return;
    await pvStop();
    if (PLV.active) return;
    await addFx(it, p.sid);
  } finally { PLV.busy = false; paintPv(); }
}
function paintPv() {
  const bar = $('#pvBar'), p = PLV.now; if (!bar) return;
  bar.hidden = !p; bar.innerHTML = '';
  if (!p) return;
  const btn = (text, cls, run, tip) => { const b = h('button', { class: 'btn sm ' + cls, type: 'button', text, 'data-tip': tip }); b.disabled = PLV.busy; b.onclick = run; return b; };
  bar.append(h('p', {}, 'Previewing ', h('b', { text: p.it.name }), ' through ', h('b', { text: p.name }), ' → cue'),
    h('div', { class: 'pvacts' },
      btn('Add', 'pri', pvKeep, `Add to ${p.name} with these settings`),
      p.it.t !== 'fx' ? btn('Window', '', () => plOpen('__preview', [0]), 'Show the plug-in window') : null,
      btn('Stop', '', pvStop, 'Stop the preview')));
}
function initPv() {
  const sw = $('#pvOn'); if (!sw) return;
  const show = () => sw.setAttribute('aria-checked', String(PLV.on));
  sw.onclick = () => { PLV.on = !PLV.on; lsSet('etcher.preview.on', PLV.on ? '1' : '0'); if (!PLV.on) pvStop(); show(); paintPl(); };
  show(); paintPv();
  pvClear().catch(() => {}); // one left over from before the page reloaded
}
function plOpen(chain, path) {
  // The rack can be reordered between a click and the mixer receiving it.
  const id = chain === '__preview' ? undefined : effAt(chain, path)?.id;
  return api('/app/plugins/open', { chain, path, id }).catch(e => toast(e.message, 'bad'));
}
(() => {
  const tree = $('#plTree'), q = $('#plQ');
  const rowOf = e => e.target.closest('.plr[data-key]');
  const pickRow = r => {
    if (!r || r.classList.contains('fold')) return;
    PL.cur = r.dataset.key;
    $$('.plr.cur', tree).forEach(x => { x.classList.remove('cur'); x.setAttribute('aria-selected', 'false'); });
    r.classList.add('cur'); r.setAttribute('aria-selected', 'true');
    plRoving();
  };
  const toggle = (key, on) => {
    if (on === undefined) on = !PL.open.has(key);
    if (on) PL.open.add(key); else PL.open.delete(key);
    lsSet('etcher.browser.plOpen', JSON.stringify([...PL.open]));
    paintPl();
  };
  tree.addEventListener('click', e => {
    const r = rowOf(e); if (!r) return;
    const k = r.dataset.key;
    if (r.classList.contains('fold')) { toggle(k); const n = $(`.plr[data-key="${CSS.escape(k)}"]`, tree); if (n) { n.tabIndex = 0; n.focus(); } return; }
    pickRow(r);
    if (e.target.closest('.add')) { const it = PL.items.get(k); if (it) plPick(it); }
  });
  tree.addEventListener('dblclick', e => {
    const r = rowOf(e); if (!r || r.classList.contains('fold') || e.target.closest('.add')) return;
    const it = PL.items.get(r.dataset.key); if (it) plPick(it);
  });
  tree.addEventListener('keydown', e => {
    const r = rowOf(e); if (!r) return;
    const rs = $$('.plr[data-key]', tree), i = rs.indexOf(r), fold = r.classList.contains('fold');
    const go = n => { if (!n) return; e.preventDefault(); rs.forEach(x => { x.tabIndex = -1; }); $$('.fav,.add', tree).forEach(b => { b.tabIndex = -1; }); n.tabIndex = 0; $$('.fav,.add', n).forEach(b => { b.tabIndex = 0; }); n.focus(); if (!n.classList.contains('fold')) pickRow(n); };
    const lvl = x => +x.getAttribute('aria-level');
    if (e.key === 'ArrowDown') go(rs[i + 1]);
    else if (e.key === 'ArrowUp') go(rs[i - 1]);
    else if (e.key === 'Home') go(rs[0]);
    else if (e.key === 'End') go(rs[rs.length - 1]);
    else if (e.key === 'ArrowRight' && fold) { e.preventDefault(); if (r.getAttribute('aria-expanded') !== 'true') toggle(r.dataset.key, true); else go(rs[i + 1]); }
    else if (e.key === 'ArrowLeft') {
      e.preventDefault();
      if (fold && r.getAttribute('aria-expanded') === 'true') toggle(r.dataset.key, false);
      else { for (let j = i - 1; j >= 0; j--) if (lvl(rs[j]) < lvl(r)) { go(rs[j]); break; } }
    } else if (!fold && (e.key === 'f' || e.key === 'F') && !e.ctrlKey && !e.metaKey && !e.altKey) {
      // The keyboard star: favourites were mouse-only before.
      e.preventDefault();
      const it = PL.items.get(r.dataset.key); if (it) plToggleFav(it);
    } else if (e.key === 'Enter' || e.key === ' ') {
      // On the star or plus button itself the row action must not steal the press: the button fires its own click.
      if (e.target.closest('.fav,.add')) return;
      e.preventDefault();
      if (fold) toggle(r.dataset.key);
      else { const it = PL.items.get(r.dataset.key); if (it) plPick(it); }
    }
  });
  tree.addEventListener('dragstart', e => {
    const r = rowOf(e); if (!r || r.classList.contains('fold')) { e.preventDefault(); return; }
    PL.drag = PL.items.get(r.dataset.key) || null;
    e.dataTransfer.setData('text/etcher-fx', r.dataset.key); e.dataTransfer.effectAllowed = 'copy';
    r.classList.add('dragging');
  });
  tree.addEventListener('dragend', e => {
    PL.drag = null;
    $$('.plr.dragging', tree).forEach(x => x.classList.remove('dragging'));
    $$('.drop').forEach(x => x.classList.remove('drop'));
  });
  // Debounce the search: rebuilding the tree on every keystroke just to throw most of it away is the slow part.
  let plQT = 0;
  q.addEventListener('input', () => { PL.q = q.value; tree.scrollTop = 0; clearTimeout(plQT); plQT = setTimeout(paintPl, 120); });
  q.addEventListener('keydown', e => {
    if (e.key === 'Escape' && q.value) { e.preventDefault(); e.stopPropagation(); q.value = ''; PL.q = ''; clearTimeout(plQT); paintPl(); }
    else if (e.key === 'ArrowDown') { const f = $('.plr[data-key]', tree); if (f) { e.preventDefault(); f.tabIndex = 0; f.focus(); } }
  });
  $('#plRescan').onclick = async () => {
    try { await api('/app/plugins/rescan', { full: false }); toast('Scanning Plug-ins...', 'info'); }
    catch (e) { toast(e.message, 'bad'); }
    loadPl();
  };
  // Drop a plugin on the device panel: it goes on the picked track.
  const dev = $('#devPanel');
  dev.addEventListener('dragover', e => { if (PL.drag) { e.preventDefault(); e.dataTransfer.dropEffect = 'copy'; dev.classList.add('drop'); } });
  dev.addEventListener('dragleave', e => { if (!dev.contains(e.relatedTarget)) dev.classList.remove('drop'); });
  dev.addEventListener('drop', e => { dev.classList.remove('drop'); if (!PL.drag) return; e.preventDefault(); const it = PL.drag; PL.drag = null; addFx(it); });
})();

function initSurf() {
  brSize(+lsGet('etcher.browser.w') || BR_W);
  brShow(BR.open, BR.tab, false, true);
  statTab('health'); initPv();
}

// Per-effect signature for the dock. A rack also carries what is inside it, so structure changes rebuild the
// small panels; value changes (params, sidechain picks) sync in place instead of rebuilding.
function effSig(e) {
  // Plug-in power and parameter changes sync in place. Rebuilding a rack
  // on bypass loses its horizontal position and the focused button.
  const inner = x => isPlug(x) ? [x.kind, x.id, x.uid, x.label, x.name]
    : [x.kind, x.label, x.name, x.on, x.kind === 'group' ? [(x.effects || []).map(inner), (x.macros || []).map(m => [m.name, m.maps])] : 0];
  return inner(e);
}
