'use strict';
// Knob, send bar and fader.
function editLevelKey(e, edit) {
  if (e.ctrlKey || e.altKey || e.metaKey) return;
  if (e.key === 'Enter' || e.key === 'F2') {
    e.preventDefault(); edit();
  } else if (/^[0-9.,+-]$/.test(e.key)) {
    e.preventDefault(); edit(e.key);
  }
}
/* ---- knob */
const KA = 135, KR = 12, KX = 18, KY = 17;
const kpt = (deg, r = KR) => { const a = deg * Math.PI / 180; return [(KX + r * Math.sin(a)).toFixed(2), (KY - r * Math.cos(a)).toFixed(2)]; };
function arc(a0, a1) {
  if (a1 < a0) [a0, a1] = [a1, a0];
  if (a1 - a0 < 0.5) return '';
  const [x0, y0] = kpt(a0), [x1, y1] = kpt(a1);
  return `M${x0} ${y0}A${KR} ${KR} 0 ${a1 - a0 > 180 ? 1 : 0} 1 ${x1} ${y1}`;
}
// {label, toPos(v), fromPos(p), def, text(v), bipolar, onInput(v), onLabel}
function knob(o) {
  const el = h('div', { class: 'knob', tabindex: 0, role: 'slider', 'aria-label': o.aria || o.label, 'data-ctx': '' },
    h('button', { class: 'kl', type: 'button', text: o.label, 'data-tip': o.labelTip || null }),
    h('span', { style: 'display:contents', html: `<svg viewBox="0 0 36 30"><path class="bg" d="${arc(-KA, KA)}"/><path class="fg"/><line class="pt"/></svg>` }).firstChild,
    h('small', { class: 'num' }));
  const fg = el.querySelector('.fg'), pt = el.querySelector('.pt'), txt = el.querySelector('small');
  let v = o.def;
  const draw = () => {
    const p = o.toPos(v), a = -KA + 2 * KA * p;
    fg.setAttribute('d', o.bipolar ? arc(0, a) : arc(-KA, a));
    const [x0, y0] = kpt(a, KR - 7), [x1, y1] = kpt(a, KR);
    pt.setAttribute('x1', x0); pt.setAttribute('y1', y0); pt.setAttribute('x2', x1); pt.setAttribute('y2', y1);
    txt.textContent = o.text(v);
    el.setAttribute('aria-valuetext', o.text(v));
  };
  const setV = (nv, emit) => { if (nv === v) return; v = nv; draw(); if (emit) o.onInput(v); };
  el.set = nv => { if (!el._drag && nv !== v) { v = nv; draw(); } };
  el.querySelector('.kl').onclick = e => { e.stopPropagation(); o.onLabel && o.onLabel(); };
  // With o.parse the number is clickable: type a level, Enter keeps it, Esc backs out (same as the send bars).
  if (o.parse) txt.dataset.tip = 'Click to enter a level';
  const edit = first => {
    if (el._ed) return;
    const inp = h('input', { class: 'sin num', value: first == null ? txt.textContent : first, 'aria-label': `${o.aria || o.label}, ${o.editHint || 'enter a level in dB'}`, inputmode: 'decimal', spellcheck: 'false', autocomplete: 'off' });
    inp._at = performance.now(); el._ed = inp; txt.replaceWith(inp); inp.focus();
    if (first == null) inp.select(); else inp.setSelectionRange(inp.value.length, inp.value.length);
    let done = false;
    const finish = ok => {
      if (done) return; done = true;
      const t = inp.value; el._ed = null; inp.replaceWith(txt);
      if (ok) { const nv = o.parse(t); if (nv == null) toast(o.editBad || 'Enter a level in dB, like -6, 0 or +3.', 'bad'); else setV(nv, true); }
      if (!document.activeElement || document.activeElement === document.body) el.focus({ preventScroll: true });
    };
    inp._finish = finish;
    inp.addEventListener('keydown', e => { e.stopPropagation(); if (e.key === 'Enter') { e.preventDefault(); finish(true); } else if (e.key === 'Escape') { e.preventDefault(); finish(false); } });
    inp.addEventListener('pointerdown', e => e.stopPropagation());
    inp.addEventListener('blur', () => finish(true));
  };
  el.addEventListener('pointerdown', e => {
    if (e.button !== 0 || !e.isPrimary || el._drag || e.target.closest('.kl')) return;
    e.preventDefault(); el.focus({ preventScroll: true }); el.setPointerCapture(e.pointerId); el._drag = true;
    let y = e.clientY, p = o.toPos(v), moved = false;
    const onNum = e.target === txt, y0 = e.clientY;
    const move = ev => {
      if (Math.abs(ev.clientY - y0) > 2) moved = true;
      if (!moved || y === ev.clientY) return;
      p = clamp(p + (y - ev.clientY) / (ev.shiftKey || ev.ctrlKey ? 600 : 150));
      y = ev.clientY;
      setV(o.fromPos(p), true);
    };
    const up = ev => {
      if (ev.type === 'pointerup') move(ev);
      el._drag = false;
      if (onNum && !moved && o.parse && ev.type === 'pointerup') edit();
    };
    drag(el, move, up);
  });
  el.addEventListener('dblclick', e => {
    if (e.target.closest('.kl')) return;
    const ed = el._ed;
    if (ed) { if (performance.now() - ed._at > 700) return; ed._finish(false); }
    setV(o.def, true);
  });
  el.addEventListener('wheel', e => { e.preventDefault(); setV(o.fromPos(clamp(o.toPos(v) - Math.sign(e.deltaY) * (e.shiftKey ? 0.005 : 0.02))), true); }, { passive: false });
  el.addEventListener('keydown', e => {
    if (e.target !== el) return;
    const d = { ArrowUp: 1, ArrowRight: 1, ArrowDown: -1, ArrowLeft: -1 }[e.key];
    if (d) { e.preventDefault(); setV(o.fromPos(clamp(o.toPos(v) + d * (e.shiftKey ? 0.005 : 0.02))), true); }
    else if (e.key === 'Home' || e.key === 'Delete') { e.preventDefault(); setV(o.def, true); }
    else if (o.parse) editLevelKey(e, edit);
  });
  draw();
  return el;
}
// Same options and methods as knob(), drawn as a thin bar you drag sideways.
function sendBar(o) {
  const el = h('div', { class: 'sbar', tabindex: 0, role: 'slider', 'aria-label': o.aria || o.label, 'data-ctx': '' },
    h('button', { class: 'kl', type: 'button', text: o.label, 'data-tip': o.labelTip || null }),
    h('small', { class: 'num', 'data-tip': 'Click to enter a level' }), h('div', { class: 'st' }, h('i')));
  const st = el.querySelector('.st'), fill = st.firstChild, txt = el.querySelector('small');
  let v = o.def;
  // Type a level, like Live: click the number, or pick the send and start typing. Enter keeps it, Esc backs out.
  const edit = first => {
    if (el._ed) return;
    const inp = h('input', { class: 'sin num', value: first == null ? txt.textContent : first, 'aria-label': `${o.aria || o.label}, enter a level in dB`, inputmode: 'decimal', spellcheck: 'false', autocomplete: 'off' });
    inp._at = performance.now(); el._ed = inp; txt.replaceWith(inp); inp.focus();
    if (first == null) inp.select(); else inp.setSelectionRange(inp.value.length, inp.value.length);
    let done = false;
    const finish = ok => {
      if (done) return; done = true;
      const t = inp.value; el._ed = null; inp.replaceWith(txt);
      if (ok) { const nv = o.parse(t); if (nv == null) toast('Enter a level in dB, like -6, 0 or +3.', 'bad'); else setV(nv, true); }
      if (!document.activeElement || document.activeElement === document.body) el.focus({ preventScroll: true });
    };
    inp._finish = finish;
    inp.addEventListener('keydown', e => { e.stopPropagation(); if (e.key === 'Enter') { e.preventDefault(); finish(true); } else if (e.key === 'Escape') { e.preventDefault(); finish(false); } });
    inp.addEventListener('pointerdown', e => e.stopPropagation());
    inp.addEventListener('blur', () => finish(true));
  };
  const draw = () => { fill.style.width = `${o.toPos(v) * 100}%`; txt.textContent = o.text(v); el.setAttribute('aria-valuetext', o.text(v)); };
  const setV = (nv, emit) => { if (nv === v) return; v = nv; draw(); if (emit) o.onInput(v); };
  const nudge = d => setV(o.fromPos(clamp(o.toPos(v) + d)), true);
  // The mixer repaints every second: leave the bar alone when its level has not moved.
  el.set = nv => { if (!el._drag && nv !== v) { v = nv; draw(); } };
  el.querySelector('.kl').onclick = e => { e.stopPropagation(); o.onLabel && o.onLabel(); };
  el.addEventListener('pointerdown', e => {
    if (e.button !== 0 || !e.isPrimary || el._drag || e.target.closest('.kl')) return;
    e.preventDefault(); el.focus({ preventScroll: true }); el.setPointerCapture(e.pointerId); el._drag = true; el.classList.add('drag');
    const w = Math.max(40, st.getBoundingClientRect().width), onNum = e.target === txt, x0 = e.clientX;
    let x = e.clientX, p = o.toPos(v), moved = false;
    const move = ev => { if (Math.abs(ev.clientX - x0) > 2) moved = true; if (!moved || x === ev.clientX) return; p = clamp(p + (ev.clientX - x) / (ev.shiftKey || ev.ctrlKey ? w * 4 : w)); x = ev.clientX; setV(o.fromPos(p), true); };
    const up = ev => {
      if (ev.type === 'pointerup') move(ev);
      el._drag = false;
      el.classList.remove('drag');
      if (onNum && !moved && o.parse && ev.type === 'pointerup') edit();
    };
    drag(el, move, up);
  });
  el.addEventListener('dblclick', e => {
    if (e.target.closest('.kl')) return;
    const ed = el._ed;
    if (ed) { if (performance.now() - ed._at > 700) return; ed._finish(false); }
    setV(o.def, true);
  });
  el.addEventListener('wheel', e => { e.preventDefault(); nudge(-Math.sign(e.deltaY) * (e.shiftKey ? 0.005 : 0.02)); }, { passive: false });
  el.addEventListener('keydown', e => {
    if (e.target !== el) return;
    const d = { ArrowUp: 1, ArrowRight: 1, ArrowDown: -1, ArrowLeft: -1 }[e.key];
    if (d) { e.preventDefault(); nudge(d * (e.shiftKey ? 0.005 : 0.02)); }
    else if (e.key === 'Home' || e.key === 'Delete') { e.preventDefault(); setV(o.def, true); }
    else if (o.parse) editLevelKey(e, edit);
  });
  draw();
  return el;
}

