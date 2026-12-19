'use strict';
// The whole desk, transport, device panel and view tabs.
/* ---- the whole desk */
// SM.multi holds the extra strips picked with Ctrl-click or Shift-click, like Live.
// Their faders move together, and S, C and 0 act on all of them.
SM.multi = new Set();
function setSel(id, e) {
  const order = () => { const s = SM.data && SM.data.session; return s ? [...displayItems(s).map(x => x.k), ...s.returns.map(x => x.id)] : []; };
  if (e && id !== 'master' && (e.ctrlKey || e.shiftKey)) {
    const m = SM.multi;
    if (!m.size && SM.sel && SM.sel !== 'master') m.add(SM.sel);
    if (e.shiftKey && SM.sel && SM.sel !== 'master') {
      const ids = order(), a = ids.indexOf(SM.sel), b = ids.indexOf(id);
      if (a >= 0 && b >= 0) { m.clear(); for (let i = Math.min(a, b); i <= Math.max(a, b); i++) m.add(ids[i]); }
    } else if (m.has(id) && m.size > 1) {
      m.delete(id);
      if (SM.sel === id) id = [...m][m.size - 1];
    } else m.add(id);
    if (m.size < 2) m.clear();
    SM.sel = id; lsSet('etcher.sel', id); paintSession();
    return;
  }
  const had = SM.multi.size;
  SM.multi.clear();
  if (SM.sel === id && !had) return;
  SM.sel = id;
  lsSet('etcher.sel', id);
  paintSession();
}
function selAll() {
  const s = SM.data && SM.data.session; if (!s) return;
  SM.multi = new Set([...s.tracks, ...s.returns, ...(s.groups || [])].map(x => x.id));
  if (SM.multi.size < 2) SM.multi.clear();
  if (SM.sel === 'master' && SM.multi.size) SM.sel = [...SM.multi][0];
  paintSession();
}
// The strips a key acts on: every picked one, or just the selected one.
function selIds(withMain) {
  if (SM.multi.size) return [...SM.multi];
  return SM.sel && (withMain || SM.sel !== 'master') ? [SM.sel] : [];
}
function paintTransport() {
  const ce = window.ClipEditor, playing = !!(ce && ce.playing), recording = !!(SM.data && SM.data.recording), run = $('#mRun');
  run.setAttribute('aria-pressed', String(playing));
  run.setAttribute('aria-label', playing ? 'Pause recording' : 'Play recording');
  run.dataset.tip = playing ? 'Pause recording' : 'Play recording';
  const shape = playing ? '<path d="M7 5h4v14H7zM13 5h4v14h-4z"/>' : '<path d="M7.5 5v14l11-7z" stroke-linejoin="round"/>';
  if (run.dataset.playing !== String(playing)) {
    run.dataset.playing = String(playing);
    run.querySelector('svg').innerHTML = shape;
  }
  $('#mStop').disabled = !(ce && ce.name) && !recording;
  $('#mRun').disabled = recording;
  $('#mRec').disabled = recording;
  $('#mRec').setAttribute('aria-pressed', String(recording));
  const tap = $('#mTap');
  if (tap && typeof S !== 'undefined' && S && S.tempo_bpm) tap.dataset.tip = `Tap tempo. Now ${S.tempo_bpm} BPM.`;
}
addEventListener('etcher:clip-playback', paintTransport);
paintTransport();
// Strips in screen order in the lanes: a group sits just before its first
// track; folded, the group shows alone and its tracks are hidden. A group
// with no tracks left shows nothing.
function displayItems(s) {
  const groups = s.groups || [], seen = new Set(), items = [];
  s.tracks.forEach((t, i) => {
    const g = t.group ? groups.find(x => x.id === t.group) : null;
    if (g && !seen.has(g.id)) {
      seen.add(g.id);
      items.push({ k: g.id, kind: 'group', s: g, i: groups.indexOf(g) });
    }
    if (g && g.collapsed) return;
    items.push({ k: t.id, kind: 'track', s: t, i });
  });
  return items;
}
// A strip element leaving its lane (delete, undo, another set, a folded group): stop
// watching its meter canvas and drop what is kept for it by id. Peak and multi go only
// when the strip is really gone from the session, so folding a group (which hides its
// tracks) keeps them (09-14).
function stripGone(key, el) {
  const id = (el && el._id) || key;
  if (!id || id === 'master' || id === '|empty') return;
  vmForgetStrip(el);
  const s = SM.data && SM.data.session;
  if (s && (s.tracks.some(t => t.id === id) || s.returns.some(r => r.id === id) || (s.groups || []).some(g => g.id === id))) return;
  if (SM.peak) delete SM.peak[id];
  if (SM.multi) SM.multi.delete(id);
}
// Show the configured sends in the space above each return's output.
function returnSources(el, session, id) {
  const sources = session.tracks.filter(t => {
    const send = t.sends && t.sends[id];
    return send && !send.off && send.level > 0;
  });
  const folded = t => (session.groups || []).find(g => g.id === t.group && g.collapsed);
  const key = JSON.stringify(sources.map(t => [t.id, t.name, t.color, folded(t)?.id, folded(t)?.name]));
  if (el._sourcesKey === key) return;
  el._sourcesKey = key;
  const list = h('div', { class: 'return-sources' }, h('div', { class: 'lab', text: 'Sends from' }));
  for (const t of sources) {
    const group = folded(t), dest = group || t;
    const tip = group ? t.name + ' is folded into ' + group.name + '. Select the group.' : 'Select ' + t.name;
    const row = h('button', { type: 'button', text: t.name, 'data-tip': tip, 'aria-label': tip });
    row.style.setProperty('--source', colCss(t.color) || 'var(--blue)');
    row.onclick = e => {
      e.stopPropagation();
      setSel(dest.id);
      const target = stripEl(dest.id);
      if (target) target.scrollIntoView({ block: 'nearest', inline: 'nearest' });
    };
    list.append(row);
  }
  if (!sources.length) list.append(h('span', { text: 'None' }));
  if (el._sources) el._sources.replaceWith(list);
  else el.insertBefore(list, el._io);
  el._sources = list;
}

