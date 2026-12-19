'use strict';
// The dock under the desk, view toggles and motion settings.
/* ---- the dock under the desk: Devices and Clip tabs, drag its top edge, hide it, one animation setting */

/* ---- view toggles: the row at the bottom right, like Live's. Each button shows or hides
   that section on every track strip; the choices survive a restart with the other view
   choices (the dock's keys). */
const VTB = {};
for (const b of $$('#viewToggles .vtb')) VTB[b.dataset.v] = b;
let VT = {};
try { VT = JSON.parse(lsGet('etcher.views') || '{}'); } catch (e) { VT = {}; }
function vtApply() {
  const mix = $('#v-mixer');
  for (const k in VTB) {
    const on = VT[k] !== false;
    VTB[k].classList.toggle('on', on);
    VTB[k].setAttribute('aria-pressed', String(on));
    mix.classList.toggle('no-' + k, !on);
  }
  // Hiding or showing a section changes how tall the strips need to be: measure again.
  if (dockReady) requestAnimationFrame(() => dockSize(DK.want));
}
// Only the switches that are off are saved, so a new section starts shown for everyone.
function vtSave() {
  const off = {};
  for (const k in VTB) if (VT[k] === false) off[k] = false;
  lsSet('etcher.views', JSON.stringify(off));
}
for (const k in VTB) VTB[k].onclick = () => { VT[k] = VT[k] === false; vtApply(); vtSave(); };
vtApply();
// The panel starts tall enough for a rack inside a rack to show its settings.
// The height key moved to .h2 so everyone gets the new start height once.
const DOCK_H = 250, DOCK_MIN = 150, DOCK_KEY = 'etcher.dock.h2', SPEEDS = { slow: 360, normal: 200, fast: 110 };
const DK = {
  h: Math.max(DOCK_MIN, +lsGet(DOCK_KEY) || DOCK_H),
  want: Math.max(DOCK_MIN, +lsGet(DOCK_KEY) || DOCK_H),
  open: lsGet('etcher.dock.open') !== '0',
  tab: lsGet('etcher.dock.tab') === 'clip' ? 'clip' : 'dev',
  anim: true,
  speed: 'normal',
  style: 'fadeSlide',
  title: 'Devices',
};
// Motion: each choice is 'default' (the Workshop setting every app shares) or one of its own.
const MO_STYLES = ['fadeSlide', 'fade', 'pop', 'slide'], MO_NAMES = { fadeSlide: 'fade and slide', fade: 'fade', pop: 'pop', slide: 'slide' };
const MO = { on: 'default', style: 'default', speed: 'default' };
// Workshop-wide motion defaults live in every app's own copy of the setting,
// so there is nothing to fetch here; Etcher just follows the global setting.
function moGlobal() {
  return { on: true, style: 'fadeSlide', speed: 'normal' };
}
function moLoad() {
  const on = lsGet('etcher.motion.v2.on'), st = lsGet('etcher.motion.v2.style'), sp = lsGet('etcher.motion.v2.speed');
  MO.on = on === '1' || on === '0' ? on : 'default';
  MO.style = MO_STYLES.includes(st) ? st : 'default';
  MO.speed = SPEEDS[sp] ? sp : 'default';
  const g = moGlobal();
  DK.anim = MO.on === 'default' ? g.on : MO.on === '1';
  DK.speed = MO.speed === 'default' ? g.speed : MO.speed;
  DK.style = MO.style === 'default' ? g.style : MO.style;
  document.documentElement.dataset.mstyle = DK.style;
}
function moSet(k, v) { lsSet('etcher.motion.v2.' + k, v); moLoad(); }
moLoad();
// How long a fade and slide runs. Zero when animations are off here, in Etcher's Reduce motion, or in Windows.
function dockMs() {
  if (!DK.anim || (typeof S !== 'undefined' && S && S.reduce_motion) || document.documentElement.dataset.rm === '1') return 0;
  try { if (matchMedia('(prefers-reduced-motion: reduce)').matches) return 0; } catch (e) {}
  return SPEEDS[DK.speed];
}
function dockAnim(el, kind, done) {
  const ms = dockMs();
  clearTimeout(el._at);
  el.classList.remove('in', 'out', kind);
  if (!ms) { if (done) done(); return; }
  el.style.setProperty('--dock-t', ms + 'ms');
  void el.offsetWidth;
  el.classList.add(kind);
  el._at = setTimeout(() => { el.classList.remove(kind); if (done) done(); }, ms + 40);
}
// How much height the strips above can still give up: the smallest spare on any strip, with its clip rows
// at their least and its fader at its shortest (--mx-fdr-min). Negative when the strips already need more
// than the row has; then the row scrolls inside itself (mixer.css). sessRoom.need is the tallest strip at
// that least size, plus what the row adds around it.
function sessRoom() {
  const sess = $('#v-mixer .sess');
  if (!sess || $('#sessArea').hidden || !sess.offsetHeight) return null;
  const fmin = fdrLen('--mx-fdr-min', 120);
  let room = Infinity, need0 = 0;
  for (const st of $$('.strip', sess)) {
    const sl = st._sources || $('.slots', st);
    if (!sl || !st.offsetHeight) continue;
    let bottom = 0;
    for (const c of st.children) { if (c.offsetParent !== st || /absolute|fixed/.test(getComputedStyle(c).position)) continue; bottom = Math.max(bottom, c.offsetTop + c.offsetHeight); }
    const cs = getComputedStyle(st);
    const fd = $('.fdr', st), give = e => e && getComputedStyle(e).flexShrink !== '0' ? Math.max(0, e.offsetHeight - (parseFloat(getComputedStyle(e).minHeight) || 0)) : 0;
    const need = parseFloat(cs.borderTopWidth) + bottom + parseFloat(cs.paddingBottom) + parseFloat(cs.borderBottomWidth) - give(sl) - (fd ? Math.max(0, fd.offsetHeight - fmin) : 0);
    // What the row adds around this strip (the tracks' scrollbar, Main's matching gap), measured against the
    // row's full scroll height so it stays right while the row is scrolling.
    const around = Math.max(0, sess.scrollHeight - st.offsetHeight);
    room = Math.min(room, sess.clientHeight - around - need);
    need0 = Math.max(need0, need + around);
  }
  if (room === Infinity) return null;
  sessRoom.need = need0;
  return Math.floor(room);
}
function fdrLen(name, dflt) { return parseFloat(getComputedStyle($('#v-mixer')).getPropertyValue(name)) || dflt; }
// One fader length for every strip, so tracks, returns and Main always line up: full length when the row
// has room, shorter as the dock grows or the window shrinks, never below --mx-fdr-min. Under 150px the
// dB scale drops every other mark (mixer.css .fdr-short) so its numbers never touch.
function fdrFit() {
  const vm = $('#v-mixer'), sess = $('#v-mixer .sess'), room = sessRoom();
  if (!vm || room == null) return;
  const fmin = fdrLen('--mx-fdr-min', 120), fmax = fdrLen('--mx-fdr-h', 184);
  const f = Math.round(clamp(fmin + room, fmin, fmax));
  vm.style.setProperty('--mx-fdr-fit', f + 'px');
  vm.classList.toggle('fdr-short', f < 150);
  // --sess-min keeps every column tall enough that nothing in a strip is cut at this fader length.
  sess.style.setProperty('--sess-min', Math.ceil(sessRoom.need + f - fmin) + 'px');
}
// On a narrow window the effect picker drops to its own row; the smallest dock grows by that row
// so the space under the header stays the same.
function dockMin() {
  const t = $('#v-mixer .devp .dtabs'), fx = [...$$('#v-mixer .devp .devh .devfx')].find(e => !e.hidden);
  return t && fx && fx.offsetTop > t.offsetTop + 2 ? DOCK_MIN + fx.offsetHeight + 4 : DOCK_MIN;
}
function dockMax() {
  // The session scrolls as one unit. Keep its header and controls reachable
  // while allowing the rack to expand beyond the shortest fader height.
  const min = dockMin(), panel = $('#devPanel'), sess = $('#v-mixer .sess');
  const limit = Math.round(innerHeight * 0.72);
  if (!sess.clientHeight || panel.hidden || panel.classList.contains('shut')) return Math.max(min, limit);
  return Math.max(min, Math.min(limit, panel.offsetHeight + sess.clientHeight - 220));
}
function resetDockSize() {
  lsSet('etcher.dock.expand', '0');
  lsSet(DOCK_KEY, String(DOCK_H));
  DK.want = DOCK_H;
  dockSize(DK.want);
}
function dockSize(v, save, max = dockMax()) {
  const panel = $('#devPanel');
  // Auto-fit until the user deliberately expands the rack. Older builds
  // wrote a forced 340px preference, even for people who never resized it.
  if (!save && !panel.classList.contains('drag') && lsGet('etcher.dock.expand') !== '1') {
    const room = sessRoom();
    if (room != null && !panel.hidden && !panel.classList.contains('shut')) {
      max = Math.max(dockMin(), Math.min(max, panel.offsetHeight + room));
    }
  }
  DK.h = Math.round(clamp(v, dockMin(), max));
  // The height the user chose is kept apart from the height the window allows, so a window made
  // short and then tall again gets the chosen height back instead of staying at the squeezed one.
  if (save) { DK.want = DK.h; lsSet('etcher.dock.expand', '1'); }
  panel.style.setProperty('--dh', DK.h + 'px');
  panel.classList.toggle('compact', DK.h < 215);
  panel.classList.toggle('tall', DK.h >= 330);
  const g = $('#devGrip');
  g.setAttribute('aria-valuemin', String(dockMin())); g.setAttribute('aria-valuenow', String(DK.h)); g.setAttribute('aria-valuemax', String(max));
  if (save) lsSet(DOCK_KEY, String(DK.h));
  fdrFit();
}
let dockWas = false;
function dockSync() {
  const panel = $('#devPanel'), bar = $('#devShow');
  const want = panel.classList.contains('shut') && !panel.hidden;
  const moved = want !== dockWas;
  if (want && !dockWas) dockAnim(bar, 'in');
  dockWas = want;
  bar.hidden = !want;
  // Shut or opened: the faders take back, or give up, the dock's height (measured with the Show bar in place).
  if (moved) fdrFit();
}
function dockShow(on, animate = true) {
  const panel = $('#devPanel'), was = !panel.classList.contains('shut');
  DK.open = on; lsSet('etcher.dock.open', on ? '1' : '0');
  if (on) {
    clearTimeout(panel._at);
    panel.classList.remove('shut', 'out');
    // The Show bar goes first, so the dock's largest size is measured without it.
    $('#devShow').hidden = true;
    if (!was) dockSize(DK.want);
    if (!was && animate) dockAnim(panel, 'in');
    // The dock sits at the foot of the session; if the page was scrolled away from it, bring it back into view.
    if (!was && !panel.hidden) requestAnimationFrame(() => { try { panel.scrollIntoView({ block: 'nearest', behavior: dockMs() ? 'smooth' : 'auto' }); } catch (e) {} });
    if (DK.tab === 'clip') { clipMount(); clipList(); }
  } else if (was && animate && !panel.hidden) dockAnim(panel, 'out', () => { panel.classList.add('shut'); clipLive(); dockSync(); });
  else panel.classList.add('shut');
  if (!on) dockOptions(false);
  clipLive(); dockSync();
}
function dockTab(t, animate = true) {
  DK.tab = t; lsSet('etcher.dock.tab', t);
  const clip = t === 'clip';
  $$('.dtab').forEach(b => { const on = b.dataset.d === t; b.classList.toggle('on', on); b.setAttribute('aria-selected', String(on)); b.tabIndex = on ? 0 : -1; });
  const body = $(clip ? '#clipBody' : '#devBody'), other = $(clip ? '#devBody' : '#clipBody');
  other.hidden = true; body.hidden = false;
  if (animate) dockAnim(body, 'in');
  $('#devFx').hidden = clip; $('#clipFx').hidden = !clip;
  $('#devTitle').textContent = clip ? 'Clip' : DK.title;
  if (clip) { clipMount(); clipList(); }
  clipLive();
}
// One clip editor (window.ClipEditor), mounted once. It lives in the Clips view while that view is open
// and in the dock's Clip tab otherwise. Without it, its place says so calmly.
let clipMounted = false, clipSel = null, clipFiles = [], clipHostNow = null;
const clipHome = () => $(SM.tab === 'clip' ? '#clipHost' : '#clipBody');
function clipMount() {
  if (clipMounted) return true;
  const host = clipHome(), ce = window.ClipEditor;
  if (!ce || typeof ce.mount !== 'function') {
    host.replaceChildren(empty('warn', "The clip editor isn't loaded", 'Etcher could not find it, so the mixer still works. Restart Etcher and it will try again.'));
    return false;
  }
  host.replaceChildren();
  try { ce.mount(host); clipHostNow = host; clipMounted = true; return true; }
  catch (e) { host.replaceChildren(empty('warn', "The clip editor couldn't start", e.message || 'Something went wrong while opening it.')); return false; }
}
function clipLive() {
  const ce = window.ClipEditor; if (!clipMounted || !ce) return;
  const panel = $('#devPanel'), home = clipHome();
  try { if (clipHostNow !== home) { ce.mount(home); clipHostNow = home; } } catch (e) {}
  const on = SM.tab === 'clip' ? !$('#clipArea').hidden
    : DK.tab === 'clip' && !panel.classList.contains('shut') && panel.offsetParent !== null;
  try { if (on) { if (typeof ce.show === 'function') ce.show(); } else if (typeof ce.hide === 'function') ce.hide(); } catch (e) {}
  clipMark();
}
async function clipList() {
  let files = clipFiles;
  try { files = ((await api('/app/editor/files')).files || []); clipFiles = files; } catch (e) {}
  if (!clipList._sel) {
    clipList._sel = Select({ options: [], value: '', placeholder: 'Select a recording', empty: 'No recordings yet. Press Record to make one.', onChange: v => { if (v) openClip(v, true); } });
    $('#clipFx').append(clipList._sel);
  }
  clipList._sel.setOptions(files.filter(f => !f.error).map(f => ({ value: f.name, label: f.name })));
  if (clipSel) clipList._sel.set(clipSel);
  clipSide(files);
  return files;
}
// The Clips view's list: newest first, the open one marked. With no recordings the editor's own message fills the view.
function clipSide(files) {
  const list = $('#clipItems'), area = $('#clipArea'), ok = files.filter(f => !f.error).length;
  area.classList.toggle('none', !files.length);
  $('#clipCount').textContent = files.length ? `${files.length} ${files.length === 1 ? 'file' : 'files'}` : '';
  const len = s => { s = Math.max(0, s || 0); const m = Math.floor(s / 60); return m ? `${m}:${String(Math.floor(s % 60)).padStart(2, '0')}` : `${s.toFixed(1)} s`; };
  const day = t => { if (!t) return ''; const d = new Date(t * 1000), now = new Date(); const tm = d.toLocaleTimeString([], { hour: 'numeric', minute: '2-digit', hour12: true }).toLowerCase(); return d.toDateString() === now.toDateString() ? tm : `${d.toLocaleDateString([], { day: 'numeric', month: 'short' })}, ${tm}`; };
  const cur = window.ClipEditor && window.ClipEditor.name || clipSel;
  list.replaceChildren(...files.map(f => {
    const b = h('button', { type: 'button', class: 'clipit' + (f.error ? ' bad' : '') + (f.name === cur ? ' cur' : ''), role: 'option', 'aria-selected': String(f.name === cur), 'data-tip': f.name, 'data-n': f.name },
      h('b', { text: f.name.replace(/\.wav$/i, '') }),
      h('small', { text: f.error ? "Can't read this file" : [len(f.seconds), f.channels === 1 ? 'Mono' : f.channels === 2 ? 'Stereo' : `${f.channels} channels`, day(f.modified)].filter(Boolean).join('  ·  ') }));
    if (!f.error) b.onclick = () => openClip(f.name);
    return b;
  }));
  list.setAttribute('aria-label', ok ? 'Recordings' : 'No recordings');
}
// Mark the recording the editor has open, whichever way it was opened.
function clipMark() {
  const ce = window.ClipEditor, n = ce && ce.name;
  if (n === clipMark._n) return;
  clipMark._n = n;
  $$('#clipItems .clipit').forEach(b => { const on = b.dataset.n === n; b.classList.toggle('cur', on); b.setAttribute('aria-selected', String(on)); });
  if (n && SM.tab === 'clip' && !clipFiles.some(f => f.name === n)) clipList();
}
// Open a recording in the Clips view, or in the dock's Clip tab when it was picked there.
async function openClip(name, inDock) {
  if (inDock && SM.tab === 'session') { dockShow(true); dockTab('clip', false); }
  else if (SM.tab !== 'clip') setTab('clip');
  const ok = clipMount();
  clipLive();
  const files = await clipList();
  if (!name) { const f = files.find(x => !x.error); name = f && f.name; }
  if (!name) return;
  if (!ok) { clipSel = name; if (clipList._sel) clipList._sel.set(name); return false; }
  let opened = false;
  try { opened = await window.ClipEditor.open(name); } catch (e) { toast(e.message || 'That recording would not open.', 'bad'); }
  // The picker moves only when the editor really opened it, so it never names a file that is not open.
  if (opened) { clipSel = name; if (clipList._sel) clipList._sel.set(name); }
  else if (clipList._sel) clipList._sel.set(clipSel || '');
  clipMark();
  return opened;
}

