'use strict';
// Clip slots: launch, drop sounds in, drag, edit.
/* ---- clip slots: launch, drop sounds in, drag to move, edit */
const MODE_NAMES = { trigger: 'Trigger', gate: 'Gate', toggle: 'Toggle', repeat: 'Repeat' };
const MODE_TIP = { trigger: 'Press plays it from the top', gate: 'Plays while you hold it', toggle: 'Press again to stop', repeat: 'Repeats while you hold it' };
const FOLLOW_NAMES = { 0: 'None', 1: 'Next clip', 2: 'Previous clip', 3: 'Stop track' };
function followTip(c) {
  if (!c.follow) return '';
  const n = c.follow_count ?? 1, ch = c.follow_chance ?? 100;
  return ` Follow: ${FOLLOW_NAMES[c.follow]}` + (n > 1 ? ` after ${n} plays` : '') + (ch < 100 ? `, ${ch}% chance` : '') + '.';
}
const semis = p => `${p > 0 ? '+' : ''}${+(+p || 0).toFixed(2)} st`;
const pitchTip = c => (c.pitch ? ` Pitched ${semis(c.pitch)}${c.warp ? ' with warp' : ''}.` : '') + ((c.envelope || []).length ? ' Has a volume envelope.' : '');
function clipRows() {
  const s = SM.data.session, longest = Math.max(0, ...s.tracks.map(t => (t.clips || []).length));
  return Math.min(64, Math.max(4, longest + 1, (s.scenes || []).length));
}
const clipAt = (id, i) => (((SM.data && SM.data.session.tracks.find(t => t.id === id)) || {}).clips || [])[i] || null;
// One frame at a time: a wheel scroll fires every strip's listener, and
// writing scrollTop to all of them per event churns the lot. Coalesce to
// the latest position on the next frame; SM.slotTop carries it.
let slotSyncRaf = 0;
function syncSlotScroll(src) {
  SM.slotTop = src.scrollTop;
  if (slotSyncRaf) return;
  slotSyncRaf = requestAnimationFrame(() => {
    slotSyncRaf = 0;
    for (const b of $$('.strip .slots')) if (Math.abs(b.scrollTop - SM.slotTop) > 1) b.scrollTop = SM.slotTop;
  });
}
async function clipApi(path, body) {
  try {
    const n = ++sessSent;
    const j = await api(path, body);
    if (j.session && SM.data && n > sessShown) { sessShown = n; SM.data.session = j.session; paintSession(); }
    // A scene launch reports the clips that could not play (a moved or
    // deleted sound file) while the rest fire; say so instead of failing
    // the whole row silently.
    const failed = j.failed || j.errors;
    if (Array.isArray(failed) && failed.length) {
      const names = failed.map(f => typeof f === 'string' ? f : (f.name || f.clip || f.error || '')).filter(Boolean);
      toast(`${failed.length} clip${failed.length > 1 ? 's' : ''} didn't play${names.length ? ': ' + names.join(', ') : ''}.`, 'bad');
    }
    return j;
  } catch (e) { toast(e.message, 'bad'); return null; }
}
function makeSlot(el, i) {
  const b = h('button', { class: 'slot', type: 'button', 'data-ctx': '' }, h('span', { class: 'pl' }), h('span', { class: 'cn' }), h('i', { class: 'pg' }));
  b._i = i;
  b._ctx = () => slotMenu(el, i);
  b.addEventListener('pointerdown', e => slotDown(el, b, e));
  b.addEventListener('click', () => { if (el._kind === 'track' && !clipAt(el._id, i)) pickClipFile(el._id, i); });
  b.addEventListener('keydown', e => {
    if ((e.key !== 'Enter' && e.key !== ' ') || e.repeat) return;
    if (launchSlot(el, i, true, e)) e.preventDefault();
  });
  b.addEventListener('keyup', e => {
    if ((e.key === 'Enter' || e.key === ' ') && launchSlot(el, i, false, e)) e.preventDefault();
  });
  // Sound files dropped in from Explorer.
  const files = e => el._kind === 'track' && [...e.dataTransfer.types].includes('Files');
  b.addEventListener('dragover', e => { if (files(e)) { e.preventDefault(); e.stopPropagation(); e.dataTransfer.dropEffect = 'copy'; b.classList.add('drop'); } });
  b.addEventListener('dragleave', () => b.classList.remove('drop'));
  b.addEventListener('drop', e => {
    b.classList.remove('drop');
    if (!files(e) || !e.dataTransfer.files.length) return;
    e.preventDefault(); e.stopPropagation();
    addClipFiles(el._id, i, [...e.dataTransfer.files]);
  });
  return b;
}
// Presses and releases for one slot go out in order: a release queued
// behind its press cannot overtake it on the wire and leave a Gate or
// Repeat clip held on for ever. A failed release is retried once, then
// said out loud, because a clip left sounding is the failure that matters.
const pressChain = new Map();
function slotPress(id, i, down) {
  const k = id + '\0' + i, prev = pressChain.get(k) || Promise.resolve();
  const p = prev.then(async () => {
    const path = down ? '/app/clips/press' : '/app/clips/release';
    let j = await clipApi(path, { track: id, slot: i });
    if (!j && !down) {
      j = await clipApi(path, { track: id, slot: i });
      if (!j) toast('That clip could not be stopped. Press the track stop button.', 'bad');
    }
    return j;
  });
  pressChain.set(k, p.catch(() => null));
  return p;
}
// Press and hold like a pad. The triangle and gate or repeat clips sound on the
// press; a click on a trigger or toggle clip sounds when the click lands, so
// dragging a clip to another slot moves it without playing it.
function slotDown(el, b, e) {
  if (e.button !== 0 || el._kind === 'return' || el._kind === 'group') return;
  const i = b._i;
  if (el._kind === 'master') { clipApi('/app/clips/scene', { row: i }); return; }
  const c = clipAt(el._id, i);
  if (!c) return;
  const m = c.mode || 'trigger', holds = m === 'gate' || m === 'repeat';
  const st = { x: e.clientX, y: e.clientY, drag: false, pressed: holds || !!e.target.closest('.pl'), ghost: null, over: null };
  if (st.pressed) slotPress(el._id, i, true);
  const target = ev => { const t = document.elementFromPoint(ev.clientX, ev.clientY); const s = t && t.closest('.strip.track .slot'); return s && s !== b ? s : null; };
  const move = ev => {
    if (!st.drag && Math.hypot(ev.clientX - st.x, ev.clientY - st.y) > 6) {
      // Dragging does not let go of a held clip: the sound carries on
      // while it is dragged, and only the drop (or letting go back on
      // the same slot) releases it, in end() below.
      st.drag = true;
      st.ghost = h('div', { class: 'clipdrag', text: c.name }); document.body.append(st.ghost);
      b.classList.add('moving');
    }
    if (!st.drag) return;
    st.ghost.style.left = ev.clientX + 'px'; st.ghost.style.top = ev.clientY + 'px';
    st.ghost.textContent = (ev.ctrlKey || ev.altKey ? 'Copy ' : 'Move ') + c.name;
    const t = target(ev);
    if (t !== st.over) { if (st.over) st.over.classList.remove('drop'); st.over = t; if (t) t.classList.add('drop'); }
  };
  let ended = false;
  const end = (ev, ok) => {
    if (ended) return; ended = true;
    b.removeEventListener('pointermove', move); b.removeEventListener('pointerup', up); b.removeEventListener('pointercancel', cancel); b.removeEventListener('lostpointercapture', cancel);
    if (st.ghost) st.ghost.remove();
    if (st.over) st.over.classList.remove('drop');
    b.classList.remove('moving');
    if (st.drag) {
      const t = ok && target(ev), to = t && t.closest('.strip');
      const moveClip = () => clipApi('/app/clips/move', { track: el._id, slot: i, to_track: to._id, to_slot: t._i, copy: !!(ev.ctrlKey || ev.altKey) });
      if (t && to) {
        // Let go of the source slot first (in order, via slotPress's
        // chain), then move the clip.
        if (st.pressed) slotPress(el._id, i, false).then(moveClip);
        else moveClip();
      } else if (st.pressed) slotPress(el._id, i, false);
    } else if (st.pressed) slotPress(el._id, i, false);
    else if (ok) { slotPress(el._id, i, true); slotPress(el._id, i, false); }
  };
  const up = ev => end(ev, true), cancel = ev => end(ev, false);
  // A lost capture (a window or dialog took the pointer) ends the drag too, so no ghost or held clip is left.
  // Listeners go on before capture is attempted: capture can throw when
  // the pointer is already gone, and that must not lose the whole gesture.
  b.addEventListener('pointermove', move); b.addEventListener('pointerup', up); b.addEventListener('pointercancel', cancel); b.addEventListener('lostpointercapture', cancel);
  try { b.setPointerCapture(e.pointerId); } catch (_) { /* pointer already released; the listeners above still cover the slot */ }
}
function paintSlots(el, s, L) {
  const kind = el._kind, box = el._slots, rows = SM.rows || 4, d = SM.data;
  const fresh = !box.children.length;
  while (box.children.length < rows) box.append(makeSlot(el, box.children.length));
  while (box.children.length > rows) box.lastChild.remove();
  if (fresh && SM.slotTop) box.scrollTop = SM.slotTop;
  const strips = d.running ? ((d.live && d.live.strips) || []) : [];
  const rowsOn = new Set(strips.filter(x => x.clip).map(x => x.clip.slot));
  const mine = L && d.running ? L.clip : null;
  [...box.children].forEach((b, i) => {
    if (kind === 'master') {
      const sc = (d.session.scenes || [])[i] || {}, on = rowsOn.has(i), sig = JSON.stringify(['m', sc, on]);
      if (b._sig === sig) return;
      b._sig = sig;
      const nm = sc.name || String(i + 1);
      b.className = 'slot hov scene' + (sc.name ? ' named' : '') + (on ? ' on' : '');
      setSlot(b, 'play', nm, sc.color, `${sc.name || `Scene ${i + 1}`}. Plays row ${i + 1} on every track. Right-click to name it.`);
    } else if (kind === 'track') {
      const c = (s.clips || [])[i], on = !!(c && mine && mine.slot === i), sig = JSON.stringify(['t', c, on]);
      if (b._sig !== sig) {
        b._sig = sig;
        if (c) {
          const m = c.mode || 'trigger';
          b.className = 'slot hov full' + (on ? ' on' : '');
          setSlot(b, 'play', c.name, c.color, `${c.name}. ${MODE_TIP[m]}${c.loop ? ', and it loops' : ''}.${followTip(c)}${pitchTip(c)} Drag to move.`);
        } else {
          b.className = 'slot hov empty';
          setSlot(b, 'plus', '', '', 'Empty slot. Click to add a sound, or drop one here.');
        }
      }
      // The meter frame owns the playing progress width; here only the stop reset.
      if (!on && b._pw !== '0') { b._pw = '0'; b.lastChild.style.width = '0'; }
    } else if (b._sig !== 'r') { // returns and groups keep empty slots so the rows line up
      b._sig = 'r'; b.className = 'slot empty'; b.tabIndex = -1; b.setAttribute('aria-hidden', 'true');
    }
  });
  if (kind === 'track') el._cstop.classList.toggle('on', !!mine);
  else if (kind === 'master') el._cstop.classList.toggle('on', rowsOn.size > 0);
  paintSlotCursor(el);
}
// The keyboard slot cursor, as in Live: on the selected track's slots, and on
// the scene rows of Main. Arrow keys move it, Enter launches.
function paintSlotCursor(el) {
  const cur = el._kind === 'master' ? (SM.scene || 0) : (el._kind === 'track' && SM.sel === el._id ? (SM.slot || 0) : -1);
  if (el._slots) [...el._slots.children].forEach((b, i) => b.classList.toggle('slotcur', i === cur));
}
function slotStep(d) {
  const el = SM.sel && SM.sel !== 'master' ? stripEl(SM.sel) : null;
  if (!el || el._kind !== 'track' || !el._slots || !el._slots.children.length) return false;
  SM.slot = clamp((SM.slot || 0) + d, 0, el._slots.children.length - 1);
  paintSlotCursor(el);
  el._slots.children[SM.slot].scrollIntoView({ block: 'nearest' });
  return true;
}
function sceneStep(d) {
  const el = document.querySelector('#masterLane .strip');
  if (!el || !el._slots || !el._slots.children.length) return false;
  SM.scene = clamp((SM.scene || 0) + d, 0, el._slots.children.length - 1);
  paintSlotCursor(el);
  el._slots.children[SM.scene].scrollIntoView({ block: 'nearest' });
  return true;
}
// One launch path for pointer, slot keys and the keyboard cursor. True
// when the press was handled. A scene fires on the way down; a clip is
// pressed on the way down and released on the way up (only Gate and
// Repeat care); an empty slot opens the sound picker on Enter.
function launchSlot(el, i, down, ev) {
  if (el._kind === 'master') {
    if (down) clipApi('/app/clips/scene', { row: i });
    return down;
  }
  if (el._kind !== 'track') return false;
  const id = el._id;
  if (!clipAt(id, i)) {
    if (down && (!ev || ev.key === 'Enter')) pickClipFile(id, i);
    return down && (!ev || ev.key === 'Enter');
  }
  if (!down) {
    if (cursorHeld && cursorHeld.id === id && cursorHeld.i === i) cursorHeld = null;
    slotPress(id, i, false);
    return true;
  }
  slotPress(id, i, true);
  const mode = (clipAt(id, i) || {}).mode || 'trigger';
  if (ev && ev.type === 'keydown') cursorHeld = { id, i };
  else if ((mode === 'gate' || mode === 'repeat')) slotPress(id, i, false); // a synthetic tap: press and let go
  return true;
}
// A cursor launch held its focus is covered by the slot's own keyup; if
// focus moved on while the key was down, this still lets the clip go.
let cursorHeld = null;
document.addEventListener('keyup', e => {
  if (cursorHeld && (e.key === 'Enter' || e.key === ' ')) { const { id, i } = cursorHeld; cursorHeld = null; slotPress(id, i, false); }
});
function slotLaunch(e) {
  if (e && e.target && e.target.closest && e.target.closest('.slot')) return false;
  if (e && e.repeat) return true; // held Enter must not retrigger a Gate/Repeat clip
  const track = SM.sel && SM.sel !== 'master' ? stripEl(SM.sel) : null;
  const el = track && track._kind === 'track' ? track : document.querySelector('#masterLane .strip');
  if (!el || !el._slots) return false;
  const i = el._kind === 'master' ? (SM.scene || 0) : (SM.slot || 0);
  const b = el._slots.children[i];
  if (!b) return false;
  b.focus();
  return launchSlot(el, i, !(e && e.type === 'keyup'), e);
}
function setSlot(b, ic, name, color, tip) {
  b.firstChild.replaceChildren(icon(ic));
  b.children[1].textContent = name;
  if (colCss(color)) b.style.setProperty('--cc', colCss(color)); else b.style.removeProperty('--cc');
  b.dataset.tip = tip;
  b.setAttribute('aria-label', name || 'Empty clip slot');
}
function slotMenu(el, i) {
  const id = el._id;
  if (el._kind === 'master') {
    const sc = (SM.data.session.scenes || [])[i] || {}, set = b => clipApi('/app/clips/scene/set', { row: i, ...b });
    return [
      { label: 'Launch Scene', run: () => clipApi('/app/clips/scene', { row: i }) },
      { label: 'Rename', run: () => askText('Scene name', sc.name || '', `Scene ${i + 1}`, v => set({ name: v })) },
      { label: 'Colour', run: () => pickColourThen(sc.color, c => set({ color: c })) },
      { sep: true },
      { label: 'Insert scene above', run: () => clipApi('/app/clips/scene/insert', { row: i }) },
      { label: 'Duplicate scene', run: () => clipApi('/app/clips/scene/duplicate', { row: i }) },
      { label: 'Delete scene', run: () => clipApi('/app/clips/scene/remove', { row: i }) },
      { sep: true },
      { label: 'Stop All Clips', run: () => clipApi('/app/clips/stop', {}) },
    ];
  }
  if (el._kind !== 'track') return [];
  const c = clipAt(id, i);
  if (!c) return [
    { label: 'Add Sound...', run: () => pickClipFile(id, i) },
    { label: 'Stop Clips', run: () => clipApi('/app/clips/stop', { track: id }) },
  ];
  const mode = c.mode || 'trigger', follow = c.follow || 0, fcount = c.follow_count ?? 1, fchance = c.follow_chance ?? 100, set = b => clipApi('/app/clips/set', { track: id, slot: i, ...b });
  return [
    { label: 'Rename', run: () => askText('Clip name', c.name, '', v => v ? set({ name: v }) : toast('Enter a name.', 'bad')) },
    { label: 'Colour', run: () => pickColourThen(c.color, col => set({ color: col })) },
    { label: 'Volume', key: db(c.gain ?? 1), run: () => askVolume(c.gain ?? 1, g => set({ gain: g })) },
    { label: 'Pitch and speed', key: semis(c.pitch) + (c.warp ? ' warp' : ''), run: () => askPitch(c.pitch || 0, !!c.warp, (p, w) => set({ pitch: p, warp: w })) },
    { label: 'Volume envelope', key: (c.envelope || []).length ? 'On' : '', run: () => askEnvelope(id, i, c, e => set({ envelope: e })) },
    { sep: true },
    ...Object.keys(MODE_NAMES).map(m => ({ label: `${MODE_NAMES[m]}: ${MODE_TIP[m].toLowerCase()}`, key: m === mode ? 'On' : '', run: () => set({ mode: m }) })),
    { label: c.loop ? 'Stop looping' : 'Loop it', key: c.loop ? 'On' : '', run: () => set({ loop: !c.loop }) },
    { sep: true },
    ...Object.entries(FOLLOW_NAMES).map(([v, n]) => ({ label: `Follow: ${n}`, key: follow === +v ? 'On' : '', run: () => set({ follow: +v }) })),
    { label: 'Follow timing', key: `${fcount} play${fcount > 1 ? 's' : ''}, ${fchance}%`, run: () => askFollow(c, set) },
    { sep: true },
    { label: 'Replace Sound...', run: () => pickClipFile(id, i) },
    { label: 'Delete', run: () => clipApi('/app/clips/remove', { track: id, slot: i }).then(j => j && toast('Deleted the clip.', 'ok', { label: 'Undo', run: () => undoStep(false) })) },
  ];
}
function pickClipFile(id, i) {
  const inp = SM.clipIn ||= h('input', { type: 'file', accept: 'audio/*,.wav,.mp3,.flac,.ogg,.oga,.m4a,.aac,.aif,.aiff', multiple: '', hidden: '' });
  if (!inp.isConnected) document.body.append(inp);
  inp.value = '';
  // One stable handler reading the pending slot off the input: a second
  // pick started before the first dialog answered retargets the pending
  // pick wholesale, so a file can never land in the earlier slot.
  if (!inp.onchange) inp.onchange = () => { const p = inp._pick; if (p && inp.files.length) addClipFiles(p.id, p.slot, [...inp.files]); };
  inp._pick = { id, slot: i };
  inp.click();
}
// Each file goes into the slot it was dropped on, the rest into the next
// empty slots below it.
async function addClipFiles(id, slot, files) {
  let at = slot;
  const many = files.slice(0, 16);
  for (const f of many) {
    if (f.size > 256 * 1024 * 1024) { toast(`${f.name} exceeds 256 MB.`, 'bad'); continue; }
    try {
      const had = !!clipAt(id, at); // landing on a clip replaces it: offer Undo, like Delete does
      const q = new URLSearchParams({ track: id, slot: String(at), name: f.name });
      const r = await fetch('/app/clips/add?' + q, { method: 'POST', headers: { 'X-Etcher': '1', 'Content-Type': 'application/octet-stream' }, body: f });
      const j = await r.json().catch(() => ({}));
      if (!r.ok) throw new Error(j.error || `${r.status} ${r.statusText}`);
      if (SM.data && j.session) { sessShown = ++sessSent; SM.data.session = j.session; paintSession(); }
      const sec = +j.seconds || 0;
      toast(`Added ${f.name.replace(/\.[^.]+$/, '')}${sec ? ` (${sec < 60 ? `${sec.toFixed(1)} seconds` : fmtLen(sec)})` : ''}.`, 'ok', had ? { label: 'Undo', run: () => undoStep(false) } : undefined);
      at = (Number.isInteger(j.slot) ? j.slot : at) + 1;
      while (clipAt(id, at)) at++;
    } catch (e) { toast(`${f.name}: ${e.message}`, 'bad'); }
  }
  if (many.length < files.length) toast(`Added the first ${many.length} of ${files.length} sounds.`, 'info');
}
function askText(title, val, ph, run) {
  const inp = h('input', { class: 'in', value: val, placeholder: ph, 'aria-label': title, maxlength: '64' });
  const d = dialog(title, inp, [{ label: 'Cancel', kind: 'ghost' }, { label: 'Save', kind: 'pri', run: () => run(inp.value.trim()) }]);
  inp.addEventListener('keydown', e => { if (e.key === 'Enter') { e.preventDefault(); run(inp.value.trim()); d.close(); } });
  setTimeout(() => { inp.focus(); inp.select(); }, 0);
}
function askVolume(gain, run) {
  const inp = h('input', { class: 'in', value: (20 * Math.log10(Math.max(1e-6, gain))).toFixed(1), inputmode: 'decimal', 'aria-label': 'Volume in dB' });
  const go = () => {
    const v = parseDb(inp.value);
    if (v == null) { toast('Enter a level in dB, like -6 or -inf.', 'bad'); return false; }
    if (v > 6.05) toast('The loudest is +6 dB, so it stops there.', 'info');
    run(v === -Infinity ? 0 : Math.pow(10, Math.min(6, Math.max(-60, v)) / 20));
  };
  const body = h('div', { class: 'stack' }, h('p', { class: 'muted', text: 'Clip level. 0 = as recorded, -6 = about half, +6 = most.' }), inp);
  const d = dialog('Clip volume', body, [{ label: 'Cancel', kind: 'ghost' }, { label: 'Save', kind: 'pri', run: go }]);
  inp.addEventListener('keydown', e => { if (e.key !== 'Enter') return; e.preventDefault(); if (go() !== false) d.close(); });
  setTimeout(() => { inp.focus(); inp.select(); }, 0);
}
// Pitch moves speed with it, as on tape (Live's Re-Pitch); Warp keeps the
// clip's length and shifts only the pitch.
function askPitch(pitch, warpOn, run) {
  const inp = h('input', { class: 'in', value: String(+pitch.toFixed(2)), inputmode: 'decimal', 'aria-label': 'Pitch in semitones' });
  const read = () => { const t = inp.value.trim().replace(',', '.').replace(/\s*st$/i, ''); return /^[+-]?(\d+\.?\d*|\.\d+)$/.test(t) ? +t : NaN; };
  const note = h('p', { class: 'muted', role: 'status' });
  let warp = !!warpOn;
  const warpBox = h('div', { class: 'seg', role: 'group', 'aria-label': 'Warp' },
    h('button', { type: 'button', 'data-v': '0', text: 'Off' }),
    h('button', { type: 'button', 'data-v': '1', text: 'Warp' }));
  const show = () => {
    const v = read();
    if (!Number.isFinite(v)) { note.textContent = 'Enter a number from -24 to 24.'; return; }
    const p = clamp(v, -24, 24);
    note.textContent = warp ? 'Keeps the clip length; only the pitch changes.' : `Plays at ${Math.round(100 * Math.pow(2, p / 12))}% speed.`;
  };
  const pick = v => { warp = v === '1'; seg(warpBox, v, pick); show(); };
  seg(warpBox, warp ? '1' : '0', pick);
  const put = v => { inp.value = String(+clamp(v, -24, 24).toFixed(2)); show(); };
  const go = () => {
    const v = read();
    if (!Number.isFinite(v)) { toast('Enter semitones, like -5 or 12.', 'bad'); return false; }
    if (Math.abs(v) > 24) toast('Pitch goes from -24 to 24, so it stops there.', 'info');
    run(clamp(v, -24, 24), warp);
  };
  const marks = h('div', { class: 'seg', role: 'group', 'aria-label': 'Common pitches' }, ...[-12, -6, 0, 6, 12].map(v => h('button', { type: 'button', text: v > 0 ? `+${v}` : String(v), onclick: () => put(v) })));
  const body = h('div', { class: 'stack' }, h('p', { class: 'muted', text: 'In semitones. Without warp, higher also plays faster and lower plays slower, like tape.' }), inp, marks,
    h('p', { class: 'muted', text: 'Warp keeps the clip length when the pitch changes.' }), warpBox, note);
  show();
  inp.addEventListener('input', show);
  const d = dialog('Pitch and speed', body, [{ label: 'Cancel', kind: 'ghost' }, { label: 'Save', kind: 'pri', run: go }]);
  inp.addEventListener('keydown', e => {
    if (e.key === 'ArrowUp' || e.key === 'ArrowDown') { e.preventDefault(); put((read() || 0) + (e.key === 'ArrowUp' ? 1 : -1) * (e.shiftKey ? 0.1 : 1)); return; }
    if (e.key !== 'Enter') return;
    e.preventDefault(); if (go() !== false) d.close();
  });
  setTimeout(() => { inp.focus(); inp.select(); }, 0);
}
// The clip's volume over its length, drawn over its sound. Halfway up is the
// level as recorded, the top is +6 dB.
async function askEnvelope(id, slot, c, run) {
  let wave;
  try { wave = await api(`/app/clips/wave?track=${encodeURIComponent(id)}&slot=${slot}`); } catch (e) { toast(e.message, 'bad'); return; }
  const len = Math.max(0.001, +wave.seconds || 0), MAX = 64;
  let pts = (c.envelope || []).map(p => ({ t: Math.min(len, p.t), v: p.v }));
  const cv = h('canvas', { 'aria-hidden': 'true' }), dots = h('div', { class: 'envdots' });
  const box = h('div', { class: 'envbox', role: 'group', 'aria-label': 'Volume envelope' }, cv, dots);
  const note = h('p', { class: 'muted', role: 'status' });
  const help = 'Double-click to add a point. Drag to move it, Delete to remove it.';
  const say = p => { note.textContent = p ? `${p.t.toFixed(2)} s, ${db(p.v)}` : pts.length ? `${pts.length} point${pts.length > 1 ? 's' : ''}` : 'No points, so the level stays as it is.'; };
  const paint = () => {
    const w = box.clientWidth, ht = box.clientHeight, r = devicePixelRatio || 1;
    if (!w) return;
    cv.width = Math.round(w * r); cv.height = Math.round(ht * r);
    const g = cv.getContext('2d'), cs = getComputedStyle(box), v = n => cs.getPropertyValue(n).trim();
    g.scale(r, r);
    g.globalAlpha = 0.4; g.fillStyle = v('--st1') || cs.color;
    const n = wave.peaks.length || 1;
    wave.peaks.forEach((p, k) => { const y = Math.max(1, p * ht * 0.92); g.fillRect(k * w / n, (ht - y) / 2, Math.max(1, w / n), y); });
    g.globalAlpha = 1; g.strokeStyle = v('--edge') || cs.color; g.lineWidth = 1;
    g.beginPath(); g.moveTo(0, ht / 2); g.lineTo(w, ht / 2); g.stroke();
    const X = p => p.t / len * w, Y = p => (1 - p.v / 2) * ht;
    g.strokeStyle = v('--ac') || cs.color; g.lineWidth = 2; g.beginPath();
    g.moveTo(0, pts.length ? Y(pts[0]) : ht / 2);
    for (const p of pts) g.lineTo(X(p), Y(p));
    g.lineTo(w, pts.length ? Y(pts[pts.length - 1]) : ht / 2); g.stroke();
    for (const p of pts) {
      p.el.style.left = `${p.t / len * 100}%`; p.el.style.top = `${(1 - p.v / 2) * 100}%`;
      p.el.setAttribute('aria-valuenow', p.v.toFixed(2)); p.el.setAttribute('aria-valuetext', `${p.t.toFixed(2)} seconds, ${db(p.v)}`);
    }
  };
  // A point stays between its neighbours, so the order never changes under the pointer.
  const move = (p, t, v) => {
    const k = pts.indexOf(p);
    p.t = clamp(t, k > 0 ? pts[k - 1].t : 0, k < pts.length - 1 ? pts[k + 1].t : len); p.v = clamp(v, 0, 2);
    paint(); say(p);
  };
  const drop = p => {
    const k = pts.indexOf(p);
    if (k < 0) return;
    pts.splice(k, 1); p.el.remove(); paint(); say();
    const next = pts[Math.min(k, pts.length - 1)]; if (next) next.el.focus(); else box.focus();
  };
  const arm = p => {
    p.el = h('div', { class: 'envdot', role: 'slider', tabindex: '0', 'aria-label': 'Envelope point', 'aria-valuemin': '0', 'aria-valuemax': '2' });
    p.el.onfocus = () => say(p);
    p.el.ondblclick = e => e.stopPropagation();
    p.el.onpointerdown = e => {
      if (e.button) return;
      e.preventDefault(); p.el.focus(); p.el.setPointerCapture(e.pointerId);
      const r = box.getBoundingClientRect(), x0 = e.clientX, y0 = e.clientY, t0 = p.t, v0 = p.v;
      drag(p.el, ev => move(p, t0 + (ev.clientX - x0) / r.width * len, v0 - (ev.clientY - y0) / r.height * 2));
    };
    p.el.onkeydown = e => {
      const s = e.shiftKey ? 0.2 : 1, by = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, 1], ArrowDown: [0, -1] }[e.key];
      if (by) { e.preventDefault(); e.stopPropagation(); move(p, p.t + by[0] * s * len / 100, p.v + by[1] * s * 0.05); }
      else if (e.key === 'Delete' || e.key === 'Backspace') { e.preventDefault(); e.stopPropagation(); drop(p); }
    };
    dots.append(p.el);
  };
  const add = (t, v) => {
    if (pts.length >= MAX) { toast(`An envelope holds up to ${MAX} points.`, 'info'); return; }
    const p = { t: clamp(t, 0, len), v: clamp(v, 0, 2) }, k = pts.findIndex(q => q.t > p.t);
    pts.splice(k < 0 ? pts.length : k, 0, p); arm(p); paint(); p.el.focus();
  };
  box.ondblclick = e => { const r = box.getBoundingClientRect(); add((e.clientX - r.left) / r.width * len, 2 * (1 - (e.clientY - r.top) / r.height)); };
  // The same add for the keyboard: halfway through the widest gap, on the line.
  const addBtn = h('button', { type: 'button', class: 'btn ghost', text: 'Add point', onclick: () => {
    if (!pts.length) { add(0, 1); return; }
    const at = [0, ...pts.map(p => p.t), len]; let k = 0;
    for (let j = 1; j < at.length - 1; j++) if (at[j + 1] - at[j] > at[k + 1] - at[k]) k = j;
    const a = pts[k - 1], b = pts[k];
    add((at[k] + at[k + 1]) / 2, a && b ? (a.v + b.v) / 2 : (a || b).v);
  } });
  box.tabIndex = -1;
  pts.forEach(arm);
  const body = h('div', { class: 'stack' }, h('p', { class: 'muted', text: help }), box, h('div', { class: 'envfoot' }, note, addBtn));
  const ro = new ResizeObserver(() => { if (box.isConnected) paint(); else ro.disconnect(); });
  dialog('Volume envelope', body, [
    { label: 'Clear', kind: 'ghost', run: () => { pts = []; dots.replaceChildren(); paint(); say(); return false; } },
    { label: 'Cancel', kind: 'ghost' },
    { label: 'Save', kind: 'pri', run: () => { run(pts.map(p => ({ t: p.t, v: p.v }))); } },
  ]);
  ro.observe(box); say();
}
// Follow action, as in Live: when this clip finishes, launch the clip below
// or above it, or stop this track, after a set number of plays and with a chance.
function askFollow(c, set) {
  let follow = c.follow || 0;
  const segBox = h('div', { class: 'seg', 'aria-label': 'Follow action' }, ...Object.entries(FOLLOW_NAMES).map(([v, n]) => h('button', { type: 'button', 'data-v': v, text: n })));
  const pick = v => { follow = +v; seg(segBox, v, pick); };
  seg(segBox, String(follow), pick);
  const countIn = h('input', { class: 'in', value: String(c.follow_count ?? 1), inputmode: 'numeric', 'aria-label': 'Plays before following' });
  const chanceIn = h('input', { class: 'in', value: String(c.follow_chance ?? 100), inputmode: 'numeric', 'aria-label': 'Follow chance in percent' });
  const go = () => {
    // Whole numbers only: "3abc" is rejected, not read as 3.
    const whole = v => { const s = String(v).trim(); return /^-?\d+$/.test(s) ? parseInt(s, 10) : NaN; };
    const count = whole(countIn.value), chance = whole(chanceIn.value);
    if (!Number.isFinite(count) || !Number.isFinite(chance)) { toast('Enter whole numbers.', 'bad'); return false; }
    if (count < 1 || count > 16) toast('Plays go from 1 to 16, so it stops there.', 'info');
    if (chance < 0 || chance > 100) toast('Chance goes from 0 to 100, so it stops there.', 'info');
    set({ follow, follow_count: Math.min(16, Math.max(1, count)), follow_chance: Math.min(100, Math.max(0, chance)) });
  };
  const body = h('div', { class: 'stack' },
    h('p', { class: 'muted', text: 'When this clip finishes playing, follow on or stop this track. Next and previous use the clip slot below or above; no clip there stops the track.' }),
    segBox,
    h('p', { class: 'muted', text: 'Plays before following (1-16)' }), countIn,
    h('p', { class: 'muted', text: 'Chance it follows, in % (0-100)' }), chanceIn);
  const d = dialog('Follow action', body, [{ label: 'Cancel', kind: 'ghost' }, { label: 'Save', kind: 'pri', run: go }]);
  for (const inp of [countIn, chanceIn]) inp.addEventListener('keydown', e => { if (e.key !== 'Enter') return; e.preventDefault(); if (go() !== false) d.close(); });
  setTimeout(() => { countIn.focus(); countIn.select(); }, 0);
}
// Track Delay, as in Live: hold this strip back by a few milliseconds, to line it up with another.
function askDelay(id, ms) {
  const inp = h('input', { class: 'in', value: String(Math.round(ms * 10) / 10), inputmode: 'decimal', 'aria-label': 'Delay in milliseconds' });
  const go = () => {
    const v = parseFloat(String(inp.value).replace(',', '.'));
    if (!Number.isFinite(v) || v < 0) { toast('Enter milliseconds (0 to 1000).', 'bad'); return false; }
    if (v > 1000) toast('The longest delay is 1000 ms, so it stops there.', 'info');
    act(id, { delay: Math.min(1000, v) });
  };
  const body = h('div', { class: 'stack' }, h('p', { class: 'muted', text: 'Holds this track back (sends too) to match a slower one. 0 = no delay.' }), inp);
  const d = dialog('Track delay', body, [{ label: 'No delay', kind: 'ghost', run: () => act(id, { delay: 0 }) }, { label: 'Cancel', kind: 'ghost' }, { label: 'Save', kind: 'pri', run: go }]);
  setTimeout(() => { inp.focus(); inp.select(); }, 0);
}
function pickColourThen(cur, run) {
  let pick = cur || '';
  const box = colourBox(pick, c => { pick = c; });
  dialog('Colour', box, [{ label: 'Use the track\'s', kind: 'ghost', run: () => run('') }, { label: 'Cancel', kind: 'ghost' }, { label: 'OK', kind: 'pri', run: () => run(pick) }]);
}

