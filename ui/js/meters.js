'use strict';
// Level meters: the live meter line and their drawing.
/* ---- meters: a live line from the mixer, drawn every frame like Live's */
const MT = { es: null, live: false, dirty: false, full: 0, sig: '', running: false, d: {}, fb: {}, t: 0, els: null };
const METER_SILENCE = [0, 0];
// A theme change clears the cached meter colours so the next frame picks up the new ones.
window.vmReset = () => { MT.els = null; };
// Falls are per second on the 60 dB meter scale. Settings pick the speed and how long the peak line waits.
const HOLD_FALL = 0.3;
const meterFall = () => ({ slow: 0.45, fast: 1.8 })[S && S.meter_fall] || 0.9;
const meterHold = () => ({ off: 0, long: 3000, always: Infinity })[S && S.meter_hold] ?? 1500;
function meterLine() {
  if (POPUP || BUBBLE) return;
  const off = V.hidden || document.hidden;
  if (off && MT.es) { MT.es.close(); MT.es = null; MT.live = false; }
  if (off || MT.es || typeof EventSource === 'undefined') return;
  const es = MT.es = new EventSource('/app/meters');
  es.onmessage = e => {
    if (MT.es !== es) return;
    let j; try { j = JSON.parse(e.data); } catch { return; }
    MT.live = true; MT.running = !!j.running;
    // A Stream Deck or MIDI edit can leave the session itself unchanged.
    // Let the local edit reply land first, and coalesce repeated knob moves.
    if (j.fx_rev != null && j.fx_rev !== MT.fxRev) {
      MT.fxRev = j.fx_rev;
      clearTimeout(MT.fxTimer);
      MT.fxTimer = setTimeout(() => {
        if (!V.hidden && !document.hidden && FX.data && FX.data.fx_rev !== MT.fxRev) loadFx();
      }, 65);
    }
    if (j.sig !== MT.sig) { if (MT.sig) MT.dirty = true; MT.sig = j.sig; }
    const seen = j.sig !== MT.prunedSig ? new Set() : null;
    for (const [id, l, r, gr, cs, cf, pf] of j.strips) {
      const m = MT.d[id] ||= { t: [0, 0] };
      m.t[0] = l; m.t[1] = r; m.gr = gr; m.cs = cs; m.cf = cf; m.pf = pf || 0;
      if (seen) seen.add(id);
    }
    // A deleted strip's meter goes too, so the list never grows for the life of the page.
    if (seen) { MT.prunedSig = j.sig; for (const id in MT.d) if (!seen.has(id)) delete MT.d[id]; }
    if (MT.dirty) tick();
    meterKick();
  };
  // The browser reconnects by itself; until then the mixer reloads on the old timer.
  es.onerror = () => {
    if (MT.es !== es) return;
    MT.live = false;
    meterKick();
  };
}
// Canvas size follows the strip; redraw immediately after resizing so meters never flash blank mid-drag.
const VMRO = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(list => {
  if (!MT.c) vmColors();
  for (const e of list) {
    const cv = e.target;
    // A removed canvas may never get another callback, so its strip's removal hook
    // calls vmForgetStrip too; this is only the belt-and-braces case (09-14).
    if (!cv.isConnected) { VMRO.unobserve(cv); continue; }
    const dp = e.devicePixelContentBoxSize && e.devicePixelContentBoxSize[0];
    const w = dp ? dp.inlineSize : Math.round(e.contentRect.width * devicePixelRatio);
    const hh = dp ? dp.blockSize : Math.round(e.contentRect.height * devicePixelRatio);
    if (cv.width !== w || cv.height !== hh) {
      cv.width = w; cv.height = hh; cv._g = null; cv._gg = null; cv._p = null;
      const strip = cv.closest('.strip');
      vmDraw(cv, (strip && strip._mt) || { v: [0, 0], hv: [0, 0], clip: false, off: !!(strip && strip.classList.contains('muted')) });
    }
  }
  meterKick();
});
// A strip leaving the lanes stops being watched at once. Waiting for a resize callback
// on a disconnected node would keep the observation alive for good (09-14).
function vmForgetStrip(el) { const cv = el && el._vm && el._vm.firstChild; if (VMRO && cv) VMRO.unobserve(cv); }
function vmCanvas() {
  const cv = h('canvas', { 'aria-hidden': 'true' });
  if (VMRO) { try { VMRO.observe(cv, { box: 'device-pixel-content-box' }); } catch (e) { VMRO.observe(cv); } }
  return cv;
}
function vmColors() {
  const cs = getComputedStyle(document.documentElement), v = n => cs.getPropertyValue(n).trim();
  MT.c = { green: v('--green'), yellow: v('--yellow'), red: v('--red'), text: v('--text'), zero: v('--st0'), bg: `color-mix(in srgb, ${v('--s1')} 55%, transparent)` };
  // A switched-off track draws in greys, as Live does: the same three steps from dark to light
  // so a loud bar still reads louder. A theme can set its own greys with the --vm-off-* colours.
  const o = (n, d) => v(n) || v(d);
  MT.c.off = { green: o('--vm-off-lo', '--o0'), yellow: o('--vm-off-mid', '--o1'), red: o('--vm-off-hi', '--o2'), text: o('--vm-off-peak', '--o2'), clip: o('--vm-off-clip', '--st1') };
  const vm = document.querySelector('.vm'), ci = vm && parseFloat(getComputedStyle(vm).getPropertyValue('--vci'));
  MT.ci = Number.isFinite(ci) ? ci : 8;
}
// Live colours a meter by where the level sits, so a quiet signal stays green all the way up.
// The meter uses the fader's own scale and inset, so 0 dB on the meter sits level with the
// fader's 0 dB line and anything louder than full scale shows above it, as in Live.
function vmDraw(cv, st) {
  const W = cv.width, H = cv.height;
  if (!W || !H || !MT.c) return;
  const dpr = devicePixelRatio || 1, gap = Math.round(2 * dpr), bw = Math.floor((W - gap) / 2);
  // 0 dB sits level with the fader's 0 dB line; from there the bar stretches evenly to the very
  // bottom (silent) and the very top (+12 dB), so a loud bar fills its track cleanly with no
  // empty band above it and no jump at the bottom.
  const ci = Math.round((MT.ci ?? 8) * dpr), span = Math.max(1, H - 2 * ci), v0 = gainToPos(1), z = ci + span * v0;
  const up = v => Math.round(v <= v0 ? z * v / v0 : z + (H - z) * Math.min(1, (v - v0) / (1 - v0)));
  const hold = v => Math.min(H - 2, Math.max(0, H - up(v)));
  const off = !!st.off;
  const px = [st.v[0] > 0.002 ? up(st.v[0]) : 0, st.v[1] > 0.002 ? up(st.v[1]) : 0, st.hv[0] > 0.01 ? hold(st.hv[0]) : -1, st.hv[1] > 0.01 ? hold(st.hv[1]) : -1, st.clip ? 1 : 0, off ? 1 : 0];
  const p = cv._p;
  if (p && p[0] === px[0] && p[1] === px[1] && p[2] === px[2] && p[3] === px[3] && p[4] === px[4] && p[5] === px[5]) return;
  cv._p = px;
  const ctx = cv._x ||= cv.getContext('2d');
  const at = db => up(gainToPos(Math.pow(10, db / 20))) / H;
  // Two fills kept per canvas: the normal colours and the greys for a switched-off track.
  const pal = off ? MT.c.off : MT.c, key = off ? '_gg' : '_g';
  if (!cv[key]) {
    const g = ctx.createLinearGradient(0, H, 0, 0);
    g.addColorStop(0, pal.green); g.addColorStop(at(-24), pal.green); g.addColorStop(at(-9), pal.yellow); g.addColorStop(at(0), pal.red); g.addColorStop(1, pal.red);
    cv[key] = g;
  }
  const fill = cv[key];
  const c = MT.c, line = Math.max(2, Math.round(2 * dpr)), r = Math.round(3 * dpr), y0 = H - up(v0) - (line >> 1);
  ctx.clearRect(0, 0, W, H);
  for (let i = 0; i < 2; i++) {
    const x = i ? W - bw : 0;
    ctx.save();
    ctx.beginPath(); ctx.roundRect(x, 0, bw, H, r); ctx.clip();
    ctx.fillStyle = c.bg; ctx.fillRect(x, 0, bw, H);
    if (px[i] > 0) { ctx.fillStyle = fill; ctx.fillRect(x, H - px[i], bw, px[i]); }

    // The held peak is one even line on both bars; it turns red while the signal clips.
    if (px[2 + i] >= 0) { ctx.globalAlpha = 0.9; ctx.fillStyle = off ? (px[4] ? c.off.clip : c.off.text) : px[4] ? c.red : c.text; ctx.fillRect(x, px[2 + i], bw, line); ctx.globalAlpha = 1; }
    ctx.restore();
  }
  ctx.globalAlpha = 0.95; ctx.fillStyle = c.zero; ctx.fillRect(0, y0, W, line); ctx.globalAlpha = 1;
}
function meterKick() {
  if (POPUP || BUBBLE) return;
  if (!MT.raf && !V.hidden && !document.hidden) MT.raf = requestAnimationFrame(meterFrame);
}
// Readings arrive about 30 times a second, so the meters draw at that pace. Asking for
// every screen refresh (166 a second on a fast screen) only redrew the same picture.
const METER_MS = 33;
function meterFrame(now) {
  MT.raf = 0; clearTimeout(MT.wake); MT.wake = 0;
  if (V.hidden || document.hidden || !SM.data) return;
  if (now - MT.t < METER_MS - 8) { MT.wake = setTimeout(meterKick, METER_MS - 8 - (now - MT.t)); return; }
  const dt = Math.min(0.1, (now - (MT.t || now)) / 1000); MT.t = now;
  if (!MT.els) { MT.els = $$('.sess .strip').filter(el => el._vm); vmColors(); for (const el of MT.els) { const cv = el._vm.firstChild; if (cv) { cv._g = null; cv._gg = null; cv._p = null; } } }
  const els = MT.els;
  const run = MT.live ? MT.running : !!SM.data.running;
  let busy = false;
  const FALL = meterFall(), HOLD_MS = meterHold();
  for (const el of els) {
    const id = el._id;
    let tg = METER_SILENCE, gr = 0, cs = -1, cf = 0, pf = 0;
    if (MT.live) { const m = MT.d[id]; if (m) { tg = m.t; gr = m.gr; cs = m.cs; cf = m.cf; pf = m.pf; } }
    else { const L = MT.fb[id]; if (L) { tg = L.peak; gr = L.fx && L.fx.reduction && L.fx.reduction.length ? Math.max(...L.fx.reduction) : 0; if (L.clip && L.clip.len > 0) { cs = L.clip.slot; cf = L.clip.pos / L.clip.len; } } }
    if (!run) { tg = METER_SILENCE; gr = 0; cs = -1; pf = 0; }
    const st = el._mt ||= { v: [0, 0], hv: [0, 0], ht: [0, 0], clip: false, gr: -1, pf: 0, g: el.querySelector('.gr i') };
    for (let i = 0; i < 2; i++) {
      const lv = gainToPos(tg[i] || 0);
      st.v[i] = lv >= st.v[i] ? lv : Math.max(lv, st.v[i] - FALL * dt);
      if (lv >= st.hv[i] || HOLD_MS === 0) { st.hv[i] = HOLD_MS === 0 ? 0 : lv; st.ht[i] = now; }
      else if (now - st.ht[i] > HOLD_MS) st.hv[i] = Math.max(lv, st.hv[i] - HOLD_FALL * dt);
      // Still falling or a peak line still waiting to drop: keep drawing. A line held for good needs no redraw.
      if (st.v[i] !== lv || (st.hv[i] > lv && HOLD_MS !== Infinity)) busy = true;
    }
    st.clip = Math.max(tg[0] || 0, tg[1] || 0) >= 1;
    // A switched-off (muted) track keeps its levels but draws them in grey.
    st.off = el.classList.contains('muted');
    if (el._vm.firstChild) vmDraw(el._vm.firstChild, st);
    if (run) { const mx = Math.max(tg[0] || 0, tg[1] || 0); if (mx > 1e-4 && mx > (SM.peak[id] || 0)) { SM.peak[id] = mx; paintPk(el); } }
    // Both bars move only when the change would show: the readings wobble a little on
    // every block, and restyling on each wobble kept the page redrawing nonstop.
    if (st.g && (Math.abs(gr - st.gr) >= 0.5 || (gr === 0) !== (st.gr === 0))) { st.gr = gr; st.g.style.transform = `scaleX(${Math.min(1, gr / 18)})`; }
    // The effort bar fills green, then peach, then red as the effects eat into the block's time.
    // One block's effort swings a lot from block to block, so the bar shows it
    // averaged over about half a second, as Live's does.
    if (el._perf) {
      const raw = clamp(pf);
      st.pe = raw === 0 ? 0 : (st.pe || 0) + (raw - (st.pe || 0)) * (1 - Math.exp(-dt / 0.5));
      if (Math.abs(st.pe - st.pf) >= 0.03 || (st.pe === 0) !== (st.pf === 0)) { st.pf = st.pe; el._perf.firstChild.style.transform = `scaleX(${st.pf})`; }
      const v = st.pf;
      const cls = 'perf' + (v >= 0.8 ? ' hot' : v >= 0.45 ? ' mid' : '');
      if (el._perf.className !== cls) el._perf.className = cls;
    }
    if (cs >= 0 && el._slots) { const b = el._slots.children[cs]; if (b && b.lastChild) { const w = `${Math.min(100, cf * 100).toFixed(1)}%`; if (b._pw !== w) { b._pw = w; b.lastChild.style.width = w; } } }
  }
  // Still falling: draw again in a moment. Otherwise sleep until the next reading arrives.
  if (busy) MT.wake = setTimeout(meterKick, METER_MS);
}

