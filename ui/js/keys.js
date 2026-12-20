'use strict';
// Every key in one table, like Live's. One listener reads it, and the shortcut list shows it.
// Each row: keys, group, label, run, and for rows that can be rebound an `id`
// (stable: saved key choices point at it, so never rename one). Optional flags:
//   type   also works while typing in a box      dlg  also works with a dialog open
//   pop    also works inside a pop-up window     mixer needs the Session tab showing
//   menu   leaves an open right-click menu open  once  ignores a held-down key's repeats
//   when   one more test, false skips the row    run returning false lets the key through
// A row with no run only shows in the list (zoom keeps its own listener so it works first).

function keyName(e) {
  const c = e.code;
  let k = /^Key[A-Z]$/.test(c) ? c.slice(3) : /^Digit\d$/.test(c) ? c.slice(5) : /^Numpad\d$/.test(c) ? c.slice(6)
    : { Comma: ',', Slash: '/', Equal: '=', Minus: '-', NumpadAdd: '+', NumpadSubtract: '-', NumpadEnter: 'Enter' }[c] || e.key;
  if (k === ' ') k = 'Space';
  if (k.length === 1) k = k.toUpperCase();
  return (e.ctrlKey ? 'Ctrl+' : '') + (e.altKey ? 'Alt+' : '') + (e.shiftKey ? 'Shift+' : '') + k;
}
const mixerOn = () => $('#v-mixer').classList.contains('on');
// Track and clip-slot keys act on Session strips, so they need the Session
// tab itself: in Clips or Patchbay, S/C/Delete would otherwise fire behind
// the tab being looked at.
const sessionOn = () => mixerOn() && SM.tab === 'session';
const dialogUp = () => !POPUP && !!document.querySelector('.scrim:not([hidden])');
// Arrow keys move the selection only when no control with its own arrow keys has the focus.
const stripFocus = () => {
  const ae = document.activeElement;
  return !ae || ae === document.body || !ae.closest('[role=slider],[role=tablist],[role=listbox],[role=menu],[role=grid],[role=radiogroup],.knob,.fader,.sbar,.seg,.sel-b,#browser,#devBody,#clipArea,#patchArea,.npv');
};
const dockOk = () => {
  const p = $('#devPanel');
  return !(p.offsetParent === null && !p.classList.contains('shut')) && SM.tab === 'session' && !SURF.prefs;
};
// Strips in screen order: lanes (groups before their first track, folded
// tracks hidden), returns, then Main.
function stripOrder() {
  const s = SM.data && SM.data.session;
  return s ? [...displayItems(s).map(x => x.k), ...s.returns.map(r => r.id), 'master'] : [];
}
function stripEl(id) { return id === 'master' ? $('#masterLane')._strip : $$('.sess .strip').find(x => x._id === id); }
function selStep(to) {
  const ids = stripOrder(); if (!ids.length) return;
  const i = ids.indexOf(SM.sel);
  const j = to === 'first' ? 0 : to === 'last' ? ids.length - 1 : Math.max(0, Math.min(ids.length - 1, (i < 0 ? 0 : i) + to));
  setSel(ids[j]);
  const el = stripEl(ids[j]); if (el) el.scrollIntoView({ block: 'nearest', inline: 'nearest' });
}
function selMove(d) {
  const id = SM.sel; if (!id || id === 'master') return;
  const s = SM.data.session;
  if ((s.groups || []).some(g => g.id === id)) {
    // A group moves as one block (one session/move call, one undo step).
    // move_group takes the index among the non-member tracks, so step the
    // block past the nearest non-member track on that side: the members
    // before the first member are all non-members, so that count is both
    // the block's current place and the step's target, one along.
    const first = s.tracks.findIndex(t => t.group === id);
    if (first < 0) return;
    const rest = s.tracks.length - s.tracks.filter(t => t.group === id).length;
    const to = d > 0 ? Math.min(first + 1, rest) : first - 1;
    if (to < 0 || to === first) return;
    moveStrip(id, to);
    return;
  }
  const list = s.tracks.some(t => t.id === id) ? s.tracks : s.returns, i = list.findIndex(x => x.id === id);
  if (i + d < 0 || i + d >= list.length) return;
  moveStrip(id, i + d);
}
// S, C and 0 act on every selected strip that has that button, like Live.
function selToggle(field, btn) {
  const els = selIds(true).map(stripEl).filter(el => el && el[btn]);
  if (!els.length) return false;
  for (const el of els) act(el._id, { [field]: 'toggle' });
}
function trackToggle(n) {
  const t = SM.data && SM.data.session.tracks[n];
  if (t) act(t.id, { mute: 'toggle' });
}
function viewToggle(k) { VT[k] = VT[k] === false; vtApply(); vtSave(); }
function dockSwap() {
  const panel = $('#devPanel'), was = panel.classList.contains('shut');
  dockShow(true);
  dockTab(was ? DK.tab : DK.tab === 'clip' ? 'dev' : 'clip');
}
function escTop() {
  if (cmenu || $('.menu')) { closeMenu(); return; }
  if (POPUP || $$('.scrim').some(s => s.id !== 'prefs' && !s.hidden)) return false;
  if (SURF.prefs) prefsShow(false);
  else if (SURF.stat) statShow(false);
  else if (SURF.apps) appsShow(false);
  else return false;
}
const selStripEl = () => { const id = SM.sel; return id && id !== 'master' ? stripEl(id) : null; };
const canSurf = () => !SURF.prefs && !$$('.scrim').some(s => !s.hidden);

