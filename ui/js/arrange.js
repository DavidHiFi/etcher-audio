'use strict';
// The Arrangement: tracks down the left, time across the top, sounds placed
// on each track's lane, a loop brace and volume/pan automation. Positions are
// beats, so the tempo moves the whole timeline. The engine owns the playhead;
// the page asks for it four times a second and glides it in between.
const AR = {
  ppb: +(lsGet('etcher.arr.ppb') || 24), // pixels per beat
  snap: +(lsGet('etcher.arr.snap') || 1), // beats; 0 is off
  follow: lsGet('etcher.arr.follow') !== '0',
  auto: {}, // track id -> 'vol' | 'pan'
  sel: new Set(), // "track|clipId"
  live: { playing: false, beat: 0, marker: 0, over: [] },
  tempo: 120, at: 0, running: false,
  peaks: new Map(), // file -> peaks (or a promise while loading)
  sig: '', built: false, timer: 0, raf: 0, drag: null,
  polling: false, paused: V.hidden || document.hidden, visibilityEpoch: 0,
};
const ARR_LANE = 58, ARR_AUTO = 46, ARR_HEAD = 176, ARR_MIN_PPB = 3, ARR_MAX_PPB = 160, ARR_BAR = 4;
const SNAPS = [[0, 'Off'], [0.25, '1/16'], [0.5, '1/8'], [1, '1 beat'], [2, '1/2 bar'], [4, '1 bar'], [8, '2 bars']];
// The server leaves out fields at their usual value (no offset, full volume, looping on); fill them in once.
const arrFill = c => { if (c && c.offset === undefined) { c.offset = 0; c.gain ??= 1; c.looped ??= true; c.mute ??= false; c.color ??= ''; c.name ??= ''; } return c; };
const arrTracks = () => ((SM.data && SM.data.session && SM.data.session.tracks) || []).filter(t => t.kind !== 'midi').map(t => { if (t.arr) t.arr.forEach(arrFill); return t; });
const arrLoop = () => (SM.data && SM.data.session && SM.data.session.arr_loop) || { on: false, start: 0, len: 16 };
const arrKey = (tid, cid) => tid + '|' + cid;
const arrSnap = (b, force) => { const s = AR.snap; return s && !force ? Math.round(b / s) * s : b; };
const arrSecs = beats => beats * 60 / (AR.tempo || 120);
const arrBeats = secs => secs * (AR.tempo || 120) / 60;
const fmtPos = b => { const bar = Math.floor(b / ARR_BAR) + 1, beat = Math.floor(b % ARR_BAR) + 1, six = Math.floor((b % 1) * 4) + 1; return `${bar}.${beat}.${six}`; };
const arrCol = (t, i) => colCss(t.color) || `var(--${COLORS[i % COLORS.length]})`;

/* ---- building the view once; painting it whenever the session changes */
function arrBuild() {
  if (AR.built) return;
  AR.built = true;
  const area = $('#arrArea');
  const btn = (id, tip, svg, extra = {}) => h('button', { class: 'btn sm ghost arrb', id, type: 'button', 'data-tip': tip, 'aria-label': tip, ...extra, html: `<svg class="i s" viewBox="0 0 24 24" aria-hidden="true">${svg}</svg>` });
  const snapSel = h('select', { class: 'in sm', id: 'arrSnap', 'aria-label': 'Snap to grid', 'data-tip': 'Snap to grid' },
    SNAPS.map(([v, l]) => h('option', { value: String(v), text: l, selected: v === AR.snap })));
  snapSel.addEventListener('change', () => { AR.snap = +snapSel.value; lsSet('etcher.arr.snap', String(AR.snap)); });
  const bar = h('div', { class: 'bar arrbar' },
    h('h2', { text: 'Arrangement' }),
    h('div', { class: 'arrtx' },
      btn('arrHome', 'Back to the start', '<path d="M6 5v14M18 6l-8 6 8 6z"/>'),
      btn('arrPlay', 'Play or stop (Space)', '<path d="M7.5 5v14l11-7z"/>', { 'aria-pressed': 'false' }),
      btn('arrStop', 'Stop. Press again to go back to the start.', '<rect x="6.5" y="6.5" width="11" height="11" rx="1.5"/>'),
      h('output', { class: 'arrpos', id: 'arrPos', 'aria-live': 'off', text: '1.1.1' }),
      btn('arrLoopB', 'Loop the brace (Ctrl+L)', '<path d="M17 2l4 4-4 4"/><path d="M3 11V9a3 3 0 0 1 3-3h15M7 22l-4-4 4-4"/><path d="M21 13v2a3 3 0 0 1-3 3H3"/>', { 'aria-pressed': 'false' }),
      btn('arrFollow', 'Follow the playhead', '<path d="M5 12h14M13 6l6 6-6 6"/>', { 'aria-pressed': String(AR.follow) }),
      h('button', { class: 'btn sm arrback', id: 'arrBack', type: 'button', hidden: true, 'data-tip': 'Session clips are playing over the Arrangement on some tracks. Hand them back.', text: 'Back to Arrangement' })),
    h('div', { class: 'arrtools' },
      h('label', { class: 'arrsnapl' }, 'Snap', snapSel),
      btn('arrZoomOut', 'Zoom out (-)', '<path d="M5 12h14"/>'),
      btn('arrZoomIn', 'Zoom in (+)', '<path d="M5 12h14M12 5v14"/>'),
      btn('arrSounds', 'Show the sounds you can place', '<path d="M9 18V5l12-2v13"/><circle cx="6" cy="18" r="3"/><circle cx="18" cy="16" r="3"/>', { 'aria-pressed': String(lsGet('etcher.arr.sounds') !== '0') })));
  const body = h('div', { class: 'arrbody' },
    h('div', { class: 'arrheads', id: 'arrHeads' }, h('div', { class: 'arrcorner' }, h('small', { text: 'Tracks' }))),
    h('div', { class: 'arrscroll', id: 'arrScroll', tabindex: '0', 'aria-label': 'Arrangement timeline' },
      h('div', { class: 'arrcanvas', id: 'arrCanvas' },
        h('div', { class: 'arrruler', id: 'arrRuler' },
          h('div', { class: 'arrloopst', id: 'arrLoopStrip' }, h('div', { class: 'arrbrace', id: 'arrBrace' }, h('i', { class: 'l' }), h('i', { class: 'r' }))),
          h('div', { class: 'arrticks', id: 'arrTicks' })),
        h('div', { class: 'arrlanes', id: 'arrLanes' }),
        h('div', { class: 'arrmark', id: 'arrMark' }),
        h('div', { class: 'arrhead', id: 'arrHead' }))),
    h('div', { class: 'arrside', id: 'arrSide', hidden: lsGet('etcher.arr.sounds') === '0' },
      h('div', { class: 'bar' }, h('h3', { text: 'Sounds' })),
      h('div', { class: 'arrsounds', id: 'arrSoundList', role: 'list' })));
  area.append(h('div', { class: 'card arrwrap' }, bar, body));

  $('#arrPlay').onclick = () => arrTransport('toggle');
  $('#arrStop').onclick = () => arrTransport('stop');
  $('#arrHome').onclick = () => arrTransport('seek', 0);
  $('#arrBack').onclick = () => arrTransport('back');
  $('#arrLoopB').onclick = () => arrLoopSet({ on: !arrLoop().on });
  $('#arrFollow').onclick = e => { AR.follow = !AR.follow; lsSet('etcher.arr.follow', AR.follow ? '1' : '0'); e.currentTarget.setAttribute('aria-pressed', String(AR.follow)); };
  $('#arrZoomIn').onclick = () => arrZoom(1.25);
  $('#arrZoomOut').onclick = () => arrZoom(0.8);
  $('#arrSounds').onclick = e => { const side = $('#arrSide'); side.hidden = !side.hidden; lsSet('etcher.arr.sounds', side.hidden ? '0' : '1'); e.currentTarget.setAttribute('aria-pressed', String(!side.hidden)); };

  const sc = $('#arrScroll');
  sc.addEventListener('scroll', () => { $('#arrHeads').scrollTop = sc.scrollTop; arrTicks(); }, { passive: true });
  $('#arrHeads').addEventListener('wheel', e => { sc.scrollTop += e.deltaY; e.preventDefault(); }, { passive: false });
  sc.addEventListener('wheel', e => {
    if (!e.ctrlKey && !e.altKey) { if (e.shiftKey) { sc.scrollLeft += e.deltaY; e.preventDefault(); } return; }
    e.preventDefault();
    const r = sc.getBoundingClientRect(), x = e.clientX - r.left;
    arrZoom(e.deltaY < 0 ? 1.15 : 1 / 1.15, x);
  }, { passive: false });
  $('#arrTicks').addEventListener('pointerdown', arrRulerDown);
  $('#arrLoopStrip').addEventListener('pointerdown', arrBraceDown);
  $('#arrLanes').addEventListener('pointerdown', arrLaneDown);
  $('#arrLanes').addEventListener('dblclick', arrLaneDbl);
  $('#arrLanes').addEventListener('contextmenu', arrLaneCtx);
  $('#arrLanes').addEventListener('dragover', arrDropOver);
  $('#arrLanes').addEventListener('dragleave', e => { if (!e.relatedTarget || !$('#arrLanes').contains(e.relatedTarget)) arrDropMark(null); });
  $('#arrLanes').addEventListener('drop', arrDrop);
  new ResizeObserver(() => arrTicks()).observe(sc);
}