/* ---- fader */
function fader(onInput) {
  const el = h('div', { class: 'fader', tabindex: 0, role: 'slider', 'aria-label': 'Volume' },
    h('div', { class: 'trk' }, h('div', { class: 'fill' })), h('i', { class: 'zero' }), h('div', { class: 'cap' }));
  const fill = el.querySelector('.fill'), cap = el.querySelector('.cap');
  el.querySelector('.zero').style.top = `calc(var(--ci) + (100% - 2 * var(--ci)) * ${1 - gainToPos(1)})`;
  const ci = () => parseFloat(getComputedStyle(el).getPropertyValue('--ci')) || 8;
  let g = 1;
  const draw = () => {
    const p = gainToPos(g);
    fill.style.height = `calc(var(--ci) + (100% - 2 * var(--ci)) * ${p})`;
    cap.style.top = `calc(var(--ci) + (100% - 2 * var(--ci)) * ${1 - p})`;
    el.setAttribute('aria-valuetext', db(g));
  };
  const setG = (ng, emit) => { if (ng === g) return; const old = g; g = ng; draw(); if (emit) onInput(g, old); };
  el.set = ng => { if (!el._drag && ng !== g) { g = ng; draw(); } };
  el.get = () => g;
  const posAt = y => { const r = el.getBoundingClientRect(), c = ci(); return clamp(1 - (y - r.top - c) / (r.height - 2 * c)); };
  el.addEventListener('pointerdown', e => {
    if (e.button !== 0 || !e.isPrimary || el._drag) return;
    e.preventDefault(); el.focus({ preventScroll: true }); el.setPointerCapture(e.pointerId); el._drag = true; el.classList.add('drag');
    const r = el.getBoundingClientRect(), span = Math.max(1, r.height - 2 * ci());
    let p = e.target === cap ? gainToPos(g) : posAt(e.clientY), y = e.clientY;
    if (e.target !== cap) setG(posToGain(p), true);
    const move = ev => { if (y === ev.clientY) return; p = clamp(p + (y - ev.clientY) / (span * (ev.shiftKey || ev.ctrlKey ? 4 : 1))); y = ev.clientY; setG(posToGain(p), true); };
    const up = ev => { if (ev.type === 'pointerup') move(ev); el._drag = false; el.classList.remove('drag'); };
    drag(el, move, up);
  });
  el.addEventListener('dblclick', () => setG(1, true));
  el.addEventListener('wheel', e => { e.preventDefault(); setG(posToGain(clamp(gainToPos(g) - Math.sign(e.deltaY) * (e.shiftKey || e.ctrlKey ? 0.003 : 0.015))), true); }, { passive: false });
  el.addEventListener('keydown', e => {
    const d = { ArrowUp: 1, ArrowRight: 1, ArrowDown: -1, ArrowLeft: -1 }[e.key];
    if (d) { e.preventDefault(); setG(posToGain(clamp(gainToPos(g) + d * (e.shiftKey ? 0.003 : 0.015))), true); }
    else if (e.key === 'Home') { e.preventDefault(); setG(1, true); }
  });
  draw();
  return el;
}
// Click the number under a fader to type a level, like Ableton.
// A typed level in dB: "-6", "+3", "0 dB", "-inf" or "off". Null when it is not a number.
// A typed number: "1.5" or "1,5". Null when anything else is in it ("6abc", "1.2.3").
function parseNum(t) {
  t = String(t).trim().replace(/\s+/g, '');
  if (t.includes(',') && !t.includes('.')) t = t.replace(',', '.');
  if (!/^[+-]?(\d+\.?\d*|\.\d+)$/.test(t)) return null;
  return Number(t);
}
// A typed level in dB: "-6", "+3", "0 dB", or "-inf" / "off" for silent. Null when it is not one.
function parseDb(t) {
  t = String(t).trim().toLowerCase().replace(/\s*db$/, '');
  if (/^(off|-?inf|-)$/.test(t)) return -Infinity;
  return parseNum(t);
}
// The same as a gain. Above the loudest it stops at the loudest and says so.
function parseLevel(t, maxDb = 20 * Math.log10(LEVEL_MAX)) {
  const db = parseDb(t);
  if (db == null) return null;
  if (db === -Infinity) return 0;
  if (db > maxDb + 0.05) toast(`The loudest is +${Math.round(maxDb)} dB, so it stops there.`, 'info');
  return Math.pow(10, Math.min(db, maxDb) / 20);
}
function typeLevel(btn, strip) {
  const inp = h('input', { class: 'in num', value: btn.textContent, style: 'height:24px;padding:0 6px;font-size:12px;text-align:center' });
  btn.replaceWith(inp); inp.focus(); inp.select();
  let done = false;
  const finish = ok => {
    if (done) return; done = true;
    inp.replaceWith(btn);
    if (!ok) return;
    const g = parseLevel(inp.value);
    if (g == null) return toast('Enter a level in dB, like -6 or 0.', 'bad');
    act(strip, { volume: g });
  };
  inp.addEventListener('keydown', e => { e.stopPropagation(); if (e.key === 'Enter') { e.preventDefault(); finish(true); } else if (e.key === 'Escape') { e.preventDefault(); finish(false); } });
  inp.addEventListener('blur', () => finish(true));
}