// Drag the top edge to resize. Double-click resets. Arrow keys nudge.
(() => {
  const grip = $('#devGrip'), panel = $('#devPanel');
  grip.addEventListener('pointerdown', e => {
    if (e.button !== 0) return;
    e.preventDefault(); grip.setPointerCapture(e.pointerId);
    const y0 = e.clientY, h0 = DK.h, max = dockMax();
    panel.classList.add('drag'); document.body.classList.add('rs-y');
    const mv = ev => dockSize(h0 + (y0 - ev.clientY), false, max);
    const up = ev => {
      panel.classList.remove('drag'); document.body.classList.remove('rs-y');
      if (ev.type !== 'pointerup') dockSize(h0);
      else if (ev.clientY !== y0 || DK.h !== h0) dockSize(h0 + y0 - ev.clientY, true, max);
    };
    drag(grip, mv, up);
  });
  grip.addEventListener('dblclick', () => resetDockSize());
  grip.addEventListener('keydown', e => {
    const d = { ArrowUp: 16, ArrowDown: -16, PageUp: 64, PageDown: -64 }[e.key];
    if (d) { e.preventDefault(); dockSize(DK.h + d, true); }
    else if (e.key === 'Home') { e.preventDefault(); resetDockSize(); }
  });
  // Re-fit on every window resize, aiming for the chosen height; one measure per frame.
  let rz = 0;
  addEventListener('resize', () => { if (!rz) rz = requestAnimationFrame(() => { rz = 0; dockSize(DK.want); }); });
})();