// A short fingerprint of what the view draws, so polls that change nothing repaint nothing.
function arrSig() {
  const s = SM.data && SM.data.session;
  if (!s) return '';
  return JSON.stringify([arrTracks().map(t => [t.id, t.name, t.color, t.mute, t.solo, t.arr, t.auto_vol, t.auto_pan, (t.clips || []).map(c => c && [c.name, c.file, c.color])]), s.arr_loop, AR.auto, AR.ppb, AR.tempo]);
}
function arrPaint(force) {
  if (SM.tab !== 'arr' || !SM.data || (AR.drag && !force)) return;
  arrBuild();
  const sig = arrSig();
  if (!force && sig === AR.sig) return;
  AR.sig = sig;
  const tracks = arrTracks(), heads = $('#arrHeads'), lanes = $('#arrLanes');
  heads.replaceChildren(heads.firstChild);
  lanes.replaceChildren();
  const end = arrEnd();
  $('#arrCanvas').style.width = (end * AR.ppb) + 'px';
  if (!tracks.length) lanes.append(h('div', { class: 'arrempty' }, h('p', { text: 'Add a track to start an arrangement.' })));
  tracks.forEach((t, i) => {
    const col = arrCol(t, i), param = AR.auto[t.id];
    const head = h('div', { class: 'arrth' + (t.mute ? ' muted' : ''), style: `--tc:${col}` },
      h('i', { class: 'arrsw' }),
      h('span', { class: 'arrtn', text: t.name || 'Track', 'data-tip': t.name }),
      h('div', { class: 'arrthb' },
        h('button', { type: 'button', class: 'arrtg' + (t.mute ? '' : ' on'), 'aria-pressed': String(!t.mute), 'data-tip': 'Track on or off', text: 'On', onclick: () => act(t.id, { mute: !t.mute }) }),
        h('button', { type: 'button', class: 'arrtg s' + (t.solo ? ' on' : ''), 'aria-pressed': String(!!t.solo), 'data-tip': 'Solo', text: 'S', onclick: () => act(t.id, { solo: !t.solo }) }),
        h('button', { type: 'button', class: 'arrtg a' + (param ? ' on' : ''), 'aria-pressed': String(!!param), 'data-tip': 'Automation: off, volume, pan', text: param === 'pan' ? 'Pan' : param === 'vol' ? 'Vol' : 'A', onclick: () => { AR.auto[t.id] = !param ? 'vol' : param === 'vol' ? 'pan' : undefined; if (!AR.auto[t.id]) delete AR.auto[t.id]; arrPaint(true); } })));
    heads.append(head);
    const lane = h('div', { class: 'arrlane', style: `--tc:${col}` });
    lane._tid = t.id;
    for (const c of t.arr || []) lane.append(arrClipEl(t, c, col));
    lanes.append(lane);
    if (param) {
      heads.append(h('div', { class: 'arrth auto' }, h('span', { text: param === 'vol' ? 'Volume' : 'Pan' }), h('small', { text: 'Click to add points' })));
      lanes.append(arrAutoEl(t, param, col));
    }
  });
  arrLoopPaint();
  arrTicks();
  arrSounds();
  arrHeadPaint();
}
// The canvas runs a little past the last sound or the loop, and at least 64 bars.
function arrEnd() {
  let e = 64 * ARR_BAR;
  for (const t of arrTracks()) for (const c of t.arr || []) e = Math.max(e, c.start + c.len + 16 * ARR_BAR);
  const lp = arrLoop();
  return Math.min(3996, Math.max(e, lp.start + lp.len + 8 * ARR_BAR));
}

