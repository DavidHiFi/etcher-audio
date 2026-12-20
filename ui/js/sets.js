'use strict';
// Sets and the File menu, zoom, insert keys, delete with undo.
/* ---------------------------------------------------------------- sets (File menu) */
// A set is the whole session in one file, like a Live set: tracks, returns, routing and effects.
const SETS = { cur: null, dir: '', def: false, recent: [], at: 0 };
let undoCounts = null; // { back, ahead } lengths, so the File menu can grey Undo/Redo when a stack is empty; refreshed on open and after each step.
// With auto-save off, mixer changes wait in memory: File shows a dot until they are saved.
const sessUnsaved = () => !!(typeof S !== 'undefined' && S && S.autosave === false && typeof META !== 'undefined' && META && META.session_unsaved);
function setTitle() {
  const c = SETS.cur, dirty = !!(c && c.dirty) || sessUnsaved();
  if (!c) { const fb = $('#mFile'); if (fb) fb.classList.toggle('dirty', dirty); return; }
  const t = `${c.name}${dirty ? '*' : ''} - Etcher`;
  if (document.title !== t) { document.title = t; post({ t: 'title', text: t }); }
  const cap = $('#cap .t'); if (cap && cap.textContent !== t) cap.textContent = t;
  const b = $('#mFile'); if (!b) return;
  b.dataset.tip = `Set: ${c.name}${dirty ? ' (not saved)' : ''}`;
  b.classList.toggle('dirty', dirty);
}
function setsTake(j) {
  if (!j || !j.current) return;
  ++setRequest;
  SETS.cur = j.current; SETS.dir = j.dir || ''; SETS.def = !!j.default_exists; SETS.recent = j.recent || []; SETS.at = Date.now();
  setTitle();
}
let setRequest = 0;
async function setsLoad() {
  const request = ++setRequest;
  SETS.at = Date.now();
  try {
    const status = await api('/app/sets');
    if (request === setRequest) setsTake(status);
  } catch (e) {}
}
// Never queue a second file command against what may be a different set by
// the time the first picker, confirmation or load finishes.
async function fileCommand(run) {
  if (SETS.busy) return false;
  SETS.busy = true;
  ++setRequest;
  try {
    if (!await finishEdits()) return false;
    return await run();
  } finally {
    SETS.busy = false;
  }
}
async function finishEdits() {
  const failures = sessionFailures + FX.failures;
  // A new drag can start while the other queue is draining. Check both again
  // before saving, and don't let a later success mask an earlier failed write.
  do {
    await Promise.allSettled([sendSet.flush(), flushFx(), ...sessionWrites]);
    if (failures !== sessionFailures + FX.failures) return false;
  } while (sessionWrites.size || sendSet.busy() || FX.saveQ || sendPathParam.busy() || sendScPath.busy());
  return true;
}
async function setsAfter(j) { if (j && j.current) setsTake(j); else await setsLoad(); await Promise.all([loadSession(), loadFx()]); }
// Before a set is swapped out: ask about unsaved changes, the way Live does. Resolves true to go on.
async function setKeep() {
  let status;
  try {
    status = await api('/app/sets');
    if (!status || !status.current) throw new Error("Couldn't check for unsaved changes.");
    setsTake(status);
  } catch (e) {
    toast(e.message, 'bad');
    return false;
  }
  const current = status.current;
  if (!current.dirty && !sessUnsaved()) return true;
  return new Promise(res => {
    let done = false;
    const end = v => { if (!done) { done = true; res(v); } };
    dialog('Save changes first?', h('p', { text: `${current.name} has changes you haven't saved. They're lost if you go on without saving.` }), [
      { label: 'Cancel', kind: 'ghost', run: () => end(false) },
      { label: "Don't save", kind: 'ghost', run: () => end(true) },
      { label: 'Save', kind: 'pri', run: () => end('save') },
    ], { dismiss: () => end(false) });
  }).then(async v => v === 'save' ? saveCurrent(false) : v);
}
// Writes the mixer and routing to disk now.
async function sessionSave() {
  try { const j = await api('/app/session/save', {}); META.session_unsaved = !!(j && j.session_unsaved); setTitle(); return true; }
  catch (e) { toast(e.status === 404 || e.status === 405 ? 'Can\'t save mixer alone. Save the set.' : e.message, 'bad'); return false; }
}
function setSave(as) { return fileCommand(() => saveCurrent(as)); }
async function saveCurrent(as) {
  if (!as && S && S.autosave === false && !(await sessionSave())) {
    // A failed replacement may leave a working mix without a save target.
    // It can still be saved to a new file even if the session disk is full.
    try {
      const status = await api('/app/sets');
      if (!status?.current || status.current.path) return false;
      setsTake(status);
      as = true;
    } catch { return false; }
  }
  const name = (SETS.cur && SETS.cur.name) || 'Untitled';
  if (!as) {
    try { await setsAfter(await api('/app/sets/save', {})); toast('Saved.', 'ok'); return true; }
    catch (e) { if (e.need !== 'name') { toast(e.message, 'bad'); return false; } }
  }
  const path = await pickFile({ mode: 'save', title: 'Save set as', name: `${name === 'Untitled' ? 'My set' : name}.etcher`, ext: 'etcher', dir: SETS.dir });
  if (!path || !await finishEdits()) return false;
  try { await setsAfter(await api('/app/sets/save_as', { path })); toast('Saved.', 'ok'); return true; }
  catch (e) { toast(e.message, 'bad'); return false; }
}
function setOpen(path) { return fileCommand(() => openCurrent(path)); }
async function openCurrent(path) {
  if (!path) path = await pickFile({ mode: 'open', title: 'Open a set', ext: 'etcher', dir: SETS.dir });
  if (!path || !await finishEdits() || !(await setKeep())) return;
  try { await setsAfter(await api('/app/sets/open', { path })); toast(`Opened ${SETS.cur ? SETS.cur.name : 'the set'}.`, 'ok'); }
  catch (e) { toast(e.message, 'bad'); await setsAfter(); }
}
function setNew() { return fileCommand(newSet); }
async function newSet() {
  if (!(await setKeep())) return;
  const fromDefault = SETS.def;
  try { await setsAfter(await api('/app/sets/new', {})); toast(fromDefault ? 'New set, started from your default set.' : 'New empty set.', 'ok'); }
  catch (e) { toast(e.message, 'bad'); await setsAfter(); }
}
// File > Revert to Saved, like Live: drop every change since the last save and load that save again.
function setRevert() { return fileCommand(revertCurrent); }
async function revertCurrent() {
  const c = SETS.cur;
  if (!c || !c.path) { toast('Save the set once first. Revert then goes back to that save.', 'info'); return; }
  const go = await new Promise(res => {
    let done = false;
    const end = v => { if (!done) { done = true; res(v); } };
    dialog('Revert to saved?', h('p', { text: `Go back to ${c.name} as you last saved it? Every change since that save is dropped.` }), [
      { label: 'Cancel', kind: 'ghost', run: () => end(false) },
      { label: 'Revert', kind: 'pri', run: () => end(true) },
    ], { dismiss: () => end(false) });
  });
  if (!go) return;
  try {
    const j = await api('/app/sets/revert', {});
    META.session_unsaved = false;
    await setsAfter(j);
    toast(`Back to the saved ${SETS.cur ? SETS.cur.name : 'set'}.`, 'ok');
  } catch (e) { toast(e.message, 'bad'); await setsAfter(); }
}
function setDefault() { return fileCommand(saveDefault); }
async function saveDefault() {
  try { await setsAfter(await api('/app/sets/save_default', {})); toast('Default set saved.', 'ok'); }
  catch (e) { toast(e.message, 'bad'); }
}
function setDefaultClear() { return fileCommand(clearDefault); }
async function clearDefault() {
  try { await setsAfter(await api('/app/sets/default/clear', {})); toast('Default set cleared.', 'ok'); }
  catch (e) { toast(e.message, 'bad'); }
}
function whenText(secs) {
  if (!secs) return '';
  const d = new Date(secs * 1000), now = new Date();
  const day = x => new Date(x.getFullYear(), x.getMonth(), x.getDate()).getTime();
  const gap = Math.round((day(now) - day(d)) / 864e5);
  if (gap === 0) return d.toLocaleTimeString('en-US', { hour: 'numeric', minute: '2-digit', hour12: true }).toLowerCase();
  if (gap === 1) return 'Yesterday';
  return d.toLocaleDateString('en-GB', { day: 'numeric', month: 'short' });
}
function fileMenu(at) {
  const curPath = SETS.cur && SETS.cur.path;
  const recent = SETS.recent.filter(r => r.path !== curPath).slice(0, 6);
  const items = [
    { label: 'New Set', key: 'Ctrl+N', run: setNew },
    { label: 'Open Set...', key: 'Ctrl+O', run: () => setOpen() },
  ];
  if (recent.length) items.push({ sep: true }, ...recent.map(r => ({ label: r.name, key: whenText(r.modified), run: () => setOpen(r.path) })));
  items.push({ sep: true },
    { label: 'Save Set', key: 'Ctrl+S', run: () => setSave(false) },
    { label: 'Save Set As...', key: 'Ctrl+Shift+S', run: () => setSave(true) },
    { label: 'Revert to Saved', off: !(curPath && (SETS.cur.dirty || sessUnsaved())), run: setRevert },
    { sep: true },
    { label: 'Save as Default Set', run: setDefault },
    { label: 'Clear Default Set', off: !SETS.def, run: setDefaultClear },
    { sep: true },
    { label: 'Undo', key: 'Ctrl+Z', off: undoCounts ? !undoCounts.back : false, run: () => undoStep(false) },
    { label: 'Redo', key: 'Ctrl+Y', off: undoCounts ? !undoCounts.ahead : false, run: () => undoStep(true) },
    { label: 'Undo History...', key: 'Ctrl+Alt+Z', run: () => undoHistory(at) },
    { sep: true },
    { label: 'Restart Audio Engine', key: 'Ctrl+Alt+Shift+R', run: restartEngine },
    { sep: true },
    { label: 'Keyboard Shortcuts', key: 'Ctrl+/', run: () => keysHelp() },
    { label: 'Welcome Guide', run: () => welcome(false) });
  showMenu(items, at, { align: 'left' });
}
$('#mFile').onclick = async e => { const b = e.currentTarget; await setsLoad(); try { const hx = await api('/app/undo/history'); undoCounts = { back: (hx.back || []).length, ahead: (hx.ahead || []).length }; } catch (e) {} fileMenu(b); };
// The top bar goes to two rows once either side would spill into the centre controls.
{
  const vt = $('#topbar');
  if (vt && typeof ResizeObserver !== 'undefined') {
    const l = vt.querySelector('.vt-l'), c = vt.querySelector('.vt-c'), r = vt.querySelector('.vt-r'), rd = r.querySelector('.tread');
    const fit = () => {
      if (!vt.offsetWidth) return;
      vt.classList.remove('two');
      const gap = parseFloat(getComputedStyle(r).columnGap) || 0;
      let used = 0;
      for (const k of r.children) if (k !== rd) used += k.offsetWidth + gap;
      const statusWidth = Math.max(...Array.from(rd.children, el => el.scrollWidth));
      const statusMargins = parseFloat(getComputedStyle(rd).marginLeft) + parseFloat(getComputedStyle(rd).marginRight);
      vt.classList.toggle('two', l.scrollWidth > l.clientWidth + 1 || c.scrollWidth > c.clientWidth + 1
        || r.clientWidth - used - statusMargins < statusWidth);
    };
    new ResizeObserver(fit).observe(vt);
    let statusText = rd.textContent;
    new MutationObserver(() => {
      if (rd.textContent === statusText) return;
      statusText = rd.textContent;
      fit();
    }).observe(rd, { childList: true, subtree: true });
  }
}
// Whole-window zoom, like Ableton: Ctrl+Plus, Ctrl+Minus, Ctrl+0 (also while typing).
const ZOOMS = [50, 67, 75, 80, 90, 100, 110, 125, 150, 175, 200];
function zoomStep(d) {
  if (!S) return;
  const cur = S.zoom || 100;
  const z = d === 0 ? 100 : d > 0 ? (ZOOMS.find(v => v > cur) ?? 200) : ([...ZOOMS].reverse().find(v => v < cur) ?? 50);
  if (z !== cur) setS('zoom', z);
  if (zoomStep.t && zoomStep.t.isConnected) zoomStep.t.remove();
  zoomStep.t = toast(`Zoom ${z}%`, 'info');
}
if (SHELL && !BUBBLE) document.addEventListener('keydown', e => {
  if (!e.ctrlKey || e.altKey || e.metaKey) return;
  const k = e.key, c = e.code;
  const d = k === '=' || k === '+' || c === 'NumpadAdd' ? 1 : k === '-' || k === '_' || c === 'NumpadSubtract' ? -1 : k === '0' || c === 'Numpad0' ? 0 : null;
  if (d === null) return;
  e.preventDefault(); e.stopPropagation();
  if (POPUP) post({ t: 'relay', name: 'zoom', data: d }); else zoomStep(d);
}, true);
// Undo and redo, like Live: Ctrl+Z, Ctrl+Y and Ctrl+Shift+Z. They cover the mixer and
// the effects. A text box keeps its own undo while you type in it.
// `steps` undoes one change that was saved as several (a chain delete that moved strips too).
async function undoStep(redo, steps = 1) {
  if (POPUP) { post({ t: 'relay', name: 'undo', data: !!redo }); return; }
  if (SETS.busy) return;
  SETS.busy = true;
  try {
    if (!await finishEdits()) return;
    let r = { done: false };
    for (let i = 0; i < steps; i++) {
      const x = await api(redo ? '/app/redo' : '/app/undo', {});
      if (!x.done) { if (!i) r = x; break; }
      r = x;
    }
    if (r.done) {
      await Promise.all([loadSession(), loadFx()]);
      // The channel grid only loads when its tab opens, so refresh it here if it is showing.
      if (typeof GX !== 'undefined' && GX.on) mxLoad(true);
    }
    if (typeof r.left === 'number') undoCounts = { back: r.left, ahead: r.ahead || 0 };
    if (undoStep.t && undoStep.t.isConnected) undoStep.t.remove();
    undoStep.t = toast(r.done ? `${redo ? 'Redone' : 'Undone'}: ${r.label}` : redo ? 'Nothing to redo.' : 'Nothing to undo.', 'info');
  } catch (e) { toast(e.message, 'bad'); }
  finally { SETS.busy = false; }
}
// Every step you can go back or forward to, nearest first. Picking one undoes
// (or redoes) everything up to and including it, in one go.
async function undoHistory(at) {
  if (!await finishEdits()) return;
  let hx;
  try { hx = await api('/app/undo/history'); } catch (e) { toast(e.message, 'bad'); return; }
  undoCounts = { back: (hx.back || []).length, ahead: (hx.ahead || []).length };
  const back = hx.back || [], ahead = hx.ahead || [];
  const steps = n => `${n} step${n === 1 ? '' : 's'}`;
  const items = [];
  if (ahead.length) items.push(...ahead.slice().reverse().map((l, k) => { const n = ahead.length - k; return { label: `Redo ${l}`, key: steps(n), run: () => undoStep(true, n) }; }), { sep: true });
  if (back.length) items.push(...back.map((l, k) => ({ label: `Undo ${l}`, key: steps(k + 1), run: () => undoStep(false, k + 1) })));
  else items.push({ label: 'Nothing to undo yet', off: true });
  showMenu(items, at && at.nodeType ? at : { x: innerWidth / 2 - 120, y: 80 }, { align: 'left' });
}
// Ctrl+Alt+Shift+R, like Live: stop the audio engine and start it again.
async function restartEngine() {
  if (POPUP) { post({ t: 'relay', name: 'restart' }); return; }
  if (restartEngine.busy) return;
  restartEngine.busy = true;
  const was = !!(SM.data && SM.data.running);
  const t = toast(was ? 'Restarting the audio engine...' : 'Starting the audio engine...', 'info');
  try {
    await api('/app/engine/restart', {});
    if (t && t.isConnected) t.remove();
    toast(was ? 'Audio engine restarted.' : 'Audio engine started.', 'ok');
  } catch (e) { if (t && t.isConnected) t.remove(); toast(e.message, 'bad'); }
  finally { restartEngine.busy = false; loadSession(); loadState().catch(() => {}); }
}
// The unsaved dot and the title follow edits made anywhere, so look again every few seconds.