var dockReady = false;
// The page list is gone. Old page names (and ?view=) open the thing that replaced each page.
function go(view) {
  switch (view) {
    case 'editor': openClip(); break;
    case 'plugins': case 'midi': case 'buttons': brShow(true, view); break;
    // Effects and presets live on each strip now, like Live: open the devices of the picked strip.
    case 'effects': case 'presets': dockShow(true); break;
    case 'apps': appsShow(true); break;
    case 'devices': prefsShow(true, 'audio'); break;
    case 'settings': prefsShow(true, 'look'); break;
    case 'health': case 'log': statShow(true, view); break;
    default: break;
  }
}

async function loadState() {
  const s = await api('/app/state');
  V.state = s;
  const r = s.routing;
  const dot = $('#pillDot');
  dot.className = 'dot' + (r.running ? (r.live ? ' on' : ' warn') : r.error ? ' bad' : '');
  $('#pillText').textContent = r.running ? `Mixer on${r.live ? `, ${r.live} playing` : ''}` : r.error ? 'Mixer stopped' : 'Mixer off';
  const details = $('#mSub').textContent;
  if (SM.data?.recording) $('#pillText').textContent = details;
  $('#pill').dataset.tip = [$('#mTitle').textContent, details].filter(Boolean).join(' · ');
}