/* ---- one placed sound */
function arrClipEl(t, c, col) {
  const k = arrKey(t.id, c.id);
  const el = h('div', { class: 'arrclip' + (AR.sel.has(k) ? ' sel' : '') + (c.mute ? ' off' : ''), style: `left:${c.start * AR.ppb}px;width:${Math.max(4, c.len * AR.ppb)}px;--cc:${colCss(c.color) || col}`, 'data-tip': `${c.name} - ${fmtPos(c.start)}, ${(+c.len).toFixed(2)} beats` },
    h('span', { class: 'arrcn', text: c.name }),
    h('canvas', { class: 'arrwave' }),
    h('i', { class: 'arredge l' }), h('i', { class: 'arredge r' }));
  el._tid = t.id; el._cid = c.id;
  arrWave(el, c);
  return el;
}
async function arrPeaks(file, ask) {
  const have = AR.peaks.get(file);
  if (have) return have;
  const p = api(ask).then(j => { const v = { peaks: j.peaks || [], seconds: j.seconds || 0 }; AR.peaks.set(file, v); return v; }).catch(() => { AR.peaks.delete(file); return null; });
  AR.peaks.set(file, p);
  return p;
}
async function arrWave(el, c) {
  const w = await arrPeaks(c.file, `/app/arr/wave?track=${encodeURIComponent(el._tid)}&id=${encodeURIComponent(c.id)}&n=1200`);
  if (!w || !w.peaks.length || !el.isConnected) return;
  const cv = el.querySelector('canvas'), dpr = window.devicePixelRatio || 1;
  const W = Math.max(1, Math.min(8000, Math.round(c.len * AR.ppb))), H = ARR_LANE - 22;
  cv.width = Math.round(W * dpr); cv.height = Math.round(H * dpr);
  cv.style.width = W + 'px'; cv.style.height = H + 'px';
  const g = cv.getContext('2d');
  g.scale(dpr, dpr);
  g.fillStyle = getComputedStyle(el).getPropertyValue('--cc').trim() || '#89b4fa';
  const secs = w.seconds, n = w.peaks.length, mid = H / 2, gain = Math.min(2, c.gain ?? 1);
  for (let x = 0; x < W; x++) {
    let s = c.offset + arrSecs(x / AR.ppb);
    if (s >= secs) { if (c.looped === false || secs <= 0) break; s %= secs; }
    const p = w.peaks[Math.min(n - 1, Math.floor(s / secs * n))] * gain;
    const hh = Math.max(0.5, Math.min(mid, p * mid));
    g.fillRect(x, mid - hh, 1, hh * 2);
  }
}

/* ---- automation lane: a line through points; click to add, drag to move */
function arrAutoEl(t, param, col) {
  const lane = h('div', { class: 'arrauto', style: `--tc:${col}` });
  lane._tid = t.id; lane._param = param;
  arrAutoDraw(lane, (param === 'vol' ? t.auto_vol : t.auto_pan) || []);
  lane.addEventListener('pointerdown', arrAutoDown);
  lane.addEventListener('contextmenu', e => {
    const dot = e.target.closest('.apt');
    e.preventDefault(); e.stopPropagation();
    if (dot) { const pts = arrAutoPts(lane).filter((_, i) => i !== +dot.dataset.i); arrAutoSend(lane, pts); return; }
    showMenu([{ label: 'Clear this automation', run: () => arrAutoSend(lane, []) }], { x: e.clientX, y: e.clientY });
  });
  return lane;
}
const arrVY = (param, v) => { const H = ARR_AUTO - 8; return 4 + (param === 'vol' ? (1 - Math.min(1, Math.sqrt(v / 2))) : (1 - (v + 1) / 2)) * H; };
const arrYV = (param, y) => { const f = 1 - Math.max(0, Math.min(1, (y - 4) / (ARR_AUTO - 8))); return param === 'vol' ? 2 * f * f : f * 2 - 1; };
function arrAutoPts(lane) { const t = arrTracks().find(x => x.id === lane._tid) || {}; return [...((lane._param === 'vol' ? t.auto_vol : t.auto_pan) || [])]; }
function arrAutoDraw(lane, pts) {
  const p = lane._param, W = arrEnd() * AR.ppb;
  const xy = pts.map(q => [q.b * AR.ppb, arrVY(p, q.v)]);
  const line = !xy.length ? '' : [[0, xy[0][1]], ...xy, [W, xy[xy.length - 1][1]]].map(([x, y]) => `${x.toFixed(1)},${y.toFixed(1)}`).join(' ');
  lane.innerHTML = `<svg class="arrasvg" width="${W}" height="${ARR_AUTO}" aria-hidden="true">${line ? `<polyline points="${line}"/>` : `<line x1="0" x2="${W}" y1="${arrVY(p, p === 'vol' ? 1 : 0)}" y2="${arrVY(p, p === 'vol' ? 1 : 0)}" class="none"/>`}</svg>`;
  xy.forEach(([x, y], i) => lane.append(h('i', { class: 'apt', 'data-i': String(i), style: `left:${x}px;top:${y}px`, 'data-tip': p === 'vol' ? db(pts[i].v) : panTxt(pts[i].v) })));
}
const panTxt = v => Math.abs(v) < 0.01 ? 'Centre' : `${Math.round(Math.abs(v) * 50)}${v < 0 ? 'L' : 'R'}`;
function arrAutoDown(e) {
  if (e.button !== 0) return;
  const lane = e.currentTarget, r = lane.getBoundingClientRect(), p = lane._param;
  let pts = arrAutoPts(lane), dot = e.target.closest('.apt'), i;
  const at = ev => ({ b: Math.max(0, arrSnap((ev.clientX - r.left) / AR.ppb, ev.altKey)), v: arrYV(p, ev.clientY - r.top) });
  if (dot) i = +dot.dataset.i;
  else { const q = at(e); pts.push(q); pts.sort((a, b) => a.b - b.b); i = pts.indexOf(q); }
  e.preventDefault(); lane.setPointerCapture(e.pointerId); AR.drag = { mode: 'auto' };
  arrAutoDraw(lane, pts);
  const move = ev => { const q = at(ev); const lo = i > 0 ? pts[i - 1].b : 0, hi = i < pts.length - 1 ? pts[i + 1].b : Infinity; pts[i] = { b: Math.min(hi, Math.max(lo, q.b)), v: q.v }; arrAutoDraw(lane, pts); };
  const up = () => { lane.removeEventListener('pointermove', move); lane.removeEventListener('pointerup', up); lane.removeEventListener('pointercancel', up); AR.drag = null; arrAutoSend(lane, pts); };
  lane.addEventListener('pointermove', move); lane.addEventListener('pointerup', up); lane.addEventListener('pointercancel', up);
}
async function arrAutoSend(lane, pts) {
  sessShown = ++sessSent;
  try { const j = await api('/app/arr/auto', { track: lane._tid, param: lane._param, points: pts.map(q => ({ b: +q.b.toFixed(4), v: +q.v.toFixed(4) })) }); arrTake(j); }
  catch (e) { toast(e.message, 'bad'); arrPaint(true); }
}