// Options pop-over: animations on or off, how fast, and the height reset.
let dopt = null;
function dockOptions(open) {
  if (NP.on) {
    if (!open) { npHide(NP.k.dopt); return; }
    if (npJustClosed($('#devOpt'))) return;
    const b = $('#devOpt').getBoundingClientRect();
    NP.k.dopt = dopt = npOpen('dopt', $('#devOpt'), {}, { place: b.top > 240 ? 'above' : 'below', align: 'right', onClose: () => { dopt = null; $('#devOpt').setAttribute('aria-expanded', 'false'); } });
    $('#devOpt').setAttribute('aria-expanded', 'true');
    return;
  }
  if (POPUP && !open && dopt) { pvClose(); return; }
  if (!open) { if (dopt) { const d = dopt; dopt = null; $('#devOpt').setAttribute('aria-expanded', 'false'); dockAnim(d, 'out', () => d.remove()); } return; }
  if (dopt) return;
  const speed = h('div', { class: 'seg' }, ...[['slow', 'Slow'], ['normal', 'Normal'], ['fast', 'Fast']].map(([v, t]) => h('button', { type: 'button', 'data-v': v, text: t })));
  const paintSpeed = () => { seg(speed, DK.speed, v => { moSet('speed', v); paintSpeed(); }); speed.classList.toggle('dis', !DK.anim); $$('button', speed).forEach(b => b.disabled = !DK.anim); };
  const reset = h('button', { class: 'btn sm', type: 'button', text: 'Reset height' });
  reset.onclick = () => POPUP ? post({ t: 'relay', name: 'dockreset' }) : resetDockSize();
  const d = h('div', { class: 'dopt', role: 'dialog', 'aria-label': 'Panel options' },
    h('div', { class: 'r' }, h('b', { text: 'Animations' }), sw(DK.anim, 'Panel animations', v => { moSet('on', v ? '1' : '0'); paintSpeed(); })),
    h('div', { class: 'r' }, h('b', { text: 'Speed' }), speed),
    h('div', { class: 'r' }, h('b', { text: 'Height' }), reset),
    h('small', { text: 'Drag top edge to resize. Double-click resets.' }));
  paintSpeed();
  document.body.append(d);
  const b = $('#devOpt').getBoundingClientRect();
  d.style.right = Math.max(8, innerWidth - b.right) + 'px';
  if (b.top > 240) d.style.bottom = (innerHeight - b.top + 6) + 'px'; else d.style.top = (b.bottom + 6) + 'px';
  $('#devOpt').setAttribute('aria-expanded', 'true');
  dopt = d; dockAnim(d, 'in');
}
document.addEventListener('pointerdown', e => { if (dopt && !e.target.closest('.dopt,#devOpt')) dockOptions(false); }, true);

