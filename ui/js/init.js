'use strict';
// Start-up: timers and the first load. Loaded last.
/* ================================================================ start */
/* ================================================================ bubble windows */
// The tip and toast windows: the main page sends what to show and its look;
// this copy lays it out, measures it, and the window fits itself to that.
function bubInit() {
  const bub = h('div', { id: 'bub' }), edge = h('div', { id: 'bubEdge' });
  document.body.append(bub, edge);
  const de = document.documentElement;
  let seq = 0, rows = 0;
  const send = () => { const b = bub.getBoundingClientRect(); post({ t: 'bubble-ready', seq, w: Math.ceil(b.width), h: Math.ceil(b.height) }); };
  window.bubbleSet = (s, kind, data, root, r) => {
    seq = s;
    if (root) {
      if (typeof root.style === 'string') de.setAttribute('style', root.style);
      for (const [k, v] of Object.entries(root.data || {})) de.dataset[k] = v;
    }
    if (r != null) de.style.setProperty('--np-r', r + 'px');
    if (kind === 'tip') { bub.replaceChildren(h('div', { class: 'tipb', text: String(data || '') })); rows = 0; }
    else {
      const had = rows ? new Set($$('.toast', bub).map(t => t.dataset.tid)) : null;
      const list = Array.isArray(data) ? data : [];
      bub.replaceChildren(...list.map(m => {
        const k = m.kind === 'bad' || m.kind === 'ok' ? m.kind : 'info';
        const row = h('div', { class: `toast ${k}`, 'data-tid': String(m.id) }, icon(k, 'i'), h('span', { text: String(m.msg || '') }));
        if (had && !had.has(String(m.id))) row.classList.add('new');
        if (m.act) { const b = h('button', { class: 'btn sm', type: 'button', text: String(m.act) }); b.onclick = () => post({ t: 'bubble-act', id: m.id }); row.append(b); }
        return row;
      }));
      rows = list.length;
    }
    send();
  };
  if (document.fonts && document.fonts.ready) document.fonts.ready.then(() => { if (seq) send(); });
  addEventListener('pointerup', () => post({ t: 'bubble-up' }));
}

// Timers and first calls, started only once every file has loaded. Each timer
// re-arms with its own setting read fresh (sNum in state.js, clamped the same
// way settings.rs clamps), so a change in Preferences applies on the next
// round with no reload, and the long-standing times stand in until settings
// have loaded.
function everyMs(k, d, lo, hi, fn) {
  const step = () => { fn(); setTimeout(step, sNum(k, d, lo, hi)); };
  setTimeout(step, sNum(k, d, lo, hi));
}
if (!BUBBLE) everyMs('page_tick_ms', 150, 50, 1000, tick);
if (!POPUP && !BUBBLE) {
  meterKick();
  meterLine();
  setsLoad();
  everyMs('sets_poll_ms', 3000, 500, 30000, () => { if (!V.hidden && !document.hidden) setsLoad(); });
  everyMs('clip_poll_ms', 800, 200, 10000, () => { if (SM.tab === 'clip' && !V.hidden && !document.hidden) clipMark(); });
}
(async function start() {
  // Bubbles and pop-ups register at once, before the settings read: neither
  // needs S (bubbles carry their look per message, pop-ups re-sync on
  // render), and a slow read must not leave a pop-up with no render
  // callback or drop toasts for its whole wait.
  if (BUBBLE) bubInit();
  else if (POPUP) pvInit();
  try {
    META = await api('/app/settings');
    S = META.settings || {};
    if (META.settings) settingsLoaded = true;
  } catch (e) {
    // Keep the page alive with the usual look, but say why it is half-blind:
    // settings, health and the file paths cannot load while this lasts.
    // A complete copy of the app's defaults (settings.rs), so nothing paints
    // from a missing key. `window` is left out on purpose: real settings
    // always carry it, and settings.js uses that to keep saves gated until
    // real settings have been read once (see settingsReal there).
    S = { version: 1, mode: 'dark', dark_theme: 'mocha', light_theme: 'latte', accent: 'theme', accent2: 'theme', material: 'acrylic', tint: .62, titlebar: 'native', radius: 'soft', font: 'mono', scale: 100, zoom: 100, density: 'comfy', reduce_motion: false, radius_px: 12, font_name: '', latency_ms: 20, asio_device: '', asio_sample_rate: 0, cue_device: '', parallel_mix: true, pdc_on: false, autosave: true, exclusive_mode: false, close_to_tray: true, minimize_to_tray: false, start_hidden: false, start_with_windows: false, start_routing: false, vst3_system_folders: true, vst3_custom_on: false, vst3_custom_dir: '', vst2_custom_on: false, vst2_custom_dir: '', solo_exclusive: false, toast_len: 'normal', meter_hold: 'short', meter_fall: 'normal', page_tick_ms: 150, sets_poll_ms: 3000, clip_poll_ms: 800, undo_depth: 100, plugin_cap: 200, beat_repeat_history_ms: 2500, looper_max_ms: 20000, tempo_bpm: 120 };
    try { toast(`Etcher's settings could not be read (${e.message}). Some pages may be empty.`, 'bad'); } catch (_) {}
  }
  applyLook();
  if (BUBBLE) return;
  initSurf(); paintSettings(); paintMotion();
  if (POPUP) return;
  const q = new URLSearchParams(location.search).get('view');
  if (q === 'patch' || q === 'clip' || q === 'session' || q === 'arr') setTab(q); else if (q) go(q);
  tick(true);
  clipLive(); dockSync();
  // Only a fresh set gets the welcome; someone who already has tracks just skips it.
  if (lsGet('etcher.welcomed') == null && !q) {
    // No tries cap: a slow first load must not lose the welcome for the whole
    // session; wait until a session actually arrives.
    const wait = setInterval(() => {
      const ses = SM.data && SM.data.session;
      if (!ses) return;
      clearInterval(wait);
      if (ses && ((ses.tracks || []).length || (ses.returns || []).length)) lsSet('etcher.welcomed', '1');
      else if (ses) welcome(true);
    }, 250);
  }
})();

// The first time Etcher opens: what it is and the three things to try first.
// It shows once; File > Welcome Guide brings it back.
function welcome(first) {
  lsSet('etcher.welcomed', '1');
  const row = (ic, b, t) => h('li', {}, icon(ic, 'i'), h('div', {}, h('b', { text: b }), h('small', { class: 'muted', text: t })));
  const body = h('div', { class: 'welcome' },
    h('p', { class: 'muted', text: 'Apps, mics and devices come in as tracks, go through devices, leave on any output.' }),
    h('ul', {},
      row('plus', 'Add a track', 'Select an app, mic or device for it.'),
      row('sliders', 'Drop in a device', 'Drag a device from the browser onto a track.'),
      row('zap', 'Learn the keys', 'Ctrl+/ lists every shortcut. Ctrl+Z undoes anything.')));
  dialog(first ? 'Welcome to Etcher' : 'Welcome Guide', body, [
    { label: 'Show the shortcuts', kind: 'ghost', run: () => keysHelp() },
    { label: 'Close', kind: 'ghost' },
    { label: 'Add a track', kind: 'pri', run: () => addStrip('track') },
  ]);
}