/* ---- ruler, loop brace, playhead */
function arrTicks() {
  if (SM.tab !== 'arr' || !AR.built) return;
  const sc = $('#arrScroll'), el = $('#arrTicks');
  const x0 = sc.scrollLeft, x1 = x0 + sc.clientWidth;
  let every = 1; while (every * ARR_BAR * AR.ppb < 56) every *= 2;
  const out = [];
  for (let bar = Math.floor(x0 / (ARR_BAR * AR.ppb) / every) * every; bar * ARR_BAR * AR.ppb < x1; bar += every) {
    const x = bar * ARR_BAR * AR.ppb;
    out.push(`<b style="left:${x}px">${bar + 1}</b>`);
    if (every === 1 && AR.ppb >= 10) for (let k = 1; k < ARR_BAR; k++) out.push(`<i style="left:${x + k * AR.ppb}px"></i>`);
  }
  el.innerHTML = out.join('');
  $('#arrLanes').style.setProperty('--bar', (ARR_BAR * AR.ppb * every) + 'px');
  $('#arrLanes').style.setProperty('--beat', (AR.ppb * (every === 1 ? 1 : every * ARR_BAR)) + 'px');
}
function arrLoopPaint() {
  const lp = arrLoop(), b = $('#arrBrace');
  b.style.left = lp.start * AR.ppb + 'px'; b.style.width = lp.len * AR.ppb + 'px';
  b.classList.toggle('on', !!lp.on);
  b.dataset.tip = `Loop ${fmtPos(lp.start)} for ${lp.len / ARR_BAR} bar${lp.len === ARR_BAR ? '' : 's'}${lp.on ? '' : ' (off)'}`;
  const lb = $('#arrLoopB'); lb.setAttribute('aria-pressed', String(!!lp.on)); lb.classList.toggle('on', !!lp.on);
}
function arrRulerDown(e) {
  if (e.button !== 0) return;
  const r = e.currentTarget.getBoundingClientRect();
  arrTransport('seek', Math.max(0, arrSnap((e.clientX - r.left) / AR.ppb, e.altKey)));
}
function arrBraceDown(e) {
  if (e.button !== 0) return;
  const strip = e.currentTarget, r = strip.getBoundingClientRect(), lp = { ...arrLoop() };
  const beatAt = ev => Math.max(0, arrSnap((ev.clientX - r.left) / AR.ppb, ev.altKey) );
  const start0 = lp.start, len0 = lp.len, b0 = (e.clientX - r.left) / AR.ppb;
  const edge = e.target.classList.contains('l') ? 'l' : e.target.classList.contains('r') ? 'r' : e.target.closest('.arrbrace') ? 'move' : 'new';
  const minLen = Math.max(AR.snap || 0.25, 0.25);
  if (edge === 'new') { lp.start = beatAt(e); lp.len = minLen; }
  e.preventDefault(); strip.setPointerCapture(e.pointerId); AR.drag = { mode: 'loop' };
  const box = $('#arrBrace');
  const show = () => { box.style.left = lp.start * AR.ppb + 'px'; box.style.width = lp.len * AR.ppb + 'px'; };
  let moved = false;
  const move = ev => {
    moved = true;
    const b = beatAt(ev);
    if (edge === 'move') lp.start = Math.max(0, arrSnap(start0 + (ev.clientX - r.left) / AR.ppb - b0, ev.altKey));
    else if (edge === 'l') { const end = start0 + len0; lp.start = Math.min(end - minLen, b); lp.len = end - lp.start; }
    else if (edge === 'r') lp.len = Math.max(minLen, b - lp.start);
    else { const a = Math.min(b, lp.start), z = Math.max(b, lp.start + minLen); lp.len = Math.max(minLen, z - a); lp.start = a; }
    show();
  };
  const up = () => {
    strip.removeEventListener('pointermove', move); strip.removeEventListener('pointerup', up); strip.removeEventListener('pointercancel', up); AR.drag = null;
    if (edge === 'move' && !moved) { arrLoopSet({ on: !arrLoop().on }); return; }
    if (moved || edge === 'new') arrLoopSet({ start: +lp.start.toFixed(4), len: +lp.len.toFixed(4), on: true });
  };
  strip.addEventListener('pointermove', move); strip.addEventListener('pointerup', up); strip.addEventListener('pointercancel', up);
}
async function arrLoopSet(b) {
  sessShown = ++sessSent;
  try {
    const j = await api('/app/arr/loop', b);
    if (SM.data && SM.data.session && j.loop) SM.data.session.arr_loop = j.loop;
    arrLoopPaint();
  } catch (e) { toast(e.message, 'bad'); arrLoopPaint(); }
}
// Where the playhead is now: the last answer plus the time since, wrapped at the loop.
function arrBeatNow() {
  const L = AR.live;
  if (!L.playing) return L.beat;
  let b = L.beat + (performance.now() - AR.at) / 60000 * AR.tempo;
  const lp = arrLoop();
  if (lp.on && L.beat < lp.start + lp.len && b >= lp.start + lp.len && lp.len > 0) b = lp.start + ((b - lp.start) % lp.len);
  return b;
}
function arrHeadPaint() {
  if (!AR.built) return;
  const b = arrBeatNow(), x = b * AR.ppb;
  $('#arrHead').style.transform = `translateX(${x}px)`;
  $('#arrMark').style.transform = `translateX(${AR.live.marker * AR.ppb}px)`;
  const pos = fmtPos(b), out = $('#arrPos');
  if (out.textContent !== pos) out.textContent = pos;
  if (AR.live.playing && AR.follow && !AR.drag) {
    const sc = $('#arrScroll'), w = sc.clientWidth;
    if (x < sc.scrollLeft || x > sc.scrollLeft + w - 40) sc.scrollLeft = Math.max(0, x - 40);
  }
}
function arrActive() { return SM.tab === 'arr' && !V.hidden && !document.hidden; }
function arrFrame() {
  AR.raf = 0;
  if (!arrActive()) return;
  arrHeadPaint();
  if (AR.live.playing) AR.raf = requestAnimationFrame(arrFrame);
}