const KEYS = [
  // Sets and the app
  { id: 'sets.new', keys: ['Ctrl+N'], group: 'Sets', label: 'New Set', once: true, run: () => setNew() },
  { id: 'sets.open', keys: ['Ctrl+O'], group: 'Sets', label: 'Open Set', once: true, run: () => setOpen() },
  { id: 'sets.save', keys: ['Ctrl+S'], group: 'Sets', label: 'Save Set', once: true, run: () => setSave(false) },
  { id: 'sets.saveAs', keys: ['Ctrl+Shift+S'], group: 'Sets', label: 'Save Set As', once: true, run: () => setSave(true) },
  { id: 'sets.undo', keys: ['Ctrl+Z'], group: 'Sets', label: 'Undo', pop: true, run: () => undoStep(false) },
  { id: 'sets.redo', keys: ['Ctrl+Y', 'Ctrl+Shift+Z'], group: 'Sets', label: 'Redo', pop: true, run: () => undoStep(true) },
  { id: 'sets.undoHistory', keys: ['Ctrl+Alt+Z'], group: 'Sets', label: 'Undo history', run: () => undoHistory() },
  { id: 'sets.restart', keys: ['Ctrl+Alt+Shift+R'], group: 'Sets', label: 'Restart the audio engine', pop: true, dlg: true, once: true, run: () => restartEngine() },
  // Zoom keeps its own listener in sets.js, so these rows are only the list's memory of it.
  { keys: ['Ctrl+='], group: 'Sets', label: 'Zoom in' },
  { keys: ['Ctrl+-'], group: 'Sets', label: 'Zoom out' },
  { keys: ['Ctrl+0'], group: 'Sets', label: 'Zoom back to 100%' },
  { id: 'sets.shortcuts', keys: ['Ctrl+/'], group: 'Sets', label: 'Show this list', dlg: true, run: () => keysHelp() },
  { id: 'sets.find', keys: ['Ctrl+K'], group: 'Sets', label: 'Find a command', type: true, dlg: true, run: () => cmdFind() },
  // Tracks
  { id: 'tracks.insertAudio', keys: ['Ctrl+T'], group: 'Tracks', label: 'Insert Audio Track', run: () => insertStrip('audio') },
  { id: 'tracks.insertMidi', keys: ['Ctrl+Shift+T'], group: 'Tracks', label: 'Insert MIDI Track', run: () => insertStrip('midi') },
  { id: 'tracks.insertReturn', keys: ['Ctrl+Alt+T'], group: 'Tracks', label: 'Insert Return Track', run: () => insertStrip('return') },
  { id: 'tracks.duplicate', keys: ['Ctrl+D'], group: 'Tracks', label: 'Duplicate the selected track', mixer: true, once: true, when: selStripEl, run: () => duplicateStrip(SM.sel) },
  { id: 'tracks.rename', keys: ['Ctrl+R'], group: 'Tracks', label: 'Rename the selected track', mixer: true, once: true, when: selStripEl, run: () => { const el = selStripEl(); renameStrip(el, el.querySelector('.nm')); } },
  { id: 'tracks.group', keys: ['Ctrl+G'], group: 'Tracks', label: 'Group the selected tracks', mixer: true, once: true, run: () => groupSelected() },
  { id: 'tracks.delete', keys: ['Delete'], group: 'Tracks', label: 'Delete what is selected', mixer: true, when: e => SM.data && !(e.target.closest && e.target.closest('#browser, #prefs, [role=slider]')), run: () => { if (!(DSEL && deleteDevice())) deleteSelected(); } },
  { id: 'tracks.selPrev', keys: ['ArrowLeft'], group: 'Tracks', label: 'Select the track to the left', mixer: true, when: stripFocus, run: () => selStep(-1) },
  { id: 'tracks.selNext', keys: ['ArrowRight'], group: 'Tracks', label: 'Select the track to the right', mixer: true, when: stripFocus, run: () => selStep(1) },
  { id: 'tracks.selFirst', keys: ['Home'], group: 'Tracks', label: 'Select the first track', mixer: true, when: stripFocus, run: () => selStep('first') },
  { id: 'tracks.selMain', keys: ['End'], group: 'Tracks', label: 'Select Main', mixer: true, when: stripFocus, run: () => selStep('last') },
  { id: 'tracks.movePrev', keys: ['Ctrl+ArrowLeft'], group: 'Tracks', label: 'Move the selected track or group left', mixer: true, once: true, when: stripFocus, run: () => selMove(-1) },
  { id: 'tracks.moveNext', keys: ['Ctrl+ArrowRight'], group: 'Tracks', label: 'Move the selected track or group right', mixer: true, once: true, when: stripFocus, run: () => selMove(1) },
  { id: 'tracks.selectAll', keys: ['Ctrl+A'], group: 'Tracks', label: 'Select every track and return', mixer: true, run: () => selAll() },
  { keys: ['Ctrl+Click', 'Shift+Click'], group: 'Tracks', label: 'Add tracks to the selection; their faders move together' },
  { id: 'tracks.solo', keys: ['S'], group: 'Tracks', label: 'Solo the selected tracks', mixer: true, once: true, run: () => selToggle('solo', '_solo') },
  { id: 'tracks.arm', keys: ['C'], group: 'Tracks', label: 'Arm the selected tracks', mixer: true, once: true, run: () => selToggle('arm', '_arm') },
  { id: 'tracks.power', keys: ['0'], group: 'Tracks', label: 'Turn the selected tracks on or off', mixer: true, once: true, run: () => selToggle('mute', '_act') },
  ...[1, 2, 3, 4, 5, 6, 7, 8].map(n => ({ id: 'tracks.toggle' + n, keys: ['F' + n], group: 'Tracks', label: `Turn track ${n} on or off`, mixer: true, once: true, run: () => trackToggle(n - 1) })),
  { id: 'tracks.stopClip', keys: ['Ctrl+Enter'], group: 'Tracks', label: 'Stop the selected track\'s clip', mixer: true, once: true, when: () => SM.sel && stripKind(SM.sel) === 'track', run: () => clipApi('/app/clips/stop', { track: SM.sel }) },
  { id: 'clips.slotDown', keys: ['ArrowDown'], group: 'Clips', label: 'Move to the clip slot below', mixer: true, when: stripFocus, run: () => slotStep(1) },
  { id: 'clips.slotUp', keys: ['ArrowUp'], group: 'Clips', label: 'Move to the clip slot above', mixer: true, when: stripFocus, run: () => slotStep(-1) },
  { id: 'clips.sceneDown', keys: ['PageDown'], group: 'Clips', label: 'Move to the scene below', mixer: true, when: stripFocus, run: () => sceneStep(1) },
  { id: 'clips.sceneUp', keys: ['PageUp'], group: 'Clips', label: 'Move to the scene above', mixer: true, when: stripFocus, run: () => sceneStep(-1) },
  { id: 'clips.launch', keys: ['Enter'], group: 'Clips', label: 'Launch the clip or scene at the cursor', mixer: true, when: stripFocus, run: e => slotLaunch(e) },
  { id: 'clips.insertScene', keys: ['Ctrl+I'], group: 'Clips', label: 'Insert a scene above', mixer: true, once: true, when: stripFocus, run: () => clipApi('/app/clips/scene/insert', { row: SM.scene || 0 }) },
  // Views
  { id: 'views.swapMain', keys: ['Tab'], group: 'Views', label: 'Swap Session and Arrangement', when: e => (e.target === document.body || e.target === document.documentElement || !(e.target.matches && e.target.matches('input,textarea,select,button,[tabindex],[contenteditable]'))) && mixerOn() && !SURF.prefs && !SURF.apps && !SURF.stat && !dopt && !$('.menu') && !(e.target.closest && e.target.closest('.menu,.dlg,.scrim,.npv,.dopt')), run: () => setTab(SM.tab === 'session' ? 'arr' : 'session') },
  { id: 'views.swapDock', keys: ['Shift+Tab', 'F12'], group: 'Views', label: 'Swap Devices and Clip under the desk', when: e => dockOk() && (e.key === 'F12' || document.activeElement === document.body || !document.activeElement), run: dockSwap },
  { id: 'views.clipPanel', keys: ['Ctrl+Alt+3'], group: 'Views', label: 'Show the Clip panel', type: true, when: dockOk, run: () => { dockShow(true); dockTab('clip'); } },
  { id: 'views.dockToggle', keys: ['Ctrl+Alt+4'], group: 'Views', label: 'Hide or show the panel under the desk', type: true, when: dockOk, run: () => { const p = $('#devPanel'); dockShow(p.classList.contains('shut')); } },
  { id: 'views.io', keys: ['Ctrl+Alt+I'], group: 'Views', label: 'Show or hide In/Out', mixer: true, run: () => viewToggle('io') },
  { id: 'views.sends', keys: ['Ctrl+Alt+S'], group: 'Views', label: 'Show or hide Sends', mixer: true, run: () => viewToggle('sends') },
  { id: 'views.returns', keys: ['Ctrl+Alt+R'], group: 'Views', label: 'Show or hide Returns', mixer: true, run: () => viewToggle('rets') },
  { id: 'views.mixer', keys: ['Ctrl+Alt+M'], group: 'Views', label: 'Show or hide the Mixer section', mixer: true, run: () => viewToggle('mix') },
  { id: 'views.browser', keys: ['Ctrl+Alt+B'], group: 'Views', label: 'Show or hide the Browser', type: true, dlg: true, when: canSurf, run: () => brToggle() },
  { id: 'views.searchPlugins', keys: ['Ctrl+F'], group: 'Views', label: 'Search plug-ins', type: true, dlg: true, when: canSurf, run: () => { brShow(true, 'plugins'); requestAnimationFrame(() => { const q = $('#plQ'); q.focus(); q.select(); }); } },
  { id: 'views.midiMap', keys: ['Ctrl+M'], group: 'Views', label: 'MIDI Map Mode', type: true, dlg: true, when: canSurf, run: () => mapToggle() },
  { id: 'views.apps', keys: ['Ctrl+Alt+A'], group: 'Views', label: 'App volumes', type: true, dlg: true, when: canSurf, run: () => appsShow(!SURF.apps) },
  { id: 'views.health', keys: ['Ctrl+Alt+H'], group: 'Views', label: 'Health', type: true, dlg: true, when: canSurf, run: () => statToggle('health') },
  { id: 'views.log', keys: ['Ctrl+Alt+L'], group: 'Views', label: 'Log', type: true, dlg: true, when: canSurf, run: () => statToggle('log') },
  { id: 'views.prefs', keys: ['Ctrl+,'], group: 'Views', label: 'Preferences', type: true, dlg: true, run: () => prefsShow(!SURF.prefs) },
  { id: 'views.escape', keys: ['Escape'], group: 'Views', label: 'Close the menu or panel on top', type: true, dlg: true, pop: true, menu: true, run: escTop },
];
// ---------------------------------------------------------------- rebinding
// Saved key choices live in storage as { <row id>: [chord, ...] } and replace
// that row's default keys as a whole. With nothing saved, the map is exactly
// the defaults. One chord always belongs to at most one command.
const KEYMAP_KEY = 'etcher.keymap';
const keyRowById = id => KEYS.find(r => r.run && r.id === id);
// Zoom's own listener also acts on the keypad and shifted spellings of its
// keys, which the three list rows do not spell out; they are never free.
const ZOOM_ROW = { label: 'Zoom' };
const zoomKey = name => name === 'Ctrl+0' || /^Ctrl\+(Shift\+)?(=|\+|-)$/.test(name);
const defaultKeyOwner = (name, self) => KEYS.find(r => r !== self && r.keys.includes(name)) || (zoomKey(name) ? ZOOM_ROW : undefined);
const keyKeys = r => (r.id && KEY_OVER[r.id]) || r.keys;
let KEY_OVER = {};
function keyOverRead() {
  const out = {};
  let raw = null;
  try { raw = JSON.parse(lsGet(KEYMAP_KEY) || '{}'); } catch (e) { raw = null; }
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return out;
  const claimed = new Set();
  for (const [id, ks] of Object.entries(raw)) {
    const row = keyRowById(id);
    if (!row || !Array.isArray(ks)) continue;
    const clean = ks.filter(k => {
      if (typeof k !== 'string' || !k || k.length >= 60 || claimed.has(k) || defaultKeyOwner(k, row)) return false;
      claimed.add(k);
      return true;
    });
    if (clean.length) out[id] = clean;
  }
  return out;
}
KEY_OVER = keyOverRead();
function keyOverSave() { lsSet(KEYMAP_KEY, JSON.stringify(KEY_OVER)); }
function keymapBuild() {
  const m = new Map();
  for (const r of KEYS) if (r.run) for (const k of keyKeys(r)) m.set(k, r);
  return m;
}
let KEYMAP = keymapBuild();
// Keep each command's default chords available for a later reset.
function keyOwner(name, self) {
  const r = defaultKeyOwner(name, self) || KEYMAP.get(name);
  return r && r !== self ? r : null;
}
// A choice saved in another window (a pop-up) applies here too.
addEventListener('storage', e => { if (e.key === KEYMAP_KEY) { KEY_OVER = keyOverRead(); KEYMAP = keymapBuild(); } });

