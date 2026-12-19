'use strict';
// Browser, pop-overs and Preferences.
/* ================================================================ one window: Browser, pop-overs, Preferences */
const SURF = { apps: false, stat: false, prefs: false };
// The first open defaults to Plugins. With no saved preference, narrow windows start folded.
// Old saved tabs move to what replaced them: Buttons is MIDI now, and effects and presets live on the strips.
const BR_TABS = ['plugins', 'midi'];
const brTabOf = t => t === 'buttons' || t === 'midi' ? 'midi' : 'plugins';
// Narrow means 960px or less, where an open browser lies over the mixer (chrome.css).
const BR_NARROW = matchMedia('(max-width:960px)');
const brSavedOpen = lsGet('etcher.browser.open');
const BR = { open: brSavedOpen == null ? !BR_NARROW.matches : brSavedOpen !== '0', tab: brTabOf(lsGet('etcher.browser.tab')), w: 320 };
const PF = { tab: 'look', from: null };
const ST = { tab: 'health' };
const BR_W = 320, BR_MIN = 280, BR_MAX = 720;

/* Browser: a panel on the left, like Live's, with Plugins and MIDI. It folds to a rail and opens again from that rail. */
function brSize(v, save) {
  const mx = Math.max(BR_MIN, Math.min(BR_MAX, innerWidth - 360));
  BR.w = Math.round(clamp(+v || BR_W, BR_MIN, mx));
  $('#work').style.setProperty('--br-w', BR.w + 'px');
  const g = $('#brGrip'); g.setAttribute('aria-valuemin', String(BR_MIN)); g.setAttribute('aria-valuenow', String(BR.w)); g.setAttribute('aria-valuemax', String(mx));
  if (save) lsSet('etcher.browser.w', String(BR.w));
}
const FOLD_IC = { open: '<rect width="18" height="18" x="3" y="3" rx="2"/><path d="M9 3v18M16 15l-3-3 3-3"/>', shut: '<rect width="18" height="18" x="3" y="3" rx="2"/><path d="M9 3v18M14 9l3 3-3 3"/>' };
function paintBrBtns() {
  const f = $('#brFold'), say = BR.open ? 'Hide the browser' : 'Show the browser';
  // A quieted tip waits in tipWait until the pointer leaves, so the new words go there.
  f.setAttribute('aria-expanded', String(BR.open)); f.setAttribute('aria-label', say); f.dataset[f.dataset.tipWait != null ? 'tipWait' : 'tip'] = `${say} (Ctrl+Alt+B)`;
  f.querySelector('svg').innerHTML = BR.open ? FOLD_IC.open : FOLD_IC.shut;
  $('#mapBtn').setAttribute('aria-pressed', String(BR.open && BR.tab === 'midi'));
  $$('#brRail button').forEach(b => b.classList.toggle('cur', b.dataset.b === BR.tab));
}
// A fold moves what sits under the pointer: drop any open tip at once, and keep the
// pressed button's own tip quiet until the pointer leaves it, so it never pops back over a track.
function tipQuiet(el) {
  if (window.tipHide) tipHide();
  if (!el || el.dataset.tip == null || !el.matches(':hover')) return;
  el.dataset.tipWait = el.dataset.tip; delete el.dataset.tip;
  el.addEventListener('pointerleave', () => {
    if (el.dataset.tipWait == null) return;
    el.dataset.tip = el.dataset.tipWait; delete el.dataset.tipWait;
  }, { once: true });
}
function brTab(t) {
  t = brTabOf(t);
  BR.tab = t; lsSet('etcher.browser.tab', t);
  tabs($('#brTabs'), 'b', t);
  BR_TABS.forEach(k => { $('#b-' + k).hidden = k !== t; });
  $('.bbody', $('#browser')).scrollTop = 0;
  if (t === 'plugins') paintPl();
  paintBrBtns();
}
// Folding narrows the panel while its inside fades and slides away; opening plays it backwards.
// Same speed and on/off as the dock, and still when Windows animations are off.
// keep: fold for the window's sake only, leaving the saved choice alone.
function brShow(on, tab, animate = true, keep = false) {
  const el = $('#browser');
  if (tab) brTab(tab);
  const was = BR.open;
  BR.open = on; if (!keep) lsSet('etcher.browser.open', on ? '1' : '0');
  const ms = animate && was !== on ? dockMs() : 0;
  clearTimeout(brShow._t);
  el.style.setProperty('--fold-t', ms + 'ms');
  el.classList.remove('fold-in', 'fold-out');
  if (on) {
    brSize(BR.w);
    el.classList.remove('shut');
    if (ms) {
      el.classList.add('anim', 'narrow'); void el.offsetWidth;
      el.classList.remove('narrow'); el.classList.add('fold-in');
      // The width eases only while folding: a drag on the edge must follow the mouse at once.
      brShow._t = setTimeout(() => { el.classList.remove('anim', 'fold-in'); el.style.setProperty('--fold-t', '0ms'); }, ms);
    } else el.classList.remove('anim', 'narrow');
  } else {
    const inside = el.contains(document.activeElement);
    const done = () => { el.classList.remove('anim', 'fold-out'); el.classList.add('shut', 'narrow'); el.style.setProperty('--fold-t', '0ms'); };
    if (ms) { el.classList.add('anim', 'fold-out', 'narrow'); brShow._t = setTimeout(done, ms); }
    else done();
    if (inside) $('#brFold').focus();
  }
  paintBrBtns();
  if (was !== on) tipQuiet($('#brFold:hover, #mapBtn:hover, #brTabs button:hover'));
}
const brToggle = () => brShow(!BR.open);
const mapToggle = () => (BR.open && BR.tab === 'midi') ? brShow(false) : brShow(true, 'midi');
(() => {
  const grip = $('#brGrip'), work = $('#work');
  grip.addEventListener('pointerdown', e => {
    if (e.button !== 0) return;
    e.preventDefault(); work.classList.add('drag');
    const x0 = e.clientX, w0 = BR.w;
    const mv = ev => brSize(w0 + ev.clientX - x0);
    const up = () => { work.classList.remove('drag'); brSize(BR.w, true); };
    // Register the drag first, then capture: a failed capture (synthetic or already-released pointer) must not kill the resize.
    drag(grip, mv, up);
    try { grip.setPointerCapture(e.pointerId); } catch (_) { /* synthetic or already released */ }
  });
  grip.addEventListener('dblclick', () => brSize(BR_W, true));
  grip.addEventListener('keydown', e => {
    const d = { ArrowLeft: -16, ArrowRight: 16, PageUp: 64, PageDown: -64 }[e.key];
    if (d) { e.preventDefault(); brSize(BR.w + d, true); }
    else if (e.key === 'Home') { e.preventDefault(); brSize(BR_W, true); }
  });
  // Re-fit from the saved width, not the last clamped one, so a brief shrink never narrows it for good.
  addEventListener('resize', () => brSize(+lsGet('etcher.browser.w') || BR_W));
  BR_NARROW.addEventListener('change', e => {
    if (!POPUP) brShow(!e.matches && lsGet('etcher.browser.open') !== '0', null, false, true);
  });
})();
$$('.btab').forEach(b => { b.onclick = () => { if (!BR.open) brShow(true, b.dataset.b); else brTab(b.dataset.b); tick(true); }; });
$$('#brRail button').forEach(b => { b.onclick = () => brShow(true, b.dataset.b); });
rove($('#brTabs'));
$('#brFold').onclick = brToggle;
$('#mapBtn').onclick = mapToggle;