/* ---- the engine: poll the playhead only while this view shows */
async function arrPoll() {
  if (!arrActive() || AR.polling) return;
  clearTimeout(AR.timer);
  AR.timer = 0;
  AR.polling = true;
  const epoch = AR.visibilityEpoch;
  try {
    const j = await api('/app/arr/live');
    if (!arrActive() || epoch !== AR.visibilityEpoch) return;
    AR.live = j.arr || AR.live; AR.tempo = j.tempo || 120; AR.running = !!j.running; AR.at = performance.now();
    const play = $('#arrPlay');
    play.setAttribute('aria-pressed', String(!!AR.live.playing)); play.classList.toggle('on', !!AR.live.playing);
    const back = $('#arrBack'), over = (AR.live.over || []).length;
    back.hidden = !over; back.classList.toggle('hot', !!over);
    if (AR.live.playing && !AR.raf) AR.raf = requestAnimationFrame(arrFrame);
    if (!AR.live.playing) arrHeadPaint();
  } catch (e) { /* the next poll tries again */ }
  finally {
    AR.polling = false;
    if (arrActive()) AR.timer = setTimeout(arrPoll, epoch !== AR.visibilityEpoch ? 0 : AR.live.playing ? 250 : 600);
  }
}
async function arrTransport(what, beat) {
  // With the mixer off the marker lives here; Play turns the mixer on and starts from it.
  if (!AR.running) {
    const L = AR.live;
    if (what === 'seek') { L.beat = L.marker = beat; arrHeadPaint(); return; }
    if (what === 'stop') { const lp = arrLoop(); L.beat = L.marker = L.beat !== L.marker ? L.marker : lp.on ? lp.start : 0; arrHeadPaint(); return; }
    if (what === 'toggle' || what === 'play') { what = 'play'; beat = L.marker; }
  }
  try {
    await api('/app/arr/transport', beat == null ? { do: what } : { do: what, beat });
    if (what === 'seek' && !AR.live.playing) { AR.live.beat = beat; AR.live.marker = beat; arrHeadPaint(); }
  } catch (e) { toast(e.message, 'bad'); }
  arrPoll();
}
function arrEnter() {
  arrBuild();
  arrPaint(true);
  arrPoll();
}
function arrVisibility() {
  const paused = V.hidden || document.hidden;
  if (paused === AR.paused) return;
  AR.paused = paused;
  AR.visibilityEpoch++;
  if (!paused) { arrPoll(); return; }
  clearTimeout(AR.timer);
  cancelAnimationFrame(AR.raf);
  AR.timer = 0;
  AR.raf = 0;
}
document.addEventListener('visibilitychange', arrVisibility);

/* ---- zoom keeps the beat under the pointer (or the playhead) still */
function arrZoom(f, px) {
  const sc = $('#arrScroll');
  const x = px ?? Math.max(0, arrBeatNow() * AR.ppb - sc.scrollLeft);
  const beat = (sc.scrollLeft + x) / AR.ppb;
  AR.ppb = Math.max(ARR_MIN_PPB, Math.min(ARR_MAX_PPB, AR.ppb * f));
  lsSet('etcher.arr.ppb', AR.ppb.toFixed(2));
  arrPaint(true);
  sc.scrollLeft = Math.max(0, beat * AR.ppb - x);
  arrTicks();
}