// Keys the browser itself would act on (reload, print, find, view source), by position so Shift cannot slip past.
const BROWSER_KEYS = ['Ctrl+R', 'Ctrl+P', 'Ctrl+F', 'Ctrl+U', 'Ctrl+J', 'Ctrl+Shift+R', 'Ctrl+Shift+P', 'Ctrl+Shift+J', 'Ctrl+Shift+I', 'F3', 'F5', 'F7', 'F12'];
const blockBrowser = (e, name) => { if (BROWSER_KEYS.includes(name) || (e.ctrlKey && ['KeyR', 'KeyP', 'KeyF', 'KeyU', 'KeyJ'].includes(e.code))) e.preventDefault(); };

document.addEventListener('keydown', e => {
  if (e.metaKey) return;
  const name = keyName(e), r = KEYMAP.get(name);
  const whenBad = !!(r && r.when && !r.when(e));
  const skip = !r || BUBBLE || e.defaultPrevented || (POPUP && !r.pop) || (!r.type && typingIn(e.target))
    || (!r.dlg && dialogUp()) || (r.mixer && (!sessionOn() || !SM.data)) || whenBad;
  if (skip) {
    // Ctrl+R only renames on the Session tab with a strip selected; when it
    // cannot, let the browser reload instead of swallowing the key silently.
    // Other browser keys (print, find, F5) stay blocked in-app as before.
    if (name === 'Ctrl+R' && r && (whenBad || (r.mixer && !sessionOn()))) return;
    blockBrowser(e, name); return;
  }
  if (r.once && e.repeat) { e.preventDefault(); return; }
  if (!r.menu) closeMenu();
  if (r.run(e) === false) { blockBrowser(e, name); return; }
  e.preventDefault();
});