function paintSession(force) {
  const d = SM.data, lanes = $('#lanes');
  if (!d) {
    if (SM.err) { lanes.innerHTML = ''; lanes.append(h('div', { class: 'card', style: 'flex:1' }, empty('warn', "Couldn't reach the mixer", SM.err))); }
    return;
  }
  const s = d.session, L = d.live || { strips: [], ports: [], rate: 0 };
  // Polls land every second even when nothing moved; repainting every strip then
  // cost more than the change. The meter line moves the meters on its own, so a
  // skipped repaint loses nothing visible. Forced calls (mid-drag layout) pass.
  const recSec = Math.round(Math.max(0, ...(L.strips || []).map(x => x.rec || 0)));
  // Live strip state (playing, clip slot, detail) and the multi-selection move without
  // the saved session changing, so the gate has to see them or a launched clip and a
  // Ctrl-click never repaint (09-1, 09-6). SM.err is in here too, so a failed poll
  // shows at once and clears on the next good one (09-17).
  const liveSig = (L.strips || []).map(x => [x.id, x.state, x.detail, x.rec != null, x.clip && x.clip.slot]);
  const sig = JSON.stringify([s, SM.sel, SM.multi ? [...SM.multi].sort().join(',') : '', SM.optsVer, d.running, d.error, d.recording, recSec, liveSig, SM.err,
    (L.ports || []).filter(p => p.state === 'error').map(p => p.name + p.detail),
    typeof MIDI_PORTS !== 'undefined' ? MIDI_PORTS : null]);
  if (!force && sig === paintSession._sig) return;
  paintSession._sig = sig;
  const live = {}; for (const x of L.strips || []) live[x.id] = x;
  MT.fb = live; MT.els = null; meterKick();
  // Mixer status stays separate from recording playback controls.
  const playing = (L.strips || []).filter(x => x.state === 'live' && s.tracks.some(t => t.id === x.id)).length;
  $('#mTitle').textContent = d.running ? (playing ? `Playing ${playing} of ${s.tracks.length} track${s.tracks.length === 1 ? '' : 's'}` : 'On, waiting for sound') : d.error ? 'The mixer stopped' : 'Mixer is off';
  const recs = (L.strips || []).map(x => x.rec).filter(x => x != null);
  $('#mSub').textContent = d.recording ? `Recording, ${fmtLen(recs.length ? Math.max(...recs) : 0)}` : d.running ? [`on for ${ago(d.since_s || 0)}`, L.rate ? `${(L.rate / 1000).toFixed(L.rate % 1000 ? 1 : 0)} kHz` : ''].filter(Boolean).join(', ') : d.error || 'Start it to play your tracks.';
  paintTransport();
  $('#engStart').disabled = d.running;
  $('#engStop').disabled = !d.running;
  const bad = (L.ports || []).filter(p => p.state === 'error');
  // A poll that failed keeps the last known mixer up; say so instead of looking live (09-17).
  const errText = bad.length ? bad.map(p => `${splitName(p.name)[0]}: ${p.detail}`).join('. ')
    : SM.err ? `Not answering: ${SM.err} Showing the last known mixer.`
      : (d.error && !d.running) ? d.error : '';
  $('#mErr').hidden = !errText;
  $('#mErrText').textContent = errText;
  // Tracks scroll on the left; returns and the master stay pinned on the right, like Live.
  const items = displayItems(s);
  if (!items.length && !s.returns.length) items.unshift({ k: '|empty' });
  SM.rows = clipRows();
  keyed(lanes, items, x => x.k, x => {
    if (x.k === '|empty') return h('div', { class: 'card', style: 'flex:1;min-width:240px' }, empty('lines', 'No tracks yet', 'Add a track, then pick the app or input it listens to and where it plays.', h('button', { class: 'btn pri', onclick: () => addStrip('track') }, icon('plus'), 'Add track')));
    return makeStrip(x.kind, x.k);
  }, (el, x) => {
    if (x.s) paintStrip(el, x.s, x.i, live);
  }, stripGone);
  keyed($('#retStrips'), s.returns.map((r, i) => ({ k: r.id, kind: 'return', s: r, i })), x => x.k, x => makeStrip(x.kind, x.k), (el, x) => { paintStrip(el, x.s, x.i, live); returnSources(el, s, x.k); }, stripGone);
  const ml = $('#masterLane');
  if (!ml._strip) { ml._strip = makeStrip('master', 'master'); ml.append(ml._strip); }
  paintStrip(ml._strip, { ...s.master, id: 'master' }, 0, live);
  laneGap();
  paintDev();
  // Returns and the master keep a gap where a track's sends sit, so every fader lines up.
  $('#v-mixer').style.setProperty('--nsend', String(s.returns.length));
  // Status line: the picked strip's name and colour, like the bottom right of Live.
  const se = SM.sel === 'master' ? ml._strip : $$('.sess .strip').find(c => c._id === SM.sel);
  const sn = se ? (se.querySelector('.nm b') || {}).textContent || 'Main' : 'Main';
  if ($('#mSelName').textContent !== sn) $('#mSelName').textContent = sn;
  $('#mSelChip').style.background = se ? se.style.getPropertyValue('--c') : '';
  // How far the dock can grow depends on how tall the strips are: measure again when that can change.
  const dsig = [s.tracks.length, s.returns.length, (s.groups || []).length, $$('.sess .strip.wide').length, $('#devPanel').hidden].join();
  if (dockReady && dsig !== paintSession._dsig) { paintSession._dsig = dsig; requestAnimationFrame(() => dockSize(DK.h)); }
}
// The master strip leaves room for exactly the tracks' scrollbar, so all bottoms line up.
function laneGap() {
  const ln = $('#lanes');
  const sb = ln ? Math.max(0, ln.offsetHeight - ln.clientHeight) : 0;
  const v = sb + 'px';
  const mx = $('#v-mixer');
  if (mx.style.getPropertyValue('--lane-sb') !== v) mx.style.setProperty('--lane-sb', v);
}
addEventListener('resize', () => requestAnimationFrame(laneGap));
// Live's info line: whatever the pointer is over explains itself at the bottom.
const MHINT = $('#mHint').textContent;
$('#v-mixer').addEventListener('pointerover', e => {
  const t = e.target.closest('[data-tip],[aria-label]');
  const s = t ? t.dataset.tip || t.getAttribute('aria-label') : MHINT;
  if ($('#mHint').textContent !== s) $('#mHint').textContent = s;
});