/* ---- editing sounds: select, move (also across tracks), trim either edge */
const arrFind = (tid, cid) => { const t = arrTracks().find(x => x.id === tid); return t && (t.arr || []).find(c => c.id === cid); };
function arrSelPaint() { $$('#arrLanes .arrclip').forEach(el => el.classList.toggle('sel', AR.sel.has(arrKey(el._tid, el._cid)))); }
function arrLaneAt(y) {
  const lanes = $$('#arrLanes .arrlane');
  return lanes.find(l => { const r = l.getBoundingClientRect(); return y >= r.top && y < r.bottom; }) || null;
}
function arrLaneDown(e) {
  if (e.button !== 0) return;
  const clip = e.target.closest('.arrclip'), lane = e.target.closest('.arrlane');
  if (!lane) return;
  $('#arrScroll').focus({ preventScroll: true });
  if (!clip) {
    if (!e.shiftKey && !e.ctrlKey) { AR.sel.clear(); arrSelPaint(); }
    const r = lane.getBoundingClientRect();
    arrTransport('seek', Math.max(0, arrSnap((e.clientX - r.left) / AR.ppb, e.altKey)));
    return;
  }
  const k = arrKey(clip._tid, clip._cid);
  if (e.ctrlKey || e.shiftKey) { AR.sel.has(k) ? AR.sel.delete(k) : AR.sel.add(k); arrSelPaint(); if (!AR.sel.has(k)) return; }
  else if (!AR.sel.has(k)) { AR.sel.clear(); AR.sel.add(k); arrSelPaint(); }
  const mode = e.target.classList.contains('l') ? 'l' : e.target.classList.contains('r') ? 'r' : 'move';
  const items = [...AR.sel].map(s => { const [tid, cid] = s.split('|'); const c = arrFind(tid, cid); const el = $$('#arrLanes .arrclip').find(x => x._tid === tid && x._cid === cid); return c && el ? { tid, c: { ...c }, el, lane: el.parentElement } : null; }).filter(Boolean);
  if (!items.length) return;
  const lanes = $$('#arrLanes .arrlane'), idx0 = lanes.indexOf(lane);
  const x0 = e.clientX, anchor = items.find(it => it.c.id === clip._cid && it.tid === clip._tid).c;
  let dB = 0, dL = 0, moved = false;
  e.preventDefault(); lane.setPointerCapture(e.pointerId);
  AR.drag = { mode };
  document.body.classList.add(mode === 'move' ? 'arrgrab' : 'arrtrim');
  const move = ev => {
    const raw = (ev.clientX - x0) / AR.ppb;
    if (!moved && Math.abs(ev.clientX - x0) < 3 && Math.abs(ev.clientY - e.clientY) < 3) return;
    moved = true;
    if (mode === 'move') {
      dB = arrSnap(anchor.start + raw, ev.altKey) - anchor.start;
      dB = Math.max(dB, -Math.min(...items.map(it => it.c.start)));
      const over = arrLaneAt(ev.clientY); dL = over ? lanes.indexOf(over) - idx0 : 0;
      dL = Math.max(dL, -Math.min(...items.map(it => lanes.indexOf(it.lane))));
      dL = Math.min(dL, lanes.length - 1 - Math.max(...items.map(it => lanes.indexOf(it.lane))));
      for (const it of items) { it.el.style.left = (it.c.start + dB) * AR.ppb + 'px'; it.el.style.transform = dL ? `translateY(${(lanes[lanes.indexOf(it.lane) + dL].offsetTop - it.lane.offsetTop)}px)` : ''; }
    } else {
      dB = raw;
      for (const it of items) {
        const c = it.c, minL = 1 / 16;
        if (mode === 'r') { const len = Math.max(minL, arrSnap(c.start + c.len + dB, ev.altKey) - c.start); it.el.style.width = len * AR.ppb + 'px'; it.nl = len; }
        else {
          const end = c.start + c.len;
          let st = Math.min(end - minL, Math.max(0, arrSnap(c.start + dB, ev.altKey)));
          if (!c.looped && c.offset + arrSecs(st - c.start) < 0) st = c.start - arrBeats(c.offset);
          it.el.style.left = st * AR.ppb + 'px'; it.el.style.width = (end - st) * AR.ppb + 'px'; it.ns = st;
        }
      }
    }
  };
  const up = () => {
    lane.removeEventListener('pointermove', move); lane.removeEventListener('pointerup', up); lane.removeEventListener('pointercancel', up);
    document.body.classList.remove('arrgrab', 'arrtrim'); AR.drag = null;
    if (!moved) return;
    const lanesBy = arrLanesCopy();
    for (const it of items) {
      const from = lanesBy[it.tid], i = from.findIndex(c => c.id === it.c.id);
      if (i < 0) continue;
      const c = from[i];
      c._k = true;
      if (mode === 'move') {
        c.start = +(c.start + dB).toFixed(6);
        const to = lanes[lanes.indexOf(it.lane) + dL]._tid;
        if (to !== it.tid) { from.splice(i, 1); lanesBy[to].push(c); AR.sel.delete(arrKey(it.tid, c.id)); AR.sel.add(arrKey(to, c.id)); }
      } else if (mode === 'r' && it.nl != null) c.len = +it.nl.toFixed(6);
      else if (mode === 'l' && it.ns != null) {
        const d = it.ns - c.start; let off = c.offset + arrSecs(d);
        const w = AR.peaks.get(c.file);
        if (off < 0 || (w && w.seconds && c.looped !== false)) { const secs = (w && w.seconds) || 0; if (secs > 0) off = ((off % secs) + secs) % secs; else off = Math.max(0, off); }
        c.offset = +off.toFixed(6); c.start = +it.ns.toFixed(6); c.len = +(c.len - d).toFixed(6);
      }
    }
    const touched = new Set(items.map(it => it.tid));
    if (mode === 'move' && dL) for (const it of items) touched.add(lanes[lanes.indexOf(it.lane) + dL]._tid);
    arrSend(Object.fromEntries([...touched].map(t => [t, lanesBy[t]])));
  };
  lane.addEventListener('pointermove', move); lane.addEventListener('pointerup', up); lane.addEventListener('pointercancel', up);
}
function arrLanesCopy() { return Object.fromEntries(arrTracks().map(t => [t.id, (t.arr || []).map(c => ({ ...c }))])); }
// Take the session the server answers with, then repaint.
function arrTake(j) { if (j && j.session && SM.data) { SM.data.session = j.session; arrPaint(true); } }
// A sound moved, trimmed or dropped over others cuts them away, as in Live: covered sounds go, sounds it
// overlaps lose the covered part, and one it lands inside is split round it. Marked sounds (_k) win.
function arrCut(list) {
  const keep = list.filter(c => c._k);
  if (!keep.length) return list;
  let out = list.filter(c => !c._k);
  for (const k of keep) {
    const a = k.start, b = k.start + k.len, next = [];
    for (const c of out) {
      const s = c.start, e = c.start + c.len;
      if (e <= a + 1e-6 || s >= b - 1e-6) { next.push(c); continue; }
      const tail = (from) => {
        const d = from - s, w = AR.peaks.get(c.file), secs = (w && w.seconds) || 0;
        let off = c.offset + arrSecs(d); if (secs > 0 && c.looped !== false) off %= secs;
        return { ...c, id: '', start: +from.toFixed(6), len: +(e - from).toFixed(6), offset: +off.toFixed(6) };
      };
      if (s < a - 1e-6) next.push({ ...c, len: +(a - s).toFixed(6) });
      if (e > b + 1e-6) { const t = tail(b); if (s >= a - 1e-6) t.id = c.id; next.push(t); }
    }
    out = next;
  }
  for (const k of keep) delete k._k;
  return [...out, ...keep].sort((x, y) => x.start - y.start);
}
async function arrSend(lanes, msg) {
  for (const t in lanes) if (lanes[t].some(c => c._k)) lanes[t] = arrCut(lanes[t]);
  // Show the change at once; the server's answer replaces it.
  if (SM.data) for (const t of SM.data.session.tracks) if (lanes[t.id]) t.arr = lanes[t.id];
  arrPaint(true);
  sessShown = ++sessSent;
  try { const j = await api('/app/arr/set', { lanes }); arrTake(j); if (msg) toast(msg, 'ok', { label: 'Undo', run: () => undoStep(false) }); }
  catch (e) { toast(e.message, 'bad'); loadSession().then(() => arrPaint(true)); }
}
function arrDelete() {
  if (!AR.sel.size) return false;
  const lanes = arrLanesCopy(), touched = {};
  for (const k of AR.sel) { const [tid, cid] = k.split('|'); if (!lanes[tid]) continue; lanes[tid] = lanes[tid].filter(c => c.id !== cid); touched[tid] = lanes[tid]; }
  const n = AR.sel.size; AR.sel.clear();
  arrSend(touched, n === 1 ? 'Deleted the sound.' : `Deleted ${n} sounds.`);
  return true;
}
// Copies land straight after the selection, as in Live.
function arrDuplicate() {
  if (!AR.sel.size) return false;
  const lanes = arrLanesCopy(), picks = [];
  for (const k of AR.sel) { const [tid, cid] = k.split('|'); const c = (lanes[tid] || []).find(x => x.id === cid); if (c) picks.push([tid, c]); }
  if (!picks.length) return false;
  const lo = Math.min(...picks.map(([, c]) => c.start)), hi = Math.max(...picks.map(([, c]) => c.start + c.len)), span = hi - lo, touched = {};
  for (const [tid, c] of picks) { lanes[tid].push({ ...c, id: '', start: +(c.start + span).toFixed(6), _k: true }); touched[tid] = lanes[tid]; }
  AR.sel.clear();
  arrSend(touched);
  return true;
}
function arrSelectAll() { AR.sel = new Set(arrTracks().flatMap(t => (t.arr || []).map(c => arrKey(t.id, c.id)))); arrSelPaint(); }
function arrSetClip(tid, cid, patch) {
  const lanes = arrLanesCopy(), c = (lanes[tid] || []).find(x => x.id === cid);
  if (!c) return;
  Object.assign(c, patch);
  arrSend({ [tid]: lanes[tid] });
}
// Split the sound under the playhead, or at a beat.
function arrSplit(tid, cid, at) {
  const lanes = arrLanesCopy(), list = lanes[tid] || [], i = list.findIndex(x => x.id === cid);
  if (i < 0) return;
  const c = list[i];
  if (at <= c.start + 1 / 16 || at >= c.start + c.len - 1 / 16) { toast('Put the playhead inside the sound to split it.', 'info'); return; }
  const left = { ...c, len: +(at - c.start).toFixed(6) };
  const right = { ...c, id: '', start: +at.toFixed(6), len: +(c.start + c.len - at).toFixed(6), offset: +(c.offset + arrSecs(at - c.start)).toFixed(6) };
  list.splice(i, 1, left, right);
  arrSend({ [tid]: list });
}