// Ctrl+K: type part of a command's name, arrows to pick, Enter to run it. Lists only what works right now.
function cmdFind() {
  // Rows are tested against where focus really was when the palette opened,
  // so a command the key could never have run from there is not offered.
  // Running a picked row still gets the plain body fake, as before.
  const ctxT = document.activeElement && document.activeElement !== document.body ? document.activeElement : document.body;
  const fake = { target: document.body, key: '', ctrlKey: false, preventDefault() {} };
  const whenFake = { target: ctxT, key: '', ctrlKey: false, preventDefault() {} };
  const ok = r => { try { return r.run && !r.hide && !['Ctrl+K', 'Escape', 'Tab'].includes(r.keys[0]) && !(r.mixer && (!sessionOn() || !SM.data)) && (!r.when || r.when(whenFake)); } catch (e) { return false; } };
  const rows = KEYS.filter(ok);
  const inp = h('input', { class: 'in', placeholder: 'Type to find a command', 'aria-label': 'Find a command', role: 'combobox', 'aria-expanded': 'true', 'aria-controls': 'cmdList', autocomplete: 'off', spellcheck: 'false' });
  const list = h('div', { class: 'cmdl', id: 'cmdList', role: 'listbox' });
  let shown = [], act = 0, d;
  const pick = r => { d.close(); setTimeout(() => r.run(fake), 0); };
  const paint = () => {
    const q = inp.value.trim().toLowerCase().split(/\s+/).filter(Boolean);
    shown = rows.filter(r => q.every(w => (r.label + ' ' + r.group + ' ' + keyKeys(r).join(' ')).toLowerCase().includes(w)));
    act = Math.min(act, Math.max(0, shown.length - 1));
    list.replaceChildren(...shown.map((r, i) => {
      const b = h('button', { type: 'button', class: 'kr' + (i === act ? ' act' : ''), role: 'option', 'aria-selected': String(i === act) }, h('span', { text: r.label }), h('kbd', { text: keyKeys(r)[0].replace('Arrow', '') }));
      b.onclick = () => pick(r);
      b.onmousemove = () => { if (act !== i) { act = i; mark(); } };
      return b;
    }));
    if (!shown.length) list.append(h('p', { class: 'muted', text: 'Nothing matches. Try fewer letters.' }));
  };
  const mark = () => list.querySelectorAll('.kr').forEach((b, i) => { b.classList.toggle('act', i === act); b.setAttribute('aria-selected', String(i === act)); if (i === act) b.scrollIntoView({ block: 'nearest' }); });
  inp.addEventListener('input', () => { act = 0; paint(); });
  inp.addEventListener('keydown', e => {
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') { e.preventDefault(); if (shown.length) { act = (act + (e.key === 'ArrowDown' ? 1 : shown.length - 1)) % shown.length; mark(); } }
    else if (e.key === 'Enter') { e.preventDefault(); if (shown[act]) pick(shown[act]); }
  });
  paint();
  d = dialog('Find a command', h('div', { class: 'cmdk' }, inp, list), [{ label: 'Close', kind: 'ghost' }]);
  setTimeout(() => inp.focus(), 0);
}