const INSERT_KEYS = { audio: 'Ctrl+T', midi: 'Ctrl+Shift+T', return: 'Ctrl+Alt+T' };
$('.sess')._ctx = () => [
  { label: 'Insert Audio Track', key: INSERT_KEYS.audio, run: () => insertStrip('audio') },
  { label: 'Insert MIDI Track', key: INSERT_KEYS.midi, run: () => insertStrip('midi') },
  { label: 'Insert Return Track', key: INSERT_KEYS.return, run: () => insertStrip('return') },
];
const typingIn = t => !!(t && t.closest && t.closest('input, textarea, select, [contenteditable=""], [contenteditable="true"]'));
// Ctrl+D copies the selected track or return, like Live. The key itself is in keys.js.
function duplicateStrip(id) {
  const s = SM.data && SM.data.session;
  if (s && (s.groups || []).some(g => g.id === id)) { toast('Duplicate the tracks inside the group instead.', 'info'); return Promise.resolve(); }
  return sessApi('/app/session/duplicate', { strip: id }).then(() => paintSession()).catch(e => toast(e.message, 'bad'));
}

/* ---- Delete removes what is selected, with no box to confirm. A toast offers Undo when it can really bring it back. */
document.addEventListener('pointerdown', e => {
  const b = e.target.closest && e.target.closest('#devBody .dev, #devBody .mini');
  if (!b || !b.dataset.chain) { if (DSEL) { DSEL = null; markPick(); } return; }
  DSEL = { sel: SM.sel, chain: b.dataset.chain, path: b.dataset.path }; markPick();
}, true);
function deleteDevice() {
  const f = FX.data, d = DSEL; if (!f || !d) return false;
  const path = JSON.parse(d.path), at = list => path.slice(0, -1).reduce((l, k) => l && l[k] && l[k].effects, list);
  const c = f.chains.find(x => x.name === d.chain), parent = c && at(c.effects), idx = path[path.length - 1];
  if (!parent || !parent[idx]) return false;
  const n = effName(parent[idx]);
  DSEL = null;
  if (path.length === 1) FX.open = new Set([...FX.open].filter(x => x !== idx).map(x => x > idx ? x - 1 : x));
  // Fold/width/pick follow the shift here, so every caller (the dock Delete key and the mixer's) gets it once.
  // fx.js's dock Delete handler must not remap again after calling this, or siblings shift twice.
  remapLevelState(d.chain, path.slice(0, -1), x => x === idx ? null : x > idx ? x - 1 : x);
  const edit = fn => saveChains(cs => { const cc = cs.find(x => x.name === d.chain), l = cc && at(cc.effects); if (!l) return false; return fn(l); });
  Promise.resolve(edit(l => { l.splice(idx, 1); })).then(j => {
    if (!j) return;
    toast(`Removed ${n}.`, 'ok', { label: 'Undo', run: () => undoStep(false) });
  });
  return true;
}
function deleteSelected() {
  const id = SM.sel, s = SM.data.session;
  if (id === 'master') { toast('Main can\'t be deleted.', 'info'); return; }
  const g = (s.groups || []).find(x => x.id === id);
  if (g) {
    sessApi('/app/session/ungroup', { group: id }).then(() => {
      paintSession();
      toast(`Ungrouped ${g.name}. Tracks kept.`, 'ok', { label: 'Undo', run: () => undoStep(false) });
    }).catch(err => toast(err.message, 'bad'));
    return;
  }
  const kind = s.returns.some(r => r.id === id) ? 'return' : s.tracks.some(t => t.id === id) ? 'track' : '';
  if (!kind) return;
  const x = (kind === 'track' ? s.tracks : s.returns).find(t => t.id === id);
  sessApi('/app/session/remove', { strip: id }).then(() => {
    if (SM.peak) delete SM.peak[id]; // a deleted strip leaves no meter state behind (09-14)
    if (SM.multi && SM.multi.delete) SM.multi.delete(id);
    paintSession();
    stripDeleted(id, x.name);
  }).catch(err => toast(err.message, 'bad'));
}