/* ---- menus and adding sounds */
function arrLaneCtx(e) {
  const clip = e.target.closest('.arrclip'), lane = e.target.closest('.arrlane');
  if (!lane) return;
  e.preventDefault();
  const r = lane.getBoundingClientRect(), beat = Math.max(0, arrSnap((e.clientX - r.left) / AR.ppb));
  if (!clip) { showMenu(arrAddItems(lane._tid, beat), { x: e.clientX, y: e.clientY }); return; }
  const k = arrKey(clip._tid, clip._cid);
  if (!AR.sel.has(k)) { AR.sel.clear(); AR.sel.add(k); arrSelPaint(); }
  const c = arrFind(clip._tid, clip._cid);
  if (!c) return;
  const set = p => arrSetClip(clip._tid, clip._cid, p);
  showMenu([
    { label: 'Rename', run: () => askText('Sound name', c.name, '', v => v ? set({ name: v }) : toast('Enter a name.', 'bad')) },
    { label: 'Colour', run: () => pickColourThen(c.color, col => set({ color: col })) },
    { label: 'Volume', key: db(c.gain ?? 1), run: () => askVolume(c.gain ?? 1, g => set({ gain: g })) },
    { label: c.looped === false ? 'Loop the sound when it is longer' : 'Stop looping the sound', key: c.looped === false ? '' : 'On', run: () => set({ looped: c.looped === false }) },
    { label: c.mute ? 'Turn the sound on' : 'Turn the sound off', key: c.mute ? 'Off' : '', run: () => set({ mute: !c.mute }) },
    { sep: true },
    { label: 'Split at the playhead', key: 'Ctrl+E', run: () => arrSplit(clip._tid, clip._cid, AR.live.marker) },
    { label: 'Duplicate', key: 'Ctrl+D', run: arrDuplicate },
    { label: 'Delete', key: 'Del', run: arrDelete },
  ], { x: e.clientX, y: e.clientY });
}
function arrLaneDbl(e) {
  if (e.target.closest('.arrclip')) return;
  const lane = e.target.closest('.arrlane');
  if (!lane) return;
  const r = lane.getBoundingClientRect();
  showMenu(arrAddItems(lane._tid, Math.max(0, arrSnap((e.clientX - r.left) / AR.ppb))), { x: e.clientX, y: e.clientY });
}
// Every session clip, and every sound already on the timeline, is a sound the Arrangement can use.
function arrSoundsAll() {
  const out = [], seen = new Set();
  arrTracks().forEach((t, ti) => (t.clips || []).forEach((c, slot) => {
    if (!c || !c.file || seen.has(c.file)) return;
    seen.add(c.file);
    out.push({ name: c.name || 'Sound', file: c.file, gain: c.gain ?? 1, loop: !!c.loop, color: c.color || '', from: t.name, tid: t.id, slot, col: colCss(c.color) || arrCol(t, ti) });
  }));
  arrTracks().forEach((t, ti) => (t.arr || []).forEach(c => {
    if (!c || !c.file || seen.has(c.file)) return;
    seen.add(c.file);
    out.push({ name: c.name || 'Sound', file: c.file, gain: c.gain ?? 1, loop: c.looped !== false, color: c.color || '', from: t.name, tid: t.id, cid: c.id, col: colCss(c.color) || arrCol(t, ti) });
  }));
  return out;
}
function arrAddItems(tid, beat) {
  const list = arrSoundsAll();
  const file = { label: 'Add a sound file...', key: fmtPos(beat), run: () => arrPickFile(tid, beat) };
  if (!list.length) return [file];
  return [file, { sep: true }, ...list.slice(0, 40).map(s => ({ label: `${s.name}  (${s.from})`, key: fmtPos(beat), run: () => arrPlace(s, tid, beat) }))];
}
async function arrPlace(s, tid, beat) {
  let secs = s.secs || 0;
  if (!secs) {
    const ask = s.slot != null ? `/app/clips/wave?track=${encodeURIComponent(s.tid)}&slot=${s.slot}`
      : `/app/arr/wave?track=${encodeURIComponent(s.tid)}&id=${encodeURIComponent(s.cid)}&n=1200`;
    try { const j = await api(ask); secs = j.seconds || 0; AR.peaks.set(s.file, { peaks: j.peaks || [], seconds: secs }); }
    catch (e) { toast(e.message, 'bad'); return; }
  }
  if (!secs) { toast('That sound is empty.', 'bad'); return; }
  try { const j = await api('/app/arr/live'); AR.tempo = j.tempo || AR.tempo; } catch (e) { /* keep the last tempo */ }
  const lanes = arrLanesCopy();
  if (!lanes[tid]) return;
  lanes[tid].push({ id: '', name: s.name, file: s.file, start: +beat.toFixed(6), len: +Math.max(1 / 16, arrBeats(secs)).toFixed(6), offset: 0, gain: s.gain ?? 1, looped: s.loop ?? true, color: s.color || '', mute: false, _k: true });
  arrSend({ [tid]: lanes[tid] }, s.secs ? `Added ${s.name}.` : '');
}
// Sound files from the computer: copied into the clips folder, then placed.
const ARR_AUDIO = /\.(wav|wave|mp3|flac|ogg|oga|aif|aiff|m4a|aac|opus|wma)$/i;
async function arrUpload(f) {
  const r = await fetch(`/app/arr/upload?name=${encodeURIComponent(f.name)}`, { method: 'POST', headers: { 'X-Etcher': '1' }, body: f });
  const j = await r.json().catch(() => ({}));
  if (!r.ok) throw new Error(j.error || `Could not add ${f.name}.`);
  return j;
}
async function arrAddFiles(files, tid, beat) {
  const list = [...files].filter(f => ARR_AUDIO.test(f.name));
  if (!list.length) { toast('Drop a sound file (wav, mp3, flac, ogg, aiff).', 'bad'); return; }
  let at = beat;
  for (const f of list) {
    toast(`Adding ${f.name}...`);
    try {
      const j = await arrUpload(f);
      if (!j.seconds) { toast(`${f.name} is empty.`, 'bad'); continue; }
      await arrPlace({ name: j.name, file: j.file, secs: j.seconds, gain: 1, loop: false }, tid, at);
      at += arrBeats(j.seconds);
    } catch (e) { toast(e.message, 'bad'); }
  }
}
function arrPickFile(tid, beat) {
  const inp = h('input', { type: 'file', accept: 'audio/*,.wav,.mp3,.flac,.ogg,.aif,.aiff,.m4a', multiple: true, style: 'display:none' });
  inp.addEventListener('change', () => { if (inp.files.length) arrAddFiles(inp.files, tid, beat); inp.parentNode && inp.parentNode.removeChild(inp); });
  document.body.append(inp);
  inp.click();
}
function arrDropMark(lane) { $$('#arrLanes .arrlane').forEach(l => l.classList.toggle('drop', l === lane)); }
function arrDropOver(e) {
  if (![...(e.dataTransfer?.types || [])].includes('Files')) return;
  e.preventDefault(); e.dataTransfer.dropEffect = 'copy';
  arrDropMark(arrLaneAt(e.clientY));
}
function arrDrop(e) {
  if (!e.dataTransfer?.files?.length) return;
  e.preventDefault();
  arrDropMark(null);
  const lane = arrLaneAt(e.clientY) || $$('#arrLanes .arrlane')[0];
  if (!lane) { toast('Add a track first.', 'bad'); return; }
  const r = lane.getBoundingClientRect();
  arrAddFiles(e.dataTransfer.files, lane._tid, Math.max(0, arrSnap((e.clientX - r.left) / AR.ppb)));
}
function arrSounds() {
  const box = $('#arrSoundList');
  if (!box) return;
  const list = arrSoundsAll();
  box.replaceChildren(...(list.length ? list.map(s => {
    const el = h('div', { class: 'arrsnd', role: 'listitem', style: `--cc:${s.col}`, 'data-tip': `${s.name} from ${s.from}. Drag onto a track.` }, h('i'), h('span', { text: s.name }), h('small', { text: s.from }));
    el.addEventListener('pointerdown', e => arrSoundDrag(e, s, el));
    return el;
  }) : [h('p', { class: 'muted arrhint', text: 'No sounds yet. Drop sound files onto a track, or right-click a track and pick Add a sound file.' })]));
}
// Drag a sound from the list onto a lane; a ghost shows where it lands.
function arrSoundDrag(e, s, el) {
  if (e.button !== 0) return;
  e.preventDefault(); el.setPointerCapture(e.pointerId);
  const ghost = h('div', { class: 'arrghost', style: `--cc:${s.col}`, text: s.name });
  let target = null, beat = 0;
  const move = ev => {
    const lane = arrLaneAt(ev.clientY), sc = $('#arrScroll').getBoundingClientRect();
    const inside = lane && ev.clientX >= sc.left && ev.clientX <= sc.right;
    target = inside ? lane : null;
    if (!target) { ghost.remove(); return; }
    const r = lane.getBoundingClientRect();
    beat = Math.max(0, arrSnap((ev.clientX - r.left) / AR.ppb, ev.altKey));
    ghost.style.left = beat * AR.ppb + 'px';
    if (ghost.parentElement !== lane) lane.append(ghost);
  };
  const up = () => {
    el.removeEventListener('pointermove', move); el.removeEventListener('pointerup', up); el.removeEventListener('pointercancel', up);
    ghost.remove();
    if (target) arrPlace(s, target._tid, beat);
  };
  el.addEventListener('pointermove', move); el.addEventListener('pointerup', up); el.addEventListener('pointercancel', up);
}

