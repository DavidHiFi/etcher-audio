'use strict';
// Settings and plug-in folders.
/* ================================================================ settings (SETTINGS-C) */
let saveTimer = null, sSaving = null, META = {};
// True while a settings change is waiting to save or still on its way to the app.
const sBusy = () => !!(saveTimer || sSaving);
// True once the app's own settings have been read at least once. Real settings
// always carry a `window` key (null when unset); the boot fallback in init.js
// is complete but omits it on purpose, so a later sync reopens saves by itself.
// Nothing may POST S until this is true: the server fills missing keys with
// defaults, so one early save would overwrite real choices with the
// fallback's defaults (and can trip the autostart/exclusive side effects).
let settingsLoaded = false;
const settingsReal = () => settingsLoaded || !!(S && Object.prototype.hasOwnProperty.call(S, 'window'));
// Exclusive use of Windows devices. The mixer reopens its devices to apply it, so the
// answer comes from the device itself: when Windows refuses, show why and go back.
let exclGen = 0;
async function setExclusive(on) {
  if (!S) return;
  const was = !!S.exclusive_mode;
  if (was === on) return;
  const gen = ++exclGen;
  if (!settingsReal()) { toast("Etcher's settings could not be read yet, so this cannot change. Try again in a moment.", 'bad'); paintEngine(); return; }
  const back = msg => { if (gen !== exclGen) return; toast(msg, 'bad'); S.exclusive_mode = was; paintEngine(); api('/app/settings', S).then(j => { if (j.settings) { META = j; S = j.settings; } paintEngine(); }).catch(() => {}); };
  S.exclusive_mode = on; paintEngine();
  try {
    const j = await api('/app/settings', S);
    if (j.settings) { META = j; S = j.settings; }
    if (gen !== exclGen) { paintEngine(); return; }
    if (on && !S.exclusive_mode) return back('Etcher could not switch to exclusive use.');
  } catch (e) { if (gen === exclGen) { S.exclusive_mode = was; paintEngine(); toast(e.message, 'bad'); } return; }
  paintEngine();
  if (!on) return;
  // Give the mixer a moment to reopen its devices, then look for a refusal.
  // The generation check stops this timer undoing a toggle-off made in the
  // meantime, and stops successive toggles stacking timers.
  setTimeout(async () => {
    if (gen !== exclGen || !S || S.exclusive_mode !== on) return;
    try {
      const j = await api('/app/settings');
      if (gen !== exclGen || !S || S.exclusive_mode !== on) return;
      META = j;
      // Switching exclusive clears the app's refusal list, so anything it
      // holds at this re-read refused this switch.
      const fresh = j.exclusive_refused || [];
      if (fresh.length) back(`Windows would not give ${fresh[0].device} to Etcher alone: ${fresh[0].reason}. Back to shared.`);
      else paintEngine();
    } catch (e) { if (gen === exclGen) toast(e.message, 'bad'); }
  }, 2500);
}
// Every change waiting in one save keeps its old value, so a failed save puts all of them back.
const sPending = new Map();
// Remember a key's old value before a live preview writes S directly, so
// setS keeps the true old value for rollback instead of the previewed one.
const snapS = k => { if (!sPending.has(k)) sPending.set(k, Object.prototype.hasOwnProperty.call(S, k) ? S[k] : undefined); };
let saveDone = [];
function setS(k, v, onOk) {
  if (!settingsReal()) {
    // Drop snapshots taken by live previews (snapS): with no save sent they
    // would otherwise linger and roll back a later, unrelated save.
    sPending.clear();
    if (Date.now() - (setS._gate || 0) > 3000) { setS._gate = Date.now(); toast("Etcher's settings could not be read yet, so nothing was saved. Try again in a moment.", 'bad'); }
    paintSettings(); return;
  }
  settingsLoaded = true;
  if (!sPending.has(k)) sPending.set(k, Object.prototype.hasOwnProperty.call(S, k) ? S[k] : undefined);
  S[k] = v; applyLook(); paintSettings();
  if (onOk) saveDone.push(onOk);
  clearTimeout(saveTimer);
  saveTimer = setTimeout(() => {
    const was = new Map(sPending); sPending.clear();
    const dones = saveDone; saveDone = [];
    saveTimer = null;
    // One save at a time, each built from the choices at its own turn: two quick changes never
    // send the same old whole file twice and the older reply can never land last.
    const run = async () => {
      let ok = false;
      try { const j = await api('/app/settings', S); if (j.settings) META = j; ok = true; }
      catch (e) {
        // The app said no: show why and put the old choices back.
        toast(e.message, 'bad');
        // A key changed again while this save was in flight belongs to the
        // newer save now; rolling it back here would destroy that change.
        for (const [key, old] of was) { if (sPending.has(key)) continue; if (old === undefined) delete S[key]; else S[key] = old; }
        applyLook(); paintSettings();
      }
      settingsAt = Date.now(); setTitle();
      if (was.has('asio_device')) loadLists();
      if (was.has('cue_device')) loadDevices();
      if (POPUP) post({ t: 'relay', name: 'settings' });
      // Success hooks only (a failed save already toasted the rollback).
      if (ok) for (const f of dones) { try { f(); } catch (_) {} }
    };
    const p = sQ.then(run, run);
    sQ = p.catch(() => null); sSaving = p;
    p.finally(() => { if (sSaving === p) sSaving = null; });
  }, 250);
}
let sQ = Promise.resolve();
function themeCard(id) {
  const t = T[id];
  const a1 = t.ac || t.blue, a2 = t.ac2 || t.mauve;
  const b = h('button', { class: 'th hov', type: 'button', 'aria-label': t.name + ' theme' },
    h('div', { class: 'pv', style: `background:#${t.base}` }, h('i', { style: `background:#${t.mantle}` }),
      h('div', {}, h('span', { style: `width:70%;background:linear-gradient(90deg,#${a1},#${a2})` }), h('span', { style: `width:90%;background:#${t.s1}` }), h('span', { style: `width:55%;background:#${t.s0}` }))),
    h('div', { class: 'nm' }, h('span', { text: t.name }), icon('check')));
  b.onclick = () => setS(t.dark ? 'dark_theme' : 'light_theme', id);
  return b;
}
function swatches(box, key) {
  if (!box.children.length) ACCENTS.forEach(a => {
    const b = h('button', { class: 'swc', type: 'button', 'data-a': a, 'aria-label': ACCENT_NAMES[a], 'data-tip': ACCENT_NAMES[a] }, icon('check'));
    b.onclick = () => setS(key, a);
    box.append(b);
  });
  $$('.swc', box).forEach(b => {
    const a = b.dataset.a;
    const c = a === 'theme' ? (key === 'accent' ? (theme.ac || theme.blue) : (theme.ac2 || theme.mauve)) : theme[a];
    b.style.setProperty('--c', '#' + c);
    if (a === 'theme') b.style.setProperty('--swatch', `linear-gradient(135deg,#${theme.ac || theme.blue} 50%,#${theme.ac2 || theme.mauve} 50%)`);
    b.classList.toggle('sel', S[key] === a);
  });
}
// True when the font is installed: text measured in it differs from every fallback it could land on.
function fontFound(name) {
  if (!name) return false;
  const c = fontFound.c || (fontFound.c = document.createElement('canvas').getContext('2d'));
  const w = f => { c.font = '32px ' + f; return c.measureText('mmmmmmmmmwwwwwlli10OQ@').width; };
  return ['monospace', 'serif', 'sans-serif'].every(b => w(`"${name}",${b}`) !== w(b));
}
function fontNote(name) {
  const n = $('#fontNote'); if (!n) return;
  if (!name) { n.textContent = ''; n.className = ''; return; }
  const ok = fontFound(name);
  n.textContent = ok ? 'Found on this PC' : 'Not on this PC'; n.className = ok ? '' : 'bad';
}
function paintSettings() {
  if (!S) return;
  if (!$('#thDark').children.length) { DARK.forEach(id => $('#thDark').append(themeCard(id))); LIGHT.forEach(id => $('#thLight').append(themeCard(id))); }
  $$('#thDark .th').forEach((b, i) => b.classList.toggle('sel', DARK[i] === S.dark_theme));
  $$('#thLight .th').forEach((b, i) => b.classList.toggle('sel', LIGHT[i] === S.light_theme));
  swatches($('#acc1'), 'accent'); swatches($('#acc2'), 'accent2');
  $$('[data-set]').forEach(el => {
    const k = el.dataset.set;
    if (el.classList.contains('seg')) seg(el, S[k], v => setS(k, v));
    else if (el.classList.contains('sw')) { el.setAttribute('aria-checked', String(!!S[k])); el.onclick = () => setS(k, !S[k]); }
    else if (el.type === 'range') {
      setRange(el, k === 'tint' ? Math.round(S.tint * 100) : S[k]);
      el.oninput = () => { fillRange(el); snapS(k); if (k === 'tint') { S.tint = el.value / 100; $('#tintVal').textContent = el.value + '%'; } else { S.scale = +el.value; $('#scaleVal').textContent = el.value + '%'; } applyLook(); };
      el.onchange = () => setS(k, k === 'tint' ? el.value / 100 : +el.value);
    }
    else if (el.type === 'number') {
      // Number rows (the Behaviour timers and caps): show the saved value,
      // commit on change only, clamped to the same edges settings.rs allows.
      if (document.activeElement !== el) el.value = S[k] ?? '';
      // The row help carries a "Now N" written for the defaults; keep it
      // trading at the saved value so it never disagrees with the box.
      const sm = el.closest && el.closest('.row') && el.closest('.row').querySelector('small');
      if (sm && S[k] != null) sm.textContent = sm.textContent.replace(/Now [\d.]+\./, 'Now ' + S[k] + '.');
      el.onchange = () => {
        const v = Math.round(+el.value);
        if (!Number.isFinite(v)) { el.value = S[k] ?? ''; return; }
        setS(k, Math.min(+el.max || v, Math.max(+el.min || v, v)));
      };
    }
  });
  for (const [k, id] of [['accent', '#hx1'], ['accent2', '#hx2']]) {
    const inp = $(`[data-hex="${k}"]`), hex = /^#[0-9a-f]{6}$/i.test(S[k] || '');
    if (document.activeElement !== inp) inp.value = hex ? S[k] : '';
    $(id).style.background = getComputedStyle(document.documentElement).getPropertyValue(k === 'accent' ? '--ac' : '--ac2');
    const norm = () => inp.value.trim().replace(/^([0-9a-f]{6})$/i, '#$1').toLowerCase();
    inp.oninput = () => { const v = norm(); inp.classList.toggle('bad', !!v && !/^#[0-9a-f]{6}$/.test(v)); if (/^#[0-9a-f]{6}$/.test(v) && v !== S[k]) setS(k, v); };
    inp.onblur = () => { if (!/^#[0-9a-f]{6}$/.test(norm())) inp.value = /^#[0-9a-f]{6}$/i.test(S[k] || '') ? S[k] : ''; inp.classList.remove('bad'); };
  }
  const rp = $('#radPx'), rpx = S.radius === 'custom' ? (S.radius_px ?? 12) : ({ sharp: 6, soft: 12, round: 16 })[S.radius] ?? 12;
  setRange(rp, rpx); $('#radVal').textContent = rpx + ' px';
  rp.oninput = () => { fillRange(rp); snapS('radius'); snapS('radius_px'); S.radius = 'custom'; S.radius_px = +rp.value; $('#radVal').textContent = rp.value + ' px'; applyLook(); };
  rp.onchange = () => { setS('radius_px', +rp.value); setS('radius', 'custom'); };
  const fn = $('#fontName');
  if (document.activeElement !== fn) fn.value = S.font_name || '';
  fontNote(S.font_name);
  fn.oninput = () => { const v = fn.value.replace(/[^\p{L}\p{N} ._-]/gu, '').slice(0, 64); fontNote(v.trim()); clearTimeout(fn._t); fn._t = setTimeout(() => { setS('font_name', v.trim()); setS('font', v.trim() ? 'custom' : (S.font === 'custom' ? 'mono' : S.font)); }, 400); };
  $('#tintVal').textContent = Math.round(S.tint * 100) + '%';
  $('#scaleVal').textContent = S.scale + '%';
  seg($('#matSeg'), S.material === 'solid' ? 'solid' : 'acrylic', v => setS('material', v));
  const glassOk = SHELL && S.material !== 'solid';
  $$('[data-set="tint"]').forEach(r => r.disabled = !glassOk);
  $('#matNote').textContent = SHELL ? 'Glass lets the desktop show through, frosted. Solid is a plain colour.' : 'Glass shows in the desktop app. A browser page is always solid.';
  $$('[data-set="titlebar"] button, [data-set="close_to_tray"], [data-set="minimize_to_tray"], [data-set="start_hidden"], [data-set="start_with_windows"]').forEach(b => b.disabled = !SHELL);
  if (META.session_file) { $('#fSession').textContent = META.session_file; $('#fSession').dataset.tip = META.session_file; $('#fRec').textContent = META.recordings_dir; $('#fRec').dataset.tip = META.recordings_dir; $('#fSettings').textContent = META.settings_file; $('#fSettings').dataset.tip = META.settings_file; $('#fEffects').textContent = META.effects_file; $('#fEffects').dataset.tip = META.effects_file; $('#abVer').textContent = `Version ${META.version}`; }
  pgPaint();
}
/* Plug-in folders: which folders Etcher scans for VST3 and VST2 plug-ins (Preferences, Plug-ins). */
function pgKeys(v){ return [`vst${v}_custom_on`, `vst${v}_custom_dir`, `vst${v}_custom_found`]; }
function pgPaint() {
  if (!S || !$('#pgSys')) return;
  const f = META.plugin_folders || {}, sys = f.vst3_system || [];
  $('#pgSys').textContent = sys.length ? 'Looks in ' + sys.join(' and ') + '.' : 'The standard Windows folders for VST3 plug-ins. None exist on this PC yet.';
  for (const v of [3, 2]) {
    const [on, dir, found] = pgKeys(v), d = S[dir] || '', code = $('#pgV' + v + 'Dir'), note = $('#pgV' + v + 'Note');
    code.textContent = d || 'No folder chosen'; code.dataset.tip = d || ''; code.classList.toggle('off', !(d && S[on]));
    const gone = !!d && f[found] === false;
    note.textContent = !d ? 'Press Browse to pick one.' : gone ? 'This folder was not found, so it is skipped.' : S[on] ? 'Scanned when you press Rescan.' : 'Switched off.';
    note.classList.toggle('bad', gone);
  }
  const d = PL.data, st = $('#pgStatus');
  if (!d) st.textContent = PL.err ? PL.err : 'Where Etcher looks for your effects and instruments.';
  else if (plScanning()) st.textContent = 'Scanning Plug-ins...';
  else st.textContent = `Found ${(d.plugins || []).length} VST3, ${((d.vst2 || {}).plugins || []).length} VST2 plug-ins. Rescan after folder changes.`;
}
async function pgLoad() {
  try { PL.data = await api('/app/plugins'); PL.err = null; } catch (e) { PL.err = e.message; }
  if (!POPUP) paintPl();
  pgPaint();
}
async function pgBrowse(v) {
  const [on, dir] = pgKeys(v);
  const p = await pickFile({ mode: 'folder', title: `Choose the folder with your VST${v} plug-ins`, dir: S[dir] || '' });
  if (!p) return;
  setS(dir, p); setS(on, true);
}
$('#behReset').onclick = () => { setS('solo_exclusive', false); setS('pdc_on', false); setS('toast_len', 'normal'); setS('meter_hold', 'short'); setS('meter_fall', 'normal'); setS('page_tick_ms', 150); setS('sets_poll_ms', 3000); setS('clip_poll_ms', 800); setS('undo_depth', 100); setS('plugin_cap', 200); setS('beat_repeat_history_ms', 2500); setS('looper_max_ms', 20000); setS('tempo_bpm', 120, () => toast('Behaviour reset to defaults.', 'ok')); };
$('#pgV3Browse').onclick = () => pgBrowse(3);
$('#pgV2Browse').onclick = () => pgBrowse(2);
$('#pgRescan').onclick = async () => {
  // A switch or folder changed a moment ago is saved first, because the scan reads the saved settings.
  // Wait until that save lands (its own timeout bounds one save); if it never
  // does, say so and do not scan with stale folders.
  for (let i = 0; i < 1000 && sBusy(); i++) await new Promise(r => setTimeout(r, 60));
  if (sBusy()) { toast("Etcher could not save the folder change first, so the scan was not started.", 'bad'); return; }
  try { await api('/app/plugins/rescan', { full: false }); toast('Scanning Plug-ins...', 'info'); }
  catch (e) { toast(e.message, 'bad'); }
  pgLoad();
};
$$('[data-open]').forEach(b => b.addEventListener('click', () => api('/app/open', { what: b.dataset.open }).catch(e => toast(e.message, 'bad'))));