// While one shortcut row waits for its new chord, every key is swallowed here
// (capture phase on window, so not even the zoom listener or the old command
// sees it). Esc leaves the row as it was.
let KEYCAP = null; // { cap, body, paint, end }
const KEYCAP_IGNORE = new Set(['Shift', 'Control', 'Alt', 'Meta', 'AltGraph', 'CapsLock', 'Dead', 'Fn', 'Unidentified', 'Process']);
const onCapKey = e => {
  if (KEYCAP) {
    const scrim = KEYCAP.body.closest('.scrim');
    if (!scrim || scrim.classList.contains('out')) KEYCAP = null;
  }
  if (!KEYCAP) return;
  e.preventDefault();
  e.stopPropagation();
  e.stopImmediatePropagation();
  if (e.repeat) return;
  const kc = KEYCAP, cap = kc.cap;
  if (e.key === 'Escape' && !e.ctrlKey && !e.altKey && !e.shiftKey) { kc.end(); return; }
  if (e.metaKey) { cap.msg = 'The Windows key cannot be part of a shortcut.'; kc.paint(); return; }
  if (KEYCAP_IGNORE.has(e.key)) return;
  const name = keyName(e);
  const owner = keyOwner(name, keyRowById(cap.id));
  if (owner) { cap.msg = `${name} is already used by ${owner.label}. Press another chord, or Esc.`; kc.paint(); return; }
  KEY_OVER[cap.id] = [name];
  keyOverSave();
  KEYMAP = keymapBuild();
  kc.end();
};
// The real page has a window to listen on, above the zoom listener in sets.js;
// the smoke test's bare sandbox only has document.
(window.addEventListener ? window : document).addEventListener('keydown', onCapKey, true);