// Ctrl+G: group the picked tracks under a new group strip, in one edit so
// it is one undo step. `ids` defaults to the current multi-selection.
async function groupSelected(ids) {
  const s = SM.data.session;
  const want = new Set(ids || selIds());
  const picked = s.tracks.filter(t => want.has(t.id)).map(t => t.id);
  if (picked.length < 2) { toast('Select at least two tracks to group.', 'info'); return; }
  try {
    const j = await sessApi('/app/session/group', { strips: picked });
    paintSession();
    if (j.id) setSel(j.id);
  } catch (e) { toast(e.message, 'bad'); }
}
// Ungroup a group strip: its tracks stay, the group strip goes.
async function ungroupStrip(gid) {
  try {
    await sessApi('/app/session/ungroup', { group: gid });
    paintSession();
  } catch (e) { toast(e.message, 'bad'); }
}
function stripMenu(el) {
  const id = el._id, kind = el._kind, s = SM.data.session;
  if (kind === 'master') return [
    { label: 'Main On/Off', run: () => act(id, { mute: 'toggle' }) },
    { label: 'Reset Volume', run: () => act(id, { volume: 1 }) },
  ];
  if (kind === 'group') {
    const g = (s.groups || []).find(x => x.id === id);
    return [
      { label: 'Rename', key: 'Ctrl+R', run: () => renameStrip(el, el.querySelector('.nm')) },
      { label: 'Colour', run: () => pickColour(id) },
      { label: 'Icon', run: () => pickIcon(id) },
      { label: g && g.delay_ms ? `Track delay (${Math.round(g.delay_ms)} ms)` : 'Track delay', run: () => askDelay(id, (g && g.delay_ms) || 0) },
      { sep: true },
      { label: 'Ungroup tracks', run: () => ungroupStrip(id).then(() => toast(`Ungrouped ${g ? g.name : ''}. Tracks kept.`, 'ok', { label: 'Undo', run: () => undoStep(false) })) },
    ];
  }
  const list = kind === 'track' ? s.tracks : s.returns, i = list.findIndex(x => x.id === id);
  const rows = [
    { label: 'Rename', key: 'Ctrl+R', run: () => renameStrip(el, el.querySelector('.nm')) },
    { label: 'Colour', run: () => pickColour(id) },
    { label: 'Icon', run: () => pickIcon(id) },
    { label: 'Duplicate', key: 'Ctrl+D', run: () => duplicateStrip(id) },
  ];
  if (kind === 'track') {
    const grpIds = SM.multi.has(id) || !SM.multi.size ? selIds() : [id];
    const picked = s.tracks.filter(t => grpIds.includes(t.id)).length;
    rows.push({ label: 'Group tracks', key: 'Ctrl+G', off: picked < 2, run: () => groupSelected(grpIds) });
    if (list[i] && list[i].group) rows.push({ label: 'Ungroup', run: () => ungroupStrip(list[i].group) });
  }
  rows.push(
    { label: list[i] && list[i].delay_ms ? `Track delay (${Math.round(list[i].delay_ms)} ms)` : 'Track delay', run: () => askDelay(id, (list[i] && list[i].delay_ms) || 0) },
    { sep: true },
    { label: 'Move left', off: i <= 0, run: () => moveStrip(id, i - 1) },
    { label: 'Move right', off: i >= list.length - 1, run: () => moveStrip(id, i + 1) },
    { sep: true },
    { label: kind === 'track' ? 'Delete track' : 'Delete return', run: () => deleteStrip(id) },
  );
  return rows;
}
async function moveStrip(id, index) {
  try { await sessApi('/app/session/move', { strip: id, index }); paintSession(); } catch (e) { toast(e.message, 'bad'); }
}
// A deleted strip's own Etcher devices go once its Undo message has gone,
// and only if it was not brought back, so Undo returns the strip whole.
function stripDeleted(id, name) {
  const wait = (({ short: 0.6, long: 1.8 })[S && S.toast_len] || 1) * 9000 + 1000;
  setTimeout(() => {
    const s = SM.data && SM.data.session;
    if (s && [...s.tracks, ...s.returns, ...(s.groups || [])].some(t => t.id === id)) return;
    dropDevices(id).then(loadLists);
  }, wait);
  toast(`Deleted ${name}.`, 'ok', { label: 'Undo', run: () => undoStep(false) });
}
function deleteStrip(id) {
  const s = SM.data.session, x = [...s.tracks, ...s.returns, ...(s.groups || [])].find(t => t.id === id);
  if (!x) return;
  dialog(`Delete ${x.name}?`, h('p', { class: 'muted', text: (s.groups || []).includes(x) ? 'Its tracks stay; they just stop playing through the group.' : s.returns.includes(x) ? 'Every send into it goes too.' : 'Its sound stops playing. Recordings stay where they are.' }), [
    { label: 'Cancel', kind: 'ghost' },
    { label: 'Delete', kind: 'bad', run: () => sessApi('/app/session/remove', { strip: id }).then(() => { paintSession(); stripDeleted(id, x.name); }).catch(e => { toast(e.message, 'bad'); return false; }) },
  ]);
}
function renameStrip(el, head) {
  const b = head.querySelector('b'); if (!b || head.querySelector('input')) return;
  const inp = h('input', { class: 'in', value: b.textContent, 'aria-label': 'Name' });
  b.hidden = true; head.append(inp); inp.focus(); inp.select();
  let done = false;
  const finish = ok => {
    if (done) return; done = true;
    const v = inp.value.trim(); inp.remove(); b.hidden = false;
    if (ok && v && v !== b.textContent) act(el._id, { name: v }).then(ok => ok && syncDevices(el._id, { name: v }));
  };
  // Tab saves and moves on to rename the next strip, Shift+Tab the one before, like Live.
  inp.addEventListener('keydown', e => {
    if (e.key === 'Enter') finish(true);
    else if (e.key === 'Escape') finish(false);
    else if (e.key === 'Tab') {
      e.preventDefault(); finish(true);
      const all = $$('.sess .strip').filter(x => x._kind !== 'master'), i = all.indexOf(el), nx = all[i + (e.shiftKey ? -1 : 1)];
      if (nx) { setSel(nx._id); renameStrip(nx, nx.querySelector('.nm')); }
    }
  });
  inp.addEventListener('blur', () => finish(true));
}
function pickColour(id) {
  const s = SM.data.session, x = [...s.tracks, ...s.returns, ...(s.groups || [])].find(t => t.id === id);
  let pick = x && x.color;
  const box = colourBox(pick, c => { pick = c; });
  dialog('Colour', box, [{ label: 'Cancel', kind: 'ghost' }, { label: 'OK', kind: 'pri', run: () => act(id, { color: pick }) }]);
}
// The icons a track or return can wear, with the name each one shows on hover.
const STRIP_ICONS = {
  wave: 'Waveform', mic: 'Mic', headphones: 'Headphones', speaker: 'Speaker', vol: 'Volume', music: 'Music',
  midi: 'Keys', drum: 'Drums', lines: 'Levels', sliders: 'Sliders', route: 'Return', input: 'Line in',
  plug: 'Plug', game: 'Game', chat: 'Chat', user: 'Person', globe: 'Browser', radio: 'Radio',
  video: 'Video', monitor: 'Screen', phone: 'Phone', bell: 'Alerts', star: 'Star', heart: 'Heart',
  zap: 'Lightning', sparkles: 'Sparkles', flame: 'Flame', moon: 'Moon', disc: 'Disc', layers: 'Layers',
};
// A strip's icon: the one picked, else the stock one for its kind. Routes
// brought over from the old mixer were saved as "app".
function stripIcon(s, kind) {
  const n = s.icon === 'app' ? 'monitor' : s.icon;
  if (n && STRIP_ICONS[n]) return n;
  return kind === 'return' ? 'route' : kind === 'group' ? 'layers' : s.kind === 'midi' ? 'midi' : 'wave';
}
function pickIcon(id) {
  const s = SM.data.session, x = [...s.tracks, ...s.returns, ...(s.groups || [])].find(t => t.id === id);
  if (!x) return;
  const kind = s.returns.includes(x) ? 'return' : (s.groups || []).includes(x) ? 'group' : 'track', std = stripIcon({ ...x, icon: '' }, kind);
  let pick = stripIcon(x, kind);
  const box = h('div', { class: 'icp' });
  for (const [n, label] of Object.entries(STRIP_ICONS)) {
    const b = h('button', { type: 'button', class: n === pick ? 'sel' : '', 'aria-label': label, 'data-tip': n === std ? `${label} (standard)` : label }, icon(n, 'i'));
    b.onclick = () => { pick = n; $$('button', box).forEach(o => o.classList.toggle('sel', o === b)); };
    box.append(b);
  }
  // Picking the stock icon stores nothing, so it follows the strip's kind.
  // The strip's Windows devices follow the icon when it has a matching picture.
  const use = n => act(id, { icon: n }).then(ok => ok && syncDevices(id, { icon: STRIP_DEV_ICON[n] || '' }));
  dialog('Icon', box, [{ label: 'Reset', kind: 'ghost', run: () => use('') }, { label: 'Cancel', kind: 'ghost' }, { label: 'OK', kind: 'pri', run: () => use(pick === std ? '' : pick) }]);
}
async function addStrip(kind, quiet) {
  try {
    const j = await sessApi('/app/session/add', { kind });
    paintSession();
    if (quiet && j.id) setSel(j.id);
    const got = await autoDevice(j.id, kind);
    const el = $$('.sess .strip').find(e => e._id === j.id);
    if (el) { el.scrollIntoView({ inline: 'nearest', behavior: 'smooth' }); if (kind === 'track' && !quiet && !got) setTimeout(() => el._from.click(), 250); }
  } catch (e) { toast(e.message, 'bad'); }
}
// Insert a track like Live does: audio, MIDI or return. It goes in straight away and gets picked.
async function insertStrip(kind) {
  if (kind !== 'midi') return addStrip(kind === 'return' ? 'return' : 'track', true);
  try {
    const j = await sessApi('/app/session/add', { kind: 'midi' });
    paintSession();
    if (j.id) setSel(j.id);
    const el = $$('.sess .strip').find(e => e._id === j.id);
    if (el) el.scrollIntoView({ inline: 'nearest', behavior: 'smooth' });
  } catch (e) { toast(e.message, 'bad'); }
}