$('#devOpt').onclick = () => dockOptions(!dopt);
$('#devHide').onclick = () => dockShow(false);
$('#devShow').onclick = () => dockShow(true);
$$('.dtab').forEach(b => {
  b.onclick = () => dockTab(b.dataset.d);
  b.onkeydown = e => { if (e.key === 'ArrowLeft' || e.key === 'ArrowRight') { e.preventDefault(); const t = b.dataset.d === 'dev' ? 'clip' : 'dev'; dockTab(t); $(`.dtab[data-d="${t}"]`).focus(); } };
});

// Mouse wheel over the dock scrolls the row sideways, unless something under the pointer still has vertical room.
$('#devBody').addEventListener('wheel', e => {
  const dy = e.deltaY || 0;
  if (!dy || e.ctrlKey || Math.abs(e.deltaX) > Math.abs(dy)) return;
  const stop = $('#devBody').parentNode;
  for (let n = e.target; n && n !== stop; n = n.parentElement) {
    const cs = getComputedStyle(n);
    if (/(auto|scroll)/.test(cs.overflowY) && n.scrollHeight > n.clientHeight + 1 && (dy < 0 ? n.scrollTop > 0 : n.scrollTop < n.scrollHeight - n.clientHeight - 1)) return;
    if (/(auto|scroll)/.test(cs.overflowX) && n.scrollWidth > n.clientWidth + 1 && (dy < 0 ? n.scrollLeft > 0 : n.scrollLeft < n.scrollWidth - n.clientWidth - 1)) { e.preventDefault(); n.scrollLeft += dy; return; }
  }
}, { passive: false });

// The dock's keys (Shift+Tab, F12, Ctrl+Alt+3 and 4) and Tab live in keys.js.

dockSize(DK.h);
if (!DK.open) $('#devPanel').classList.add('shut');
dockTab(DK.tab, false);
dockSync();
dockReady = true;
if (SM.tab === 'clip') setTab('clip');