// The shortcut list: every row above, grouped, in its own window. A row with a
// run can be rebound here: Change, press the chord, Esc cancels; Reset puts one
// row back and Reset all puts every row back.
function keysHelp() {
  const body = h('div', { class: 'keyl' });
  let cap = null; // { id, msg } while a row waits for its chord
  const chip = k => h('kbd', { text: k.replace('Arrow', '').replace('Escape', 'Esc').replace('Ctrl+=', 'Ctrl+Plus').replace('Ctrl+-', 'Ctrl+Minus') });
  const paint = () => {
    body.replaceChildren();
    const groups = new Map();
    for (const r of KEYS) {
      if (r.hide) continue;
      if (!groups.has(r.group)) groups.set(r.group, []);
      groups.get(r.group).push(r);
    }
    for (const [g, rows] of groups) {
      body.append(h('h4', { text: g }));
      for (const r of rows) body.append(rowEl(r));
    }
  };
  const rowEl = r => {
    const over = !!(r.run && r.id && KEY_OVER[r.id]);
    const on = !!(cap && cap.id === r.id);
    const ks = h('span', { class: 'ks' });
    if (on) ks.append(h('span', { class: 'kcap' + (cap.msg ? ' bad' : ''), text: cap.msg || 'Press the new keys. Esc cancels.' }));
    else (r.list ? [r.list] : keyKeys(r)).forEach((k, i) => { if (i) ks.append(h('small', { text: 'or' })); ks.append(chip(k)); });
    const row = h('div', { class: 'kr' + (on ? ' cap' : '') + (over ? ' over' : '') }, h('span', { text: r.list ? 'Turn tracks 1 to 8 on or off' : r.label }), ks);
    if (r.run && r.id && !r.list) {
      const ch = h('button', { class: 'btn sm kact', type: 'button', text: on ? 'Cancel' : 'Change', 'aria-label': `${on ? 'Cancel changing' : 'Change'} the shortcut for ${r.label}` });
      ch.onclick = () => {
        if (on) { cap = null; KEYCAP = null; paint(); return; }
        cap = { id: r.id, msg: '' };
        KEYCAP = { cap, body, paint, end: () => { cap = null; KEYCAP = null; paint(); } };
        paint();
      };
      row.append(ch);
      if (over) {
        const rs = h('button', { class: 'btn sm ghost kact', type: 'button', text: 'Reset', 'aria-label': `Reset the shortcut for ${r.label}` });
        rs.onclick = () => { delete KEY_OVER[r.id]; keyOverSave(); KEYMAP = keymapBuild(); if (on) { cap = null; KEYCAP = null; } paint(); };
        row.append(rs);
      }
    }
    return row;
  };
  paint();
  // A fragment body keeps this dialog in the page (widgets.js only moves
  // element bodies to a pop-up window), where real keydowns can be captured.
  const frag = document.createDocumentFragment();
  frag.append(body);
  const d = dialog('Keyboard Shortcuts', frag, [
    { label: 'Reset all', kind: 'ghost', run: () => {
      const any = Object.keys(KEY_OVER).length > 0;
      KEY_OVER = {}; keyOverSave(); KEYMAP = keymapBuild(); cap = null; KEYCAP = null; paint();
      toast(any ? 'Every shortcut is back to its default.' : 'Every shortcut is already the default.', any ? 'ok' : 'info');
      return false;
    } },
    { label: 'Close', kind: 'pri' },
  ]);
  // Wider than the stock 520px dialog: labels, chips and the Change keys need it.
  d.box.classList.add('keysdlg');
}