/* Pop-overs: Apps under its button, Health and Log above the status bar. Prefs is a window of its own. */
function popOpen(el, on, after) {
  if (on) { el.hidden = false; dockAnim(el, 'in'); }
  else dockAnim(el, 'out', () => { if (!after()) el.hidden = true; });
}
function appsShow(on) {
  if (NP.on) {
    if (on === SURF.apps) return;
    if (!on) { npHide(NP.k.apps); return; }
    if (npJustClosed($('#mApps'))) return;
    NP.k.apps = npOpen('apps', $('#mApps'), {}, { onClose: () => { SURF.apps = false; $('#mApps').setAttribute('aria-expanded', 'false'); } });
    SURF.apps = true; $('#mApps').setAttribute('aria-expanded', 'true');
    return;
  }
  if (POPUP) { if (!on) pvClose(); else if (PV.kind !== 'apps') post({ t: 'relay', name: 'surf', data: { kind: 'apps' } }); return; }
  if (on === SURF.apps) return;
  if (on) { statShow(false); const el = $('#appsPop'), r = $('#mApps').getBoundingClientRect(), w = Math.min(560, innerWidth - 24); el.style.left = clamp(r.left, 12, Math.max(12, innerWidth - w - 12)) + 'px'; el.style.top = (r.bottom + 8) + 'px'; }
  SURF.apps = on; $('#mApps').setAttribute('aria-expanded', String(on));
  popOpen($('#appsPop'), on, () => SURF.apps);
  if (on) tick(true);
}
function statTab(t) {
  ST.tab = t; tabs($('#stTabs'), 't', t);
  $('#s-health').hidden = t !== 'health'; $('#s-log').hidden = t !== 'log';
  $('#hlBtn').setAttribute('aria-expanded', String(SURF.stat && t === 'health'));
  $('#lgBtn').setAttribute('aria-expanded', String(SURF.stat && t === 'log'));
  if (SURF.stat) { last.health = 0; last.log = 0; tick(true); }
  if (POPUP && PV.kind === 'stat') post({ t: 'relay', name: 'stattab', data: t });
}
function statShow(on, tab) {
  if (NP.on) {
    if (tab) ST.tab = tab;
    if (!on) { npHide(NP.k.stat); return; }
    const el = ST.tab === 'log' ? $('#lgBtn') : $('#hlBtn');
    if (npJustClosed(el)) return;
    NP.k.stat = npOpen('stat', { x: 0, y: innerHeight - 32, w: innerWidth - 10, h: 0 }, { tab: ST.tab }, { el, place: 'above', align: 'right', onClose: () => { SURF.stat = false; statTab(ST.tab); } });
    SURF.stat = true; statTab(ST.tab);
    return;
  }
  if (POPUP) { if (!on) pvClose(); else if (PV.kind !== 'stat') post({ t: 'relay', name: 'surf', data: { kind: 'stat', tab } }); else if (tab) statTab(tab); return; }
  if (tab) { const was = ST.tab; statTab(tab); if (was !== tab && SURF.stat && on) return; }
  if (on === SURF.stat) { statTab(ST.tab); return; }
  if (on) appsShow(false);
  SURF.stat = on;
  popOpen($('#statPop'), on, () => SURF.stat);
  statTab(ST.tab);
}
const statToggle = tab => statShow(!(SURF.stat && ST.tab === tab), tab);
$('#mApps').onclick = () => appsShow(!SURF.apps);
$('#appsClose').onclick = () => { appsShow(false); $('#mApps').focus(); };
$('#hlBtn').onclick = () => statToggle('health');
$('#lgBtn').onclick = () => statToggle('log');
$('#statClose').onclick = () => { const b = ST.tab === 'log' ? '#lgBtn' : '#hlBtn'; statShow(false); $(b).focus(); };
$$('button', $('#stTabs')).forEach(b => { b.onclick = () => statTab(b.dataset.t); });
rove($('#stTabs'));
document.addEventListener('pointerdown', e => {
  if (!SURF.apps && !SURF.stat) return;
  if (e.target.closest('.menu,.scrim,#appsPop,#statPop,#mApps,#hlBtn,#lgBtn')) return;
  appsShow(false); statShow(false);
}, true);
addEventListener('resize', () => { if (SURF.apps) { const r = $('#mApps').getBoundingClientRect(), w = Math.min(560, innerWidth - 24), el = $('#appsPop'); el.style.left = clamp(r.left, 12, Math.max(12, innerWidth - w - 12)) + 'px'; el.style.top = (r.bottom + 8) + 'px'; } });