/* ---- keys while the Arrangement shows (they run before the mixer's own) */
window.addEventListener('keydown', e => {
  if (SM.tab !== 'arr' || e.metaKey || typingIn(e.target) || (typeof dialogUp === 'function' && dialogUp()) || $('.menu')) return;
  const k = e.key, ctrl = e.ctrlKey;
  let done = true;
  if (k === ' ' && !ctrl) { if (!e.repeat) arrTransport('toggle'); }
  else if ((k === 'Delete' || k === 'Backspace') && !ctrl) arrDelete();
  else if (ctrl && (k === 'd' || k === 'D')) arrDuplicate();
  else if (ctrl && (k === 'a' || k === 'A')) arrSelectAll();
  else if (ctrl && (k === 'l' || k === 'L')) arrLoopSet({ on: !arrLoop().on });
  else if (ctrl && (k === 'e' || k === 'E')) { const [s] = [...AR.sel]; if (s) { const [tid, cid] = s.split('|'); arrSplit(tid, cid, AR.live.marker); } }
  else if (!ctrl && (k === '+' || k === '=')) arrZoom(1.25);
  else if (!ctrl && k === '-') arrZoom(0.8);
  else if (k === 'Home' && !ctrl) arrTransport('seek', 0);
  else if (k === 'Tab' && !ctrl && !e.shiftKey && !e.altKey) setTab('session');
  else if (k === 'Escape' && AR.sel.size) { AR.sel.clear(); arrSelPaint(); }
  else done = false;
  if (done) { e.preventDefault(); e.stopImmediatePropagation(); }
}, true);

// Opened straight into Arrange: the view switch ran before this file loaded, so enter it now.
if (SM.tab === 'arr') arrEnter();
