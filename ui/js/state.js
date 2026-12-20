'use strict';
// What the page knows about the app, and the one polling loop.
/* ================================================================ app state + polling */
const V = { view: 'mixer', hidden: false, state: null };
window.__etcherHidden = (hid) => {
  V.hidden = hid;
  if (typeof arrVisibility === 'function') arrVisibility();
  meterLine();
  if (!hid) { tick(true); meterKick(); }
};
window.__etcherGo = (view) => go(view);
const TASKS = {
  // Each job runs only while the thing that shows it is open (the Session view always).
  mixer: { every: 150, on: () => true, run: () => {
    if (!FX.data || Date.now() - FX.at > 3000) loadFx();
    // The meter line keeps the meters moving; the whole mixer reloads only when it says something changed.
    const now = Date.now();
    if (MT.live && !MT.dirty && now - MT.full < 1000) return;
    MT.dirty = false; MT.full = now;
    return loadSession().then(() => { if (SM.tab === 'patch') return paintPatch(); });
  } },
  apps: { every: 350, on: () => SURF.apps && !NP.on, run: () => loadApps() },
  plugins: { get every() { return plScanning() ? 1500 : 30000; }, on: () => BR.open && BR.tab === 'plugins', run: () => loadPl() },
  midi: { every: 500, on: () => BR.open && BR.tab === 'midi', run: () => loadButtons() },
  plfold: { get every() { return plScanning() ? 1500 : 10000; }, on: () => SURF.prefs && PF.tab === 'plugins' && !NP.on, run: () => pgLoad() },
  devices: { every: 4000, on: () => SURF.prefs && PF.tab === 'audio' && !NP.on, run: () => loadDevices() },
  health: { get every() { return SURF.stat && ST.tab === 'health' && !NP.on ? 4000 : 15000; }, on: () => true, run: () => loadHealth() },
  log: { every: 1500, on: () => SURF.stat && ST.tab === 'log' && !NP.on, run: () => loadLog() },
};
const last = {};
let stateAt = 0, settingsAt = Date.now();
// A numeric setting, clamped like settings.rs clamps it. The default stands
// in until settings have loaded (S is still null) and when a key is missing.
const sNum = (k, d, lo, hi) => { const v = S && +S[k]; return Number.isFinite(v) ? Math.min(hi, Math.max(lo, Math.round(v))) : d; };
const lookKey = o => JSON.stringify({ ...o, window: null });
// Settings changed somewhere else (another window, a script): follow them.
async function syncSettings() {
  const j = await api('/app/settings');
  if (!sBusy()) { META = j; setTitle(); }
  if (sBusy() || lookKey(j.settings) === lookKey(S)) return;
  S = j.settings; applyLook(); paintSettings();
}
async function tick(force) {
  if (BUBBLE) return;
  if (V.hidden || document.hidden) return;
  if (POPUP && !PV.kind) return;
  const now = Date.now();
  // The pop-up page only needs the state for what it shows, never the mixer painted.
  if (POPUP) { if (force || now - stateAt > 2000) { stateAt = now; api('/app/state').then(j => { V.state = j; }).catch(() => {}); } }
  else if (force || now - stateAt > 1000) { stateAt = now; loadState().catch(() => {}); }
  if (S && !sBusy() && now - settingsAt > 3000) { settingsAt = now; syncSettings().catch(() => {}); }
  const jobs = [];
  for (const k in TASKS) {
    const t = TASKS[k];
    if (POPUP && !PV.tasks.includes(k)) continue;
    if (!t.on() || !(force || !last[k] || now - last[k] >= t.every)) continue;
    last[k] = now;
    jobs.push(Promise.resolve().then(() => t.run()).catch(() => { /* each panel shows its own error */ }));
  }
  await Promise.all(jobs);
}
document.addEventListener('visibilitychange', () => { meterLine(); tick(true); meterKick(); });