/* ---- device panel: the selected strip's chain, like Live's device view */
let devSig = '';
// The device or rack you clicked last in the device panel: Delete removes it.
let DSEL = null;
function markPick() {
  const all = $$('#devBody .dev, #devBody .mini');
  // Its own class name: the plain "pick" class restyles every button inside as a choice chip.
  all.forEach(b => b.classList.remove('dpick'));
  if (!DSEL) return;
  const b = DSEL.sel === SM.sel && all.find(x => x.dataset.chain === DSEL.chain && x.dataset.path === DSEL.path);
  if (b) b.classList.add('dpick'); else DSEL = null;
}
function paintDev() { if (MINI.busy) return; paintDev0(); dockSync(); plFor(); markPick(); fitMinis(); if (DEVRO && !DEVRO._on && $('#devBody')) { DEVRO.observe($('#devBody')); DEVRO._on = 1; } }
// The A-E preset row in the device header: the lit letter is the one in use.
function paintPresets() {
  const box = paintDev._pre; if (!box) return;
  const f = FX.data || {}, list = f.presets || [], active = f.active || '';
  $$('button.pre', box).forEach(b => {
    const p = list.find(x => x.key === b.dataset.key);
    b.classList.toggle('on', b.dataset.key === active);
    b.disabled = !p;
    b.setAttribute('aria-pressed', String(b.dataset.key === active));
    b.dataset.tip = p ? `Preset ${p.key}: ${p.name}. Click to recall it, Alt-click to save into it.` : `Preset ${b.dataset.key} is empty. Alt-click to save your devices into it.`;
  });
}
function presetApply(key) { fxPost('/app/fx/preset/apply', { key }, key + ' is on.'); }
function presetSave(key) {
  dialog(`Save into preset ${key}?`,
    h('p', { text: `What you have now replaces everything preset ${key} holds.` }),
    [{ label: 'Cancel', kind: 'ghost' }, { label: 'Save', kind: 'pri', run: () => { fxPost('/app/fx/preset/save', { key }, key + ' saved.'); } }]);
}
function paintDev0() {
  if (SM.data) pvSync();
  const panel = $('#devPanel');
  if (!panel || !SM.data) { if (panel) panel.hidden = true; return; }
  const s = SM.data.session;
  const strip = SM.sel === 'master' ? { ...s.master, id: 'master', name: 'Main' }
    : s.returns.find(r => r.id === SM.sel) || s.tracks.find(t => t.id === SM.sel) || (s.groups || []).find(g => g.id === SM.sel);
  if (!strip) { SM.sel = 'master'; panel.hidden = true; devSig = ''; return; }
  const name = strip.name || 'Main';
  DK.title = `Devices on ${name}`;
  $('#devTitle').textContent = DK.tab === 'clip' ? 'Clip' : DK.title;
  $('#devShowT').textContent = `Show devices on ${name}`;
  // The chain picker lives here, like Live's device view: the strip stays clean.
  if (!paintDev._fx) {
    paintDev._fx = Select({ options: fxOptions(), value: '', placeholder: 'No Devices', onChange: v => act(SM.sel, { effects: v }) });
    const more = h('button', { class: 'icob', id: 'chMore', type: 'button', 'aria-haspopup': 'menu', 'aria-expanded': 'false', 'aria-label': 'Chain options', 'data-tip': 'Chain Options' }, icon('more'));
    more.onclick = () => chainMenu(more);
    // Presets A-E, like the preset row the deck used to have: click a letter to recall it, Alt-click to save into it.
    const pre = h('div', { class: 'preRow', role: 'group', 'aria-label': 'Device Presets' });
    for (const k of ['A', 'B', 'C', 'D', 'E']) {
      const b = h('button', { class: 'btn sm pre', type: 'button', text: k, 'data-key': k });
      b.onclick = e => e.altKey || e.ctrlKey ? presetSave(k) : presetApply(k);
      pre.append(b);
    }
    paintDev._pre = pre;
    $('#devFx').append(pre, paintDev._fx, more);
  }
  paintPresets();
  paintDev._fx.setOptions(fxOptions());
  const chainName = strip.effects || '';
  const f = FX.data;
  const hush = f && (f.muted || f.bypass);
  $('#chMore').classList.toggle('lit', !!hush);
  $('#chMore').dataset.tip = f && f.muted ? 'All devices muted. Click to unmute.' : f && f.bypass ? 'All devices off. Click to turn them on.' : 'Chain Options';
  paintDev._fx.set(chainName);
  const c = f && chainName ? f.chains.find(x => x.name === chainName) : null;
  const body = $('#devBody');
  const sig = JSON.stringify([SM.sel, chainName, c && [c.name, c.about, c.effects.map(e => effSig(e))], f && f.used[chainName], f && f.bypass, f && f.muted]);
  if (sig === devSig) {
    if (c) updateChain(body, c, f.live && f.live[chainName], !!SM.data.running);
    return;
  }
  devSig = sig;
  const positions = new Map();
  const remember = body.dataset.chain === chainName;
  const scrollKey = el => el.parentElement.dataset.path || 'root';
  if (remember) {
    for (const el of $$('.chain,.rkrow', body)) {
      if (el.scrollLeft) positions.set(scrollKey(el), el.scrollLeft);
    }
  }
  body.dataset.chain = chainName;
  body.innerHTML = '';
  panel.hidden = false;
  if (!chainName) body.append(empty('wave', 'No devices yet', `${name} plays plain sound. Pick a chain above.`));
  else if (!c) body.append(empty('warn', `There's no chain called "${chainName}" any more`, 'Pick another chain above.'));
  else { buildChain(body, c, f.used[chainName] || [], name); updateChain(body, c, f.live && f.live[chainName], !!SM.data.running); }
  if (positions.size) {
    for (const el of $$('.chain,.rkrow', body)) el.scrollLeft = positions.get(scrollKey(el)) || 0;
  }
  if (hush) {
    const undo = h('button', { class: 'btn sm', type: 'button' }, f.muted ? 'Unmute' : 'Turn Devices On');
    undo.onclick = () => f.muted ? fxPost('/app/fx/mute', {}, 'Unmuted.') : fxPost('/app/fx/bypass', {}, 'Devices back on.');
    body.prepend(h('div', { class: 'card warnbar', role: 'status' }, icon('warn'), h('span', { text: f.muted ? 'All devices muted.' : 'All devices off. You hear plain sound.' }), undo));
  }
}
async function setMixer(on) {
  if (setMixer.busy) return; setMixer.busy = true;
  try { await api(on ? '/app/routing/start' : '/app/routing/stop', {}); toast(on ? 'Mixer on.' : 'Mixer off.', 'ok'); } catch (e) { toast(e.message, 'bad'); }
  setMixer.busy = false;
  loadSession(); loadState().catch(() => {});
}
$('#engStart').onclick = () => setMixer(true);
$('#engStop').onclick = () => setMixer(false);
$('#mRun').onclick = async () => {
  const ce = window.ClipEditor;
  if (!ce || (!ce.name && !(await openClip(null, true)))) return;
  ce.playToggle();
};
$('#mStop').onclick = async () => {
  const ce = window.ClipEditor;
  if (ce && ce.name) ce.stop();
  if (SM.data && SM.data.recording) await setRecording(false);
};
async function setRecording(on) {
  if (setRecording.busy) return; setRecording.busy = true;
  try {
    const j = await sessApi('/app/record', { on }); paintSession();
    if (!on && !(j && j.recording)) { toast('Recording saved.', 'ok'); if (dockReady) clipList(); }
  } catch (e) { toast(e.message, 'bad'); }
  finally { setRecording.busy = false; }
}
$('#mRec').onclick = () => setRecording(true);
// Tap tempo, like Live: tap a few times in rhythm and the tempo follows.
let tapTimes = [];
$('#mTap').onclick = () => {
  const now = performance.now();
  tapTimes = tapTimes.filter(t => now - t < 2000);
  tapTimes.push(now);
  if (tapTimes.length >= 2) {
    const gaps = tapTimes.slice(1).map((t, i) => t - tapTimes[i]);
    const avg = gaps.reduce((a, b) => a + b, 0) / gaps.length;
    const bpm = Math.round(Math.min(300, Math.max(30, 60000 / avg)));
    if (typeof S !== 'undefined' && S && S.tempo_bpm !== bpm) setS('tempo_bpm', bpm);
    $('#mTap').dataset.tip = `Tempo ${bpm} BPM. Tap again to adjust.`;
  }
};

/* ---- session and patchbay tabs, Live's two faces of the mixer */
const VIEW_AREA = { session: '#sessArea', arr: '#arrArea', clip: '#clipArea', patch: '#patchArea' };
// Signals the patchbay uses to know when its picture is stale. Declared here
// because setTab runs before the patchbay section does.
let patchSig = '';
function setTab(t) {
  if (!VIEW_AREA[t]) t = 'session';
  const was = SM.tab;
  SM.tab = t;
  lsSet('etcher.tab', t);
  for (const [k, sel] of Object.entries(VIEW_AREA)) $(sel).hidden = k !== t;
  $$('.vtab-b').forEach(b => { const on = b.dataset.t === t; b.classList.toggle('on', on); b.setAttribute('aria-selected', String(on)); });
  if (t === 'patch') { patchSig = ''; paintPatch(); mxEnter(); }
  if (t === 'arr' && typeof arrEnter === 'function') arrEnter();
  if (dockReady) {
    if (was !== t) dockAnim($(VIEW_AREA[t]), 'vin');
    if (t === 'clip') { clipMount(); clipList(); }
    clipLive(); dockSync();
    if (t === 'session') requestAnimationFrame(() => dockSize(DK.h));
  }
}