// The status bar light: what Health found, without opening it.
function paintLight(bad, warn) {
  $('#hlDot').className = 'dot ' + (bad ? 'bad' : warn ? 'warn' : 'on');
  const txt = bad ? `${bad} problem${bad === 1 ? '' : 's'}` : warn ? `${warn} to check` : 'All good';
  $('#hlText').textContent = txt; $('#hlBtn').dataset.tip = `Health: ${txt}. Click to see why (Ctrl+Alt+H)`;
}

/* Preferences: look, audio devices, window and files, motion. */
function prefsTab(t) {
  PF.tab = t; tabs($('#prTabs'), 'p', t);
  $$('.ppane').forEach(p => { p.hidden = p.id !== 'p-' + t; });
  $('.pb', $('#prefs')).scrollTop = 0;
  if (t === 'plugins') pgPaint();
  if (SURF.prefs) tick(true);
  if (POPUP && PV.kind === 'prefs') post({ t: 'relay', name: 'preftab', data: t });
}
function paintMotion() {
  const g = moGlobal();
  seg($('#moOn'), MO.on, v => { moSet('on', v); paintMotion(); });
  seg($('#moStyle'), MO.style, v => { moSet('style', v); paintMotion(); });
  seg($('#moSpeed'), MO.speed, v => { moSet('speed', v); paintMotion(); });
  $$('#moStyle button, #moSpeed button').forEach(b => b.disabled = !DK.anim);
  $('#moNote').textContent = `Default follows Workshop (all apps): ${g.on ? 'on' : 'off'}, ${MO_NAMES[g.style]}, ${g.speed}.`;
}
function prefsShow(on, tab) {
  if (NP.on) {
    if (tab) PF.tab = tab;
    if (!on) { npHide(NP.k.prefs); return; }
    if (SURF.prefs && NP.cur === NP.k.prefs) { if (tab) npOpen('prefs', null, { tab: PF.tab }, { update: true }); return; }
    NP.k.prefs = npOpen('prefs', null, { tab: PF.tab }, { place: 'center', onClose: () => { SURF.prefs = false; $('#prefBtn').setAttribute('aria-expanded', 'false'); } });
    SURF.prefs = true; $('#prefBtn').setAttribute('aria-expanded', 'true');
    return;
  }
  if (POPUP) { if (!on) pvClose(); else if (PV.kind !== 'prefs') post({ t: 'relay', name: 'surf', data: { kind: 'prefs', tab } }); else if (tab) prefsTab(tab); return; }
  const sc = $('#prefs'), dlg = $('.dlg', sc);
  if (on) {
    if (tab) prefsTab(tab);
    if (SURF.prefs) return;
    appsShow(false); statShow(false); dockOptions(false);
    SURF.prefs = true; PF.from = document.activeElement; $('#prefBtn').setAttribute('aria-expanded', 'true');
    paintSettings(); paintMotion();
    sc.hidden = false; dockAnim(sc, 'in'); dockAnim(dlg, 'in');
    tick(true);
    const f = $('#prTabs button.on'); if (f) f.focus();
  } else {
    if (!SURF.prefs) return;
    SURF.prefs = false; $('#prefBtn').setAttribute('aria-expanded', 'false');
    dockAnim(dlg, 'out'); dockAnim(sc, 'out', () => { if (!SURF.prefs) sc.hidden = true; });
    const f = PF.from && document.contains(PF.from) ? PF.from : $('#prefBtn'); PF.from = null;
    if (f && f.focus) f.focus();
  }
}
$('#prefBtn').onclick = () => prefsShow(!SURF.prefs);
$('#prClose').onclick = () => prefsShow(false);
$$('button', $('#prTabs')).forEach(b => { b.onclick = () => prefsTab(b.dataset.p); });
rove($('#prTabs'));
$('#prefs').addEventListener('pointerdown', e => { if (e.target === $('#prefs')) prefsShow(false); });
$('#prefs').addEventListener('keydown', e => {
  if (e.key !== 'Tab') return;
  const f = $$('button:not(:disabled), input:not(:disabled), [tabindex="0"]', $('.dlg', $('#prefs'))).filter(n => n.offsetParent !== null && n.tabIndex >= 0);
  if (!f.length) return;
  const first = f[0], last_ = f[f.length - 1];
  if (e.shiftKey && document.activeElement === first) { e.preventDefault(); last_.focus(); }
  else if (!e.shiftKey && document.activeElement === last_) { e.preventDefault(); first.focus(); }
});

// The panel keys (Browser, Map, Preferences, Apps, Health, Log, Esc) live in keys.js.
