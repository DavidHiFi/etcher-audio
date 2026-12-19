/*
 * Etcher clip editor (GPL-3.0-or-later, part of Etcher).
 *
 * One file, no libraries. The page gives it a box and it fills that box:
 *
 *   ClipEditor.mount(hostElement)   build the editor inside the host
 *   ClipEditor.open(fileName?)      open a recording (newest one when no name)
 *   ClipEditor.show() / hide()      show or hide it; hiding stops playback
 *   ClipEditor.refresh()            re-read the recordings list
 *   ClipEditor.active               true while mounted and shown
 *   ClipEditor.dirty                true while there are unsaved edits
 *   ClipEditor.name                 file name of the open recording
 *
 * The editing is done here on plain Float32Arrays. The app only stores files
 * (GET /app/editor/files, /app/editor/audio, POST save, rename, delete, open,
 * render). Every class and every storage key starts with ce- / etcher.ce.
 */
(() => {
'use strict';
if (window.ClipEditor) return;

/* ============================================================ small helpers */
const clamp = (v, a, b) => (v < a ? a : v > b ? b : v);
function h(tag, attrs, ...kids) {
  const e = document.createElement(tag);
  if (attrs) for (const [k, v] of Object.entries(attrs)) {
    if (v == null || v === false) continue;
    if (k === 'class') e.className = v;
    else if (k === 'text') e.textContent = v;
    else if (k === 'html') e.innerHTML = v;
    else if (k.startsWith('on')) e.addEventListener(k.slice(2), v);
    else e.setAttribute(k, v === true ? '' : v);
  }
  for (const c of kids.flat()) if (c != null && c !== false) e.append(c.nodeType ? c : document.createTextNode(c));
  return e;
}
const store = {
  get(k, d) { try { const v = localStorage.getItem('etcher.ce.' + k); return v == null ? d : v; } catch (e) { return d; } },
  set(k, v) { try { localStorage.setItem('etcher.ce.' + k, v); } catch (e) {} },
};

/* ------------------------------------------------------------------ icons */
const IC = {
  play: '<path d="M8 5.5v13l11-6.5z" fill="currentColor" stroke="none"/>',
  pause: '<rect x="6.5" y="5" width="3.8" height="14" rx="1" fill="currentColor" stroke="none"/><rect x="13.7" y="5" width="3.8" height="14" rx="1" fill="currentColor" stroke="none"/>',
  stop: '<rect x="6" y="6" width="12" height="12" rx="2" fill="currentColor" stroke="none"/>',
  loop: '<path d="M17 2l4 4-4 4"/><path d="M3 11V9a3 3 0 0 1 3-3h15"/><path d="M7 22l-4-4 4-4"/><path d="M21 13v2a3 3 0 0 1-3 3H3"/>',
  follow: '<path d="M3 12h11"/><path d="M10 7l5 5-5 5"/><path d="M20 5v14"/>',
  undo: '<path d="M9 14L4 9l5-5"/><path d="M4 9h10a6 6 0 0 1 0 12h-3"/>',
  redo: '<path d="M15 14l5-5-5-5"/><path d="M20 9H10a6 6 0 0 0 0 12h3"/>',
  cut: '<circle cx="6" cy="6" r="3"/><circle cx="6" cy="18" r="3"/><path d="M20 4L8.1 15.9M14.5 14.5L20 20M8.1 8.1L12 12"/>',
  copy: '<rect x="9" y="9" width="12" height="12" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/>',
  paste: '<rect x="8" y="2" width="8" height="4" rx="1"/><path d="M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2"/>',
  del: '<path d="M21 5H9l-6 7 6 7h12z"/><path d="M13 9l4 6M17 9l-4 6"/>',
  trash: '<path d="M3 6h18"/><path d="M8 6V4h8v2"/><path d="M19 6l-1 14H6L5 6"/><path d="M10 11v6M14 11v6"/>',
  trim: '<path d="M6 2v14a2 2 0 0 0 2 2h14"/><path d="M2 6h14a2 2 0 0 1 2 2v14"/>',
  silence: '<path d="M11 5L6 9H2v6h4l5 4z"/><path d="M22 9l-6 6M16 9l6 6"/>',
  fadein: '<path d="M3 20L21 4v16z"/>',
  fadeout: '<path d="M3 4l18 16H3z"/>',
  gain: '<path d="M11 5L6 9H2v6h4l5 4z"/><path d="M15.5 8.5a5 5 0 0 1 0 7"/><path d="M19 5a10 10 0 0 1 0 14"/>',
  norm: '<path d="M4 4h16"/><path d="M12 20V9"/><path d="M8 13l4-4 4 4"/>',
  reverse: '<path d="M4 7h13l-3-3"/><path d="M20 17H7l3 3"/>',
  fx: '<path d="M4 7h9M17 7h3M4 17h3M11 17h9"/><circle cx="15" cy="7" r="2"/><circle cx="9" cy="17" r="2"/>',
  zin: '<circle cx="11" cy="11" r="7"/><path d="M21 21l-4.5-4.5M11 8v6M8 11h6"/>',
  zout: '<circle cx="11" cy="11" r="7"/><path d="M21 21l-4.5-4.5M8 11h6"/>',
  zsel: '<path d="M3 8V3h5M16 3h5v5M21 16v5h-5M8 21H3v-5"/><rect x="8" y="8" width="8" height="8" rx="1"/>',
  zprev: '<path d="M9 14L4 9l5-5"/><path d="M4 9h9a7 7 0 0 1 7 7v3"/>',
  fit: '<path d="M3 12h18"/><path d="M7 8l-4 4 4 4"/><path d="M17 8l4 4-4 4"/>',
  lanes: '<rect x="3" y="4" width="18" height="7" rx="1.5"/><rect x="3" y="13" width="18" height="7" rx="1.5"/>',
  save: '<path d="M5 3h11l4 4v13a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1z"/><path d="M8 3v5h7V3"/><path d="M8 21v-7h8v7"/>',
  imp: '<path d="M12 3v12"/><path d="M7 10l5 5 5-5"/><path d="M4 19h16"/>',
  folder: '<path d="M3 6a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/>',
  pen: '<path d="M4 20h4L19 9l-4-4L4 16z"/>',
  more: '<circle cx="5" cy="12" r="1.6" fill="currentColor" stroke="none"/><circle cx="12" cy="12" r="1.6" fill="currentColor" stroke="none"/><circle cx="19" cy="12" r="1.6" fill="currentColor" stroke="none"/>',
  chev: '<path d="M6 9l6 6 6-6"/>',
  wave: '<path d="M2 12h2M6 8v8M10 4v16M14 7v10M18 9v6M22 12h-1"/>',
  check: '<path d="M5 12l5 5 9-10"/>',
  warn: '<path d="M12 3L2 20h20z"/><path d="M12 10v4M12 17.5v.01"/>',
  info: '<circle cx="12" cy="12" r="9"/><path d="M12 11v5M12 8v.01"/>',
  all: '<rect x="4" y="4" width="16" height="16" rx="2" stroke-dasharray="3 3"/>',
  motion: '<path d="M4 12h6M14 12h6"/><path d="M10 7l5 5-5 5" />',
};
const ico = (n, cls = '') => h('span', { class: 'ce-i ' + cls, html: `<svg viewBox="0 0 24 24" aria-hidden="true">${IC[n] || ''}</svg>` });

/* --------------------------------------------------------------- formatting */
function fmtT(smp, rate, dec = 3) {
  let ms = Math.round((Math.max(0, smp) / rate) * 1000);
  if (dec < 3) { const u = Math.pow(10, 3 - dec); ms = Math.round(ms / u) * u; }
  const hr = Math.floor(ms / 3600000), m = Math.floor((ms % 3600000) / 60000), s = Math.floor((ms % 60000) / 1000), f = ms % 1000;
  const fs = dec ? '.' + String(f).padStart(3, '0').slice(0, dec) : '';
  return (hr ? hr + ':' + String(m).padStart(2, '0') : String(m)) + ':' + String(s).padStart(2, '0') + fs;
}
function fmtLen(smp, rate) {
  const s = smp / rate;
  return s < 60 ? s.toFixed(3) + ' s' : fmtT(smp, rate);
}
const sizeFmt = b => (b > 1048576 ? (b / 1048576).toFixed(1) + ' MB' : Math.max(1, Math.round(b / 1024)) + ' KB');
const chanName = n => (n === 1 ? 'Mono' : n === 2 ? 'Stereo' : n + ' channels');
/* The editor holds a whole take in memory (and doubles it for playback), so open/import stop at the same
   256 MB as clip uploads, and at the clips' half-hour length, with a message instead of a hang (10-H3). */
const EDITOR_MAX_BYTES = 256 * 1024 * 1024, EDITOR_MAX_SECS = 30 * 60;
const bigMsg = name => `${name} is too big for the editor (256 MB limit).`;
const longMsg = name => `${name} is longer than half an hour — too long for the editor.`;
const dbOf = x => { if (x <= 1e-9) return '-inf'; const s = (20 * Math.log10(x)).toFixed(1); return s === '-0.0' ? '0.0' : s; };

/* ===================================================================== WAV */
function readWav(buf) {
  const v = new DataView(buf);
  const tag = o => String.fromCharCode(v.getUint8(o), v.getUint8(o + 1), v.getUint8(o + 2), v.getUint8(o + 3));
  if (buf.byteLength < 12 || (tag(0) !== 'RIFF' && tag(0) !== 'RF64') || tag(8) !== 'WAVE') throw new Error('this is not a WAV file');
  let o = 12, fmt = null, data = null, ds64 = null;
  while (o + 8 <= buf.byteLength) {
    const id = tag(o), len = v.getUint32(o + 4, true), body = o + 8;
    if (id === 'fmt ') {
      let code = v.getUint16(body, true);
      const ch = v.getUint16(body + 2, true), rate = v.getUint32(body + 4, true), bits = v.getUint16(body + 14, true);
      if (code === 0xFFFE && len >= 26) code = v.getUint16(body + 24, true);
      fmt = { code, ch, rate, bits };
    } else if (id === 'ds64' && len >= 16 && body + 16 <= buf.byteLength) ds64 = v.getUint32(body + 8, true) + v.getUint32(body + 12, true) * 4294967296;
    else if (id === 'data') data = [body, Math.min(len === 0xFFFFFFFF && ds64 != null ? ds64 : len, buf.byteLength - body)];
    o = body + len + (len & 1);
  }
  if (!fmt || !data) throw new Error('the file has no sound in it');
  const { code, ch, rate, bits } = fmt, bps = bits / 8;
  if (!ch || !rate) throw new Error('the file header is damaged');
  if (!((code === 1 && [8, 16, 24, 32].includes(bits)) || (code === 3 && [32, 64].includes(bits)))) throw new Error(`this kind of WAV (${bits}-bit) isn't supported`);
  const n = Math.floor(data[1] / (bps * ch)), off = data[0];
  const out = Array.from({ length: ch }, () => new Float32Array(n));
  if (code === 1 && bits === 16 && off % 2 === 0) {
    const s = new Int16Array(buf, off, n * ch);
    for (let c = 0; c < ch; c++) { const d = out[c]; for (let i = 0, j = c; i < n; i++, j += ch) d[i] = s[j] / 32768; }
  } else if (code === 3 && bits === 32 && off % 4 === 0) {
    const s = new Float32Array(buf, off, n * ch);
    for (let c = 0; c < ch; c++) { const d = out[c]; for (let i = 0, j = c; i < n; i++, j += ch) d[i] = s[j]; }
  } else if (code === 1 && bits === 24) {
    const u = new Uint8Array(buf, off, n * ch * 3);
    for (let c = 0; c < ch; c++) {
      const d = out[c];
      for (let i = 0, p = c * 3; i < n; i++, p += ch * 3) { const x = (u[p] | (u[p + 1] << 8) | (u[p + 2] << 16)) << 8 >> 8; d[i] = x / 8388608; }
    }
  } else {
    let p = off;
    for (let i = 0; i < n; i++) for (let c = 0; c < ch; c++, p += bps) {
      let x;
      if (code === 3) x = bits === 32 ? v.getFloat32(p, true) : v.getFloat64(p, true);
      else if (bits === 16) x = v.getInt16(p, true) / 32768;
      else if (bits === 32) x = v.getInt32(p, true) / 2147483648;
      else x = (v.getUint8(p) - 128) / 128;
      out[c][i] = x;
    }
  }
  return { rate, ch: out, bits: code === 3 ? 32 : bits, float: code === 3 };
}
function writeWav(a, from = 0, to = a.ch[0].length, asFloat = a.float) {
  const ch = a.ch.length, bits = asFloat ? 32 : a.bits, bps = bits / 8, n = Math.max(0, to - from);
  const buf = new ArrayBuffer(44 + n * ch * bps), v = new DataView(buf);
  const str = (o, s) => { for (let i = 0; i < 4; i++) v.setUint8(o + i, s.charCodeAt(i)); };
  str(0, 'RIFF'); v.setUint32(4, 36 + n * ch * bps, true); str(8, 'WAVE'); str(12, 'fmt '); v.setUint32(16, 16, true);
  v.setUint16(20, asFloat ? 3 : 1, true); v.setUint16(22, ch, true); v.setUint32(24, a.rate, true);
  v.setUint32(28, a.rate * ch * bps, true); v.setUint16(32, ch * bps, true); v.setUint16(34, bits, true);
  str(36, 'data'); v.setUint32(40, n * ch * bps, true);
  if (asFloat) {
    const f = new Float32Array(buf, 44, n * ch);
    for (let c = 0; c < ch; c++) { const d = a.ch[c]; for (let i = 0, j = c; i < n; i++, j += ch) f[j] = d[from + i]; }
  } else if (bits === 16) {
    const s = new Int16Array(buf, 44, n * ch);
    for (let c = 0; c < ch; c++) {
      const d = a.ch[c];
      for (let i = 0, j = c; i < n; i++, j += ch) { const y = d[from + i]; const z = y > 1 ? 1 : y < -1 ? -1 : y; s[j] = Math.round(z < 0 ? z * 32768 : z * 32767); }
    }
  } else {
    let p = 44;
    for (let i = from; i < to; i++) for (let c = 0; c < ch; c++, p += bps) {
      const y = Math.max(-1, Math.min(1, a.ch[c][i]));
      if (bits === 24) { const q = Math.round(y < 0 ? y * 8388608 : y * 8388607); v.setUint8(p, q & 255); v.setUint8(p + 1, (q >> 8) & 255); v.setUint8(p + 2, (q >> 16) & 255); }
      else if (bits === 32) v.setInt32(p, Math.round(y < 0 ? y * 2147483648 : y * 2147483647), true);
      else v.setUint8(p, Math.round(y * 127 + 128));
    }
  }
  return buf;
}

/* ================================================================== styles */
const CSS = `
.ce-root,.ce-pop,.ce-scrim,.ce-tip,.ce-toast,.ce-dbody{
--c-base:var(--base,#1e1e2e);--c-mantle:var(--mantle,#181825);--c-crust:var(--crust,#11111b);
--c-s0:var(--s0,#313244);--c-s1:var(--s1,#45475a);--c-s2:var(--s2,#585b70);
--c-o0:var(--o0,#6c7086);--c-o1:var(--o1,#7f849c);--c-o2:var(--o2,#9399b2);
--c-text:var(--text,#cdd6f4);--c-st1:var(--st1,#bac2de);--c-st0:var(--st0,#a6adc8);
--c-ac:var(--ac,#89b4fa);--c-ac2:var(--ac2,#cba6f7);
--c-red:var(--red,#f38ba8);--c-yellow:var(--yellow,#f9e2af);--c-green:var(--green,#a6e3a1);
--c-font:var(--font,"FiraCode Nerd Font","Fira Code","Cascadia Code",ui-monospace,monospace);
--c-edge:var(--edge,#45475a);--c-edge-width:var(--edge-width,2px);
--c-edge2:var(--edge-soft,color-mix(in srgb,var(--c-s1) 55%,transparent));
--c-well:var(--well,var(--c-mantle));
--c-button:var(--button-fill,var(--c-base));
--c-panel:var(--panel,var(--c-base));
--c-r:var(--r-box,8px);--c-rp:var(--r-pop,10px);
--c-t:var(--t,160ms);--c-ease:var(--ease,cubic-bezier(.2,.8,.2,1));
--c-grad:linear-gradient(135deg,var(--c-ac),var(--c-ac2));
font:12.5px/1.35 var(--c-font);color:var(--c-text);box-sizing:border-box;
}
.ce-root *,.ce-pop *,.ce-scrim *,.ce-tip *,.ce-toast *,.ce-dbody *{box-sizing:border-box}
.ce-nomotion{--c-t:0ms}
@media (prefers-reduced-motion:reduce){.ce-root,.ce-pop,.ce-scrim,.ce-tip,.ce-toast{--c-t:0ms}}
html[data-rm="1"] .ce-root,html[data-rm="1"] .ce-pop,html[data-rm="1"] .ce-scrim,html[data-rm="1"] .ce-tip,html[data-rm="1"] .ce-toast{--c-t:0ms}
.ce-root{position:relative;display:flex;flex-direction:column;width:100%;height:100%;min-width:0;min-height:0;overflow:hidden;outline:none;-webkit-user-select:none;user-select:none}
.ce-root[hidden]{display:none}
.ce-i{display:inline-grid;place-items:center;width:18px;height:18px;flex:none}
.ce-i svg{width:18px;height:18px;fill:none;stroke:currentColor;stroke-width:1.8;stroke-linecap:round;stroke-linejoin:round}

/* buttons */
.ce-b{position:relative;display:inline-flex;align-items:center;justify-content:center;gap:6px;height:30px;min-width:30px;padding:0 5px;margin:0;border:var(--c-edge-width) solid var(--c-edge);border-radius:var(--c-r);background:var(--c-button) padding-box;color:var(--c-st1);font:inherit;white-space:nowrap;flex:none;cursor:pointer;appearance:none}
.ce-b:is(:hover,:focus-visible,:active,.on):not([aria-disabled=true]){
  outline:none;border-color:transparent;
  background:linear-gradient(var(--c-button),var(--c-button)) padding-box,var(--c-grad) border-box;
}
.ce-b:is(:hover,.on){color:var(--c-text)}
.ce-b[aria-disabled=true]{cursor:not-allowed;color:var(--c-o1)}
.ce-b.tb{padding:0 10px}
.ce-b.pri{color:var(--c-ac);padding:0 14px;font-weight:600}
.ce-b.bad{color:var(--c-red)}
.ce-b .ce-lb{overflow:hidden;text-overflow:ellipsis;min-width:0}

/* toolbar */
.ce-bar{display:flex;align-items:center;flex-wrap:nowrap;overflow:hidden;gap:4px 8px;padding:6px 10px;flex:none;min-width:0;border-bottom:1px solid var(--c-edge2)}
.ce-grp{display:flex;align-items:center;gap:4px;flex:none}
.ce-sep{width:1px;height:20px;background:var(--c-edge2);margin:0 2px;flex:none}
.ce-sp{flex:1 1 4px;min-width:0}
.ce-clip{width:220px;min-width:120px;justify-content:flex-start;padding:0 8px}
.ce-clip .ce-lb{flex:1;text-align:left}
.ce-dot{width:8px;height:8px;border-radius:50%;background:var(--c-yellow);flex:none}
.ce-root[data-size=small] .ce-clip{width:204px}
/* narrow toolbars: the recording button takes whatever room the bar has spare, up to its full width */
.ce-root[data-size=tiny] .ce-grp:first-child,.ce-root[data-size=micro] .ce-grp:first-child{flex:0 1 auto;min-width:0}
.ce-root[data-size=tiny] .ce-clip,.ce-root[data-size=micro] .ce-clip{width:auto;max-width:220px;min-width:120px;flex:0 1 auto}
.ce-root[data-size=micro] .ce-bar{column-gap:6px;flex-wrap:wrap;row-gap:6px}
.ce-root[data-size=micro] .ce-grp{flex-wrap:wrap;row-gap:6px;max-width:100%}
.ce-root[data-size=micro] .ce-clip{min-width:128px}
.ce-root[data-size=tiny] .ce-b.tb:not(.ce-clip) .ce-lb,.ce-root[data-size=micro] .ce-b.tb:not(.ce-clip) .ce-lb{display:none}
.ce-root[data-size=tiny] .ce-b.tb:not(.ce-clip),.ce-root[data-size=micro] .ce-b.tb:not(.ce-clip){padding:0 8px;gap:4px}

/* stage */
.ce-stage{position:relative;flex:1 1 0;min-height:0;display:flex;flex-direction:column;gap:8px;padding:8px 10px 0}
.ce-card{position:relative;display:flex;flex-direction:column;border:var(--c-edge-width) solid var(--c-edge);border-radius:var(--c-r);min-width:0;background:var(--c-panel) padding-box;transition:opacity var(--c-t) var(--c-ease)}
.ce-card:is(:hover,:focus-within,:active):not(.ce-off){border-color:transparent;background:linear-gradient(var(--c-panel),var(--c-panel)) padding-box,var(--c-grad) border-box}
.ce-main{flex:1 1 0;min-height:56px}
.ce-card-in{position:relative;flex:1 1 0;min-height:0;display:flex;flex-direction:column;overflow:hidden;border-radius:calc(var(--c-r) - 3px);background:color-mix(in srgb,var(--c-crust) 45%,transparent)}
.ce-rw{position:relative;height:26px;flex:none;background:color-mix(in srgb,var(--c-s0) 38%,transparent);border-bottom:1px solid var(--c-edge2)}
.ce-ww{position:relative;flex:1 1 0;min-height:0}
.ce-cv{position:absolute;left:0;top:0;width:100%;height:100%;display:block}
.ce-ov{height:38px;flex:none}
.ce-ov .ce-card-in{background:color-mix(in srgb,var(--c-crust) 55%,transparent)}
.ce-off{opacity:.45;pointer-events:none}

/* status */
.ce-st{display:flex;align-items:center;gap:4px 16px;padding:7px 12px 9px;min-height:34px;flex:none;overflow:hidden;color:var(--c-st0);font-variant-numeric:tabular-nums}
.ce-f{display:inline-flex;align-items:baseline;gap:6px;white-space:nowrap;flex:none}
.ce-f small{color:var(--c-st1);font-size:11.5px}
.ce-f b{color:var(--c-text);font-weight:600}
.ce-f[hidden]{display:none}
.ce-st .ce-sp{flex:1 1 0}
.ce-chip{display:inline-flex;align-items:center;gap:6px;height:24px;padding:0 9px;border-radius:999px;border:var(--c-edge-width) solid var(--c-edge);background:var(--c-button);color:var(--c-st1);font-size:11.5px;white-space:nowrap;flex:none}
.ce-chip.warn{color:var(--c-yellow)}
.ce-chip.ac{color:var(--c-ac)}
.ce-chip[hidden]{display:none}
.ce-root[data-size=small] .ce-opt,.ce-root[data-size=tiny] .ce-opt,.ce-root[data-size=micro] .ce-opt{display:none}
.ce-root[data-size=tiny] .ce-opt2,.ce-root[data-size=micro] .ce-opt2{display:none}
.ce-root[data-h=short] .ce-st{padding:3px 12px 5px;min-height:26px}
.ce-root[data-h=short] .ce-ov{height:30px}
.ce-root[data-h=short] .ce-stage{gap:6px;padding-top:6px}

/* empty, loading, error */
.ce-state{position:absolute;inset:0;z-index:3;display:grid;place-content:center;justify-items:center;gap:8px;padding:18px;text-align:center;background:color-mix(in srgb,var(--c-mantle) 94%,transparent);overflow:hidden}
.ce-state[hidden]{display:none}
.ce-state .ce-big{width:44px;height:44px;border-radius:14px;display:grid;place-items:center;background:color-mix(in srgb,var(--c-ac) 14%,transparent);color:var(--c-ac)}
.ce-state .ce-big.bad{background:color-mix(in srgb,var(--c-red) 14%,transparent);color:var(--c-red)}
.ce-state .ce-big .ce-i,.ce-state .ce-big svg{width:24px;height:24px}
.ce-state b{font-size:14px}
.ce-state p{margin:0;max-width:440px;color:var(--c-st0)}
.ce-state .ce-acts{display:flex;gap:8px;flex-wrap:wrap;justify-content:center;margin-top:6px}
.ce-root[data-h=short] .ce-state{gap:4px;padding:8px}
.ce-root[data-h=short] .ce-state .ce-big{display:none}
.ce-root[data-h=short] .ce-state p{display:-webkit-box;-webkit-line-clamp:2;-webkit-box-orient:vertical;overflow:hidden}
.ce-spin{width:26px;height:26px;border-radius:50%;border:3px solid color-mix(in srgb,var(--c-ac) 25%,transparent);border-top-color:var(--c-ac);animation:ce-spin .9s linear infinite}
@keyframes ce-spin{to{transform:rotate(360deg)}}
@media (prefers-reduced-motion:reduce){.ce-spin{animation:none}}
html[data-rm="1"] .ce-spin{animation:none}
.ce-spin.sm{width:14px;height:14px;border-width:var(--c-edge-width)}
.ce-drop{position:absolute;inset:6px;z-index:6;display:grid;place-items:center;border:var(--c-edge-width) dashed var(--c-ac);border-radius:var(--c-rp);background:color-mix(in srgb,var(--c-ac) 12%,color-mix(in srgb,var(--c-mantle) 85%,transparent));color:var(--c-text);font-weight:600;pointer-events:none;opacity:0;transition:opacity var(--c-t) var(--c-ease)}
.ce-drop.in{opacity:1}
.ce-drop[hidden]{display:none}

/* motion for every pop-up: fade and a short slide */
.ce-anim{opacity:0;transform:translateY(8px);transition:opacity var(--c-t) ease-out,transform var(--c-t) ease-out}
.ce-anim.in{opacity:1;transform:none}
.ce-anim.out{opacity:0;transform:translateY(8px);transition-duration:calc(var(--c-t) * .75);transition-timing-function:ease-in}

/* In Etcher, menus and dialogs open in the app's own glass window.
   What stays in the page (tooltips, and everything in a plain browser) is solid, never see-through. */
.ce-glass{background:var(--c-mantle);border:var(--c-edge-width) solid var(--c-edge);border-radius:var(--c-rp);box-shadow:0 12px 36px color-mix(in srgb,var(--c-crust) 45%,transparent)}
.ce-pop{position:fixed;z-index:2147483001;min-width:200px;max-width:min(380px,calc(100vw - 16px));padding:5px;overflow:auto;outline:none;-webkit-user-select:none;user-select:none}
.ce-mi{position:relative;display:flex;align-items:center;gap:10px;width:100%;min-height:32px;padding:0 10px;margin:0;border:var(--c-edge-width) solid var(--c-edge);border-radius:calc(var(--c-r) - 2px);background:var(--c-button);color:var(--c-text);font:inherit;text-align:left;white-space:nowrap;cursor:pointer}
.ce-mi:is(:hover,:focus-visible,:active,.on,.cur):not([aria-disabled=true]){
  outline:none;border-color:transparent;
  background:linear-gradient(var(--c-button),var(--c-button)) padding-box,var(--c-grad) border-box;
}
.ce-mi[aria-disabled=true]{cursor:not-allowed;color:var(--c-o1)}
.ce-mi .ce-i{color:var(--c-st1)}
.ce-mi .ce-lb{flex:1;min-width:0;overflow:hidden;text-overflow:ellipsis}
.ce-mi .ce-k{margin-left:auto;padding-left:16px;color:var(--c-o1);font-size:11.5px}
.ce-mi.on .ce-i{color:var(--c-ac)}
.ce-mi.bad,.ce-mi.bad .ce-i{color:var(--c-red)}
.ce-mh{padding:8px 10px 4px;color:var(--c-o1);font-size:11px}
.ce-ms{height:1px;background:var(--c-edge2);margin:5px 6px}
.ce-fi{display:grid;gap:1px;height:auto;padding:6px 10px;align-items:start}
.ce-fi b{font-weight:550;overflow:hidden;text-overflow:ellipsis}
.ce-fi small{color:var(--c-st0);font-size:11.5px}
.ce-fl{max-height:min(340px,50vh);overflow:auto;display:grid;gap:1px}
.ce-pop .ce-in{margin:2px 4px 6px;width:calc(100% - 8px)}
.ce-none{padding:12px 10px;color:var(--c-st0);max-width:300px;white-space:normal}
.ce-tip{position:fixed;z-index:2147483002;max-width:280px;padding:6px 9px;pointer-events:none;display:block}
.ce-tip .ce-tt{font-weight:600}
.ce-tip .ce-td{color:var(--c-st0);margin-top:3px;font-size:11.5px}
.ce-kc{display:inline-block;margin-left:8px;padding:0 5px;border:var(--c-edge-width) solid var(--c-edge);border-radius:5px;background:var(--c-well);color:var(--c-st1);font-size:11px}

/* dialogs and inputs */
.ce-scrim{position:fixed;inset:0;z-index:2147483000;display:grid;place-items:center;background:color-mix(in srgb,var(--c-crust) 50%,transparent);transform:none;transition:opacity var(--c-t) ease-out}
.ce-scrim.out{transform:none}
.ce-dlg{width:min(420px,calc(100vw - 32px));padding:16px;display:grid;gap:12px;transform:translateY(8px);transition:transform var(--c-t) ease-out}
.ce-scrim.in .ce-dlg{transform:none}
.ce-scrim.out .ce-dlg{transform:translateY(8px);transition-duration:calc(var(--c-t) * .75);transition-timing-function:ease-in}
.ce-dt{font-size:14px;font-weight:600}
.ce-dlg p{margin:0;color:var(--c-st0)}
.ce-dlg .ce-row,.ce-dbody .ce-row{display:flex;align-items:center;gap:10px}
.ce-dbody{display:grid;gap:10px;min-width:0}
.ce-dbody p{margin:0;color:var(--c-st0)}
.ce-dlg .ce-btns{display:flex;justify-content:flex-end;gap:8px;flex-wrap:wrap;margin-top:4px}
.ce-in{height:32px;width:100%;min-width:0;padding:0 10px;border:var(--c-edge-width) solid var(--c-edge);border-radius:var(--c-r);background:var(--c-well);color:var(--c-text);font:inherit;outline:none;-webkit-user-select:text;user-select:text}
.ce-in:is(:hover,:focus,:active){border-color:transparent;background:linear-gradient(var(--c-well),var(--c-well)) padding-box,var(--c-grad) border-box}
.ce-in.num{width:110px}
.ce-hint{color:var(--c-st0);font-size:11.5px;min-height:1.35em}
.ce-hint.warn{color:var(--c-yellow)}
.ce-qk{display:flex;gap:4px;flex-wrap:wrap}
.ce-toast{position:fixed;z-index:2147483003;left:50%;bottom:20px;margin-left:0;display:flex;align-items:center;gap:10px;padding:10px 14px;max-width:min(520px,calc(100vw - 32px));translate:-50% 0}
.ce-toast.bad .ce-i{color:var(--c-red)}
.ce-toast.ok .ce-i{color:var(--c-green)}
.ce-toast .ce-i{color:var(--c-ac)}
`;
// The app's pop-up window draws the editor's dialogs too, so it needs these styles without the editor in it.
if (/[?&]popup=1\b/.test(location.search) && !document.getElementById('ce-style')) {
  const st = document.createElement('style'); st.id = 'ce-style'; st.textContent = CSS; document.head.append(st);
}

/* ================================================================== state */
const S = {
  host: null, root: null, mounted: false, shown: false, size: '', motion: store.get('motion', '1') !== '0',
  files: null, dir: '', listErr: null, listAt: 0, chains: [],
  name: null, a: null, mip: null, mipId: 0, abuf: null,
  loading: null, error: null, busy: '', openTok: 0, wantName: null, autoOpened: false,
  sel: null, cur: 0, start: 0, spp: 1, vz: 1, lanes: true, follow: store.get('follow', '1') !== '0', loop: false,
  zoomStack: [], kb: null, hoverX: null, drag: null,
  undo: [], redo: [], clip: null, dirty: false,
  ctx: null, src: null, from: 0, t0: 0, lp: [0, 0], raf: 0,
  btns: [], dirtyBits: 0,
};
const len = () => (S.a ? S.a.ch[0].length : 0);
const has = () => !!S.a && !S.busy;
const hasSel = () => !!S.a && !!S.sel && !S.busy;
const waveW = () => (S.over ? S.over.clientWidth : 0);
const nm = () => (S.motion ? '' : ' ce-nomotion');

/* ---------------------------------------------------- page glue (api, toast) */
async function apiCall(path, body) {
  if (typeof window.api === 'function') return window.api(path, body);
  const opt = body === undefined ? { headers: { 'X-Etcher': '1' } } : { method: 'POST', headers: { 'X-Etcher': '1', 'Content-Type': 'application/json' }, body: JSON.stringify(body) };
  const r = await fetch(path, opt);
  const j = await r.json().catch(() => ({}));
  if (!r.ok) throw new Error(j.error || `${r.status} ${r.statusText}`);
  return j;
}
const EH = { 'X-Etcher': '1' };
async function errOf(r) {
  const j = await r.json().catch(() => ({}));
  return j.error || `${r.status} ${r.statusText || ''}`.trim();
}
function say(msg, kind = 'info') {
  if (typeof window.toast === 'function') { try { window.toast(msg, kind); return; } catch (e) {} }
  const t = h('div', { class: `ce-toast ce-glass ce-anim ${kind}${nm()}`, role: 'status' }, ico(kind === 'bad' ? 'warn' : kind === 'ok' ? 'check' : 'info'), h('span', { text: msg }));
  document.body.append(t);
  void t.offsetWidth; t.classList.add('in');
  setTimeout(() => animateOut(t), kind === 'bad' ? 6000 : 3500);
}

/* ------------------------------------------------------------ motion helper */
function motionMs() {
  if (!S.motion || !S.root) return 0;
  const v = getComputedStyle(S.root).getPropertyValue('--c-t').trim();
  const n = parseFloat(v);
  return Number.isFinite(n) ? (v.endsWith('ms') ? n : v.endsWith('s') ? n * 1000 : n) : 160;
}
function animateIn(el) { void el.offsetWidth; el.classList.add('in'); }
function animateOut(el, instant) {
  const ms = instant ? 0 : motionMs();
  if (!ms) { el.remove(); return; }
  el.classList.remove('in'); el.classList.add('out');
  setTimeout(() => el.remove(), ms * 0.75 + 40);
}

/* ------------------------------------------------------------- pop-up layer */
let POP = null;
function place(pop, anchor, { align = 'left', gap = 6 } = {}) {
  const r = anchor.getBoundingClientRect(), vw = innerWidth, vh = innerHeight;
  pop.style.maxHeight = Math.max(160, vh - 24) + 'px';
  const pw = pop.offsetWidth, ph = pop.offsetHeight;
  let x = align === 'right' ? r.right - pw : r.left;
  x = clamp(x, 8, Math.max(8, vw - pw - 8));
  let y = r.bottom + gap;
  if (y + ph > vh - 8) y = r.top - gap - ph > 8 ? r.top - gap - ph : Math.max(8, vh - ph - 8);
  pop.style.left = x + 'px'; pop.style.top = y + 'px';
}
// Inside Etcher the page hands over its glass pop-up window; in a plain browser this is null.
const NB = () => (window.etcherNativePop && typeof window.etcherNativePop.menu === 'function' ? window.etcherNativePop : null);
let NPOP = null;
// A press on the button that opened a menu closes it; the click that follows must not open it again.
function shutFor(el) {
  if (POP && POP.anchor === el) return true;
  const nb = NB();
  return !!(nb && nb.justClosed(el));
}
function nativeShown(anchor, p) {
  const n = { p, anchor };
  NPOP = n;
  if (anchor) anchor.setAttribute('aria-expanded', 'true');
  return n;
}
function nativeGone(n) {
  if (NPOP === n) NPOP = null;
  if (n && n.anchor) n.anchor.setAttribute('aria-expanded', 'false');
}
function closePop(instant) {
  if (NPOP) { const n = NPOP; NPOP = null; const nb = NB(); if (nb) nb.hide(n.p, !instant); nativeGone(n); }
  if (!POP) return;
  const p = POP; POP = null;
  document.removeEventListener('pointerdown', p.od, true);
  window.removeEventListener('blur', p.cl);
  window.removeEventListener('resize', p.cl);
  animateOut(p.el, instant);
  if (p.anchor) p.anchor.setAttribute('aria-expanded', 'false');
}
function navKeys(pop, close) {
  pop.addEventListener('keydown', e => {
    const items = [...pop.querySelectorAll('.ce-mi:not([aria-disabled=true])')];
    const i = items.indexOf(document.activeElement);
    if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); close(); S.root && S.root.focus({ preventScroll: true }); }
    else if (e.key === 'ArrowDown') { e.preventDefault(); (items[i + 1] || items[0])?.focus(); }
    else if (e.key === 'ArrowUp') { e.preventDefault(); (items[i - 1] || items[items.length - 1])?.focus(); }
    else if (e.key === 'Home') { e.preventDefault(); items[0]?.focus(); }
    else if (e.key === 'End') { e.preventDefault(); items[items.length - 1]?.focus(); }
    else if (e.key === 'Tab') { e.preventDefault(); close(); S.root && S.root.focus({ preventScroll: true }); }
  });
}
function openPop(anchor, content, opts = {}) {
  closePop(true); hideTip();
  const el = h('div', { class: 'ce-pop ce-glass ce-anim' + nm(), tabindex: '-1', role: 'menu' }, content);
  document.body.append(el);
  place(el, anchor, opts);
  const cl = () => closePop();
  const od = e => { if (!el.contains(e.target) && !(anchor && anchor.contains(e.target))) closePop(); };
  POP = { el, anchor, od, cl };
  document.addEventListener('pointerdown', od, true);
  window.addEventListener('blur', cl); window.addEventListener('resize', cl);
  navKeys(el, cl);
  if (anchor) anchor.setAttribute('aria-expanded', 'true');
  animateIn(el);
  el.focus({ preventScroll: true });
  return POP;
}
// A menu is a list of { label, ic, key, on, en, bad, run } plus { sep } and { head }.
function menuEl(items) {
  const box = h('div', { class: 'ce-mlist' });
  for (const it of items) {
    if (it.sep) { box.append(h('div', { class: 'ce-ms' })); continue; }
    if (it.head) { box.append(h('div', { class: 'ce-mh', text: it.head })); continue; }
    const dis = it.en && !it.en();
    const b = h('button', { type: 'button', class: 'ce-mi' + (it.on ? ' on' : '') + (it.bad ? ' bad' : ''), role: 'menuitem', 'aria-disabled': dis ? 'true' : null },
      ico(it.on ? 'check' : it.ic || 'wave'), h('span', { class: 'ce-lb', text: it.label }), it.key ? h('span', { class: 'ce-k', text: it.key }) : null);
    b.onclick = () => { if (dis) return; closePop(); S.root.focus({ preventScroll: true }); it.run(); };
    box.append(b);
  }
  return box;
}
function openMenu(anchor, items, opts = {}) {
  const nb = NB();
  if (!nb || !anchor) return openPop(anchor, menuEl(items), opts);
  closePop(true); hideTip();
  const flat = [];
  const rows = items.map(it => {
    if (it.sep) return { sep: true };
    if (it.head) return { head: it.head };
    flat.push(it);
    return { label: it.label, key: it.key || '', on: !!it.on, bad: !!it.bad, off: !!(it.en && !it.en()) };
  });
  let n = null;
  const p = nb.menu(anchor, rows, opts.align, id => {
    const it = flat[id];
    if (!it || (it.en && !it.en())) return;
    S.root && S.root.focus({ preventScroll: true });
    it.run();
  }, () => nativeGone(n));
  n = nativeShown(anchor, p);
  return n;
}

/* ----------------------------------------------------------------- tooltips */
let tipEl = null, tipTimer = 0, tipFor = null;
function hideTip() {
  clearTimeout(tipTimer); tipFor = null;
  if (tipEl) { const t = tipEl; tipEl = null; animateOut(t, true); }
}
function showTip(el) {
  if (tipEl) { tipEl.remove(); tipEl = null; }
  const t = el.dataset.tip;
  if (!t) return;
  tipEl = h('div', { class: 'ce-tip ce-glass ce-anim' + nm() }, h('span', { class: 'ce-tt', text: t }), el.dataset.key ? h('span', { class: 'ce-kc', text: el.dataset.key }) : null, el.dataset.tipd ? h('div', { class: 'ce-td', text: el.dataset.tipd }) : null);
  document.body.append(tipEl);
  place(tipEl, el, { gap: 8 });
  animateIn(tipEl);
}
function tipOn(el, tip, key, desc, wait) {
  el.dataset.tip = tip;
  if (key) el.dataset.key = key; else delete el.dataset.key;
  if (desc) el.dataset.tipd = desc; else delete el.dataset.tipd;
  if (wait) el.dataset.wait = wait;
}

/* ------------------------------------------------------------------ dialogs */
function dialog(title, body, buttons) {
  closePop(true); hideTip();
  if (typeof window.etcherDialog === 'function') return pageDialog(title, body, buttons);
  const scrim = h('div', { class: 'ce-scrim ce-anim' + nm() });
  const row = h('div', { class: 'ce-btns' });
  const box = h('div', { class: 'ce-dlg ce-glass', role: 'dialog', 'aria-modal': 'true', 'aria-label': title }, h('div', { class: 'ce-dt', text: title }), body, row);
  scrim.append(box);
  let done = false;
  const close = () => {
    if (done) return; done = true;
    document.removeEventListener('keydown', onk, true);
    animateOut(scrim);
    S.root && S.root.focus({ preventScroll: true });
  };
  const els = buttons.map(b => {
    const el = h('button', { type: 'button', class: 'ce-b tb ' + (b.kind || ''), text: b.label });
    el.onclick = async () => {
      if (el.getAttribute('aria-busy')) return;
      if (b.run) { el.setAttribute('aria-busy', '1'); let r; try { r = await b.run(); } finally { el.removeAttribute('aria-busy'); } if (r === false) return; }
      close();
    };
    row.append(el);
    return el;
  });
  const cancelBtn = buttons.findIndex(b => b.kind === 'ghost');
  const onk = e => {
    if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); if (cancelBtn >= 0 && buttons[cancelBtn].run) buttons[cancelBtn].run(); close(); }
    else if (e.key === 'Enter' && !(e.target.tagName === 'BUTTON')) { const p = els[buttons.findIndex(b => b.kind === 'pri')]; if (p) { e.preventDefault(); p.click(); } }
    else if (e.key === 'Tab') {
      const f = [...box.querySelectorAll('button,input')];
      if (!f.length) return;
      const i = f.indexOf(document.activeElement);
      const n = e.shiftKey ? (i <= 0 ? f.length - 1 : i - 1) : (i === f.length - 1 ? 0 : i + 1);
      e.preventDefault(); f[n].focus();
    }
  };
  document.addEventListener('keydown', onk, true);
  scrim.addEventListener('pointerdown', e => { if (e.target === scrim) { if (cancelBtn >= 0 && buttons[cancelBtn].run) buttons[cancelBtn].run(); close(); } });
  document.body.append(scrim);
  animateIn(scrim);
  (box.querySelector('input') || els[buttons.findIndex(b => b.kind === 'pri')] || els[0])?.focus();
  return { close, box };
}
// Inside Etcher: the page's own dialog, which opens in the app's glass window.
// Escape or a click outside counts as Cancel, the same as the editor's own dialog.
function pageDialog(title, body, buttons) {
  const wrap = h('div', { class: 'ce-dbody' + nm() }, body);
  const back = () => S.root && S.root.focus({ preventScroll: true });
  const cancel = buttons.find(b => b.kind === 'ghost');
  const acts = buttons.map(b => ({ label: b.label, kind: b.kind || '', run: async () => { const r = b.run ? await b.run() : undefined; if (r !== false) back(); return r; } }));
  const d = window.etcherDialog(title, wrap, acts, { dismiss: () => { if (cancel && cancel.run) cancel.run(); back(); } });
  wrap.addEventListener('keydown', e => {
    if (e.key !== 'Enter' || e.target.tagName !== 'INPUT') return;
    const p = d.box.querySelector('.acts .btn.pri');
    if (p) { e.preventDefault(); p.click(); }
  });
  return d;
}
function askName(title, value, label, run) {
  const inp = h('input', { class: 'ce-in', value: value.replace(/\.wav$/i, ''), 'aria-label': 'File name', spellcheck: 'false' });
  const d = dialog(title, h('div', null, inp, h('div', { class: 'ce-hint', text: 'Saved as a .wav file in your recordings folder.' })), [
    { label: 'Cancel', kind: 'ghost' },
    { label, kind: 'pri', run: () => { const v = inp.value.trim(); if (!v) { say('Type a name first.', 'bad'); return false; } return run(/\.wav$/i.test(v) ? v : v + '.wav'); } },
  ]);
  setTimeout(() => { inp.focus(); inp.select(); }, 30);
  return d;
}
// Ask before throwing away unsaved edits.
function guard(next, cancel) {
  if (!S.dirty) return next();
  dialog('Keep your changes?', h('p', { text: `${S.name || 'This recording'} has edits that aren't saved yet.` }), [
    { label: 'Cancel', kind: 'ghost', run: () => { cancel && cancel(); } },
    { label: "Don't save", kind: 'bad', run: () => { S.dirty = false; next(); } },
    { label: 'Save', kind: 'pri', run: async () => { if (await save(false)) next(); else return false; } },
  ]);
}

/* ============================================================== audio model */
const B = 256; // block size of the min/max/energy summary
function buildMip() {
  S.abuf = null; S.mipId++; S.ovKey = '';
  if (!S.a) { S.mip = null; return; }
  S.mip = S.a.ch.map(c => {
    const n = Math.ceil(c.length / B), mn = new Float32Array(n), mx = new Float32Array(n), sq = new Float32Array(n);
    for (let b = 0; b < n; b++) {
      let lo = 1e9, hi = -1e9, s = 0; const e = Math.min(c.length, (b + 1) * B);
      for (let i = b * B; i < e; i++) { const x = c[i]; if (x < lo) lo = x; if (x > hi) hi = x; s += x * x; }
      mn[b] = lo; mx[b] = hi; sq[b] = s;
    }
    return { mn, mx, sq };
  });
}
let _lo = 0, _hi = 0, _sq = 0, _cn = 0;
// Lowest, highest and energy of channel ci between two sample positions.
function stat(ci, s0, s1) {
  const d = S.a.ch[ci], L = d.length;
  let i0 = Math.floor(s0), i1 = Math.max(i0 + 1, Math.ceil(s1));
  if (i0 >= L) { _lo = 1e9; _hi = -1e9; _sq = 0; _cn = 0; return; }
  if (i1 > L) i1 = L;
  let lo = 1e9, hi = -1e9, sq = 0, cn = 0;
  const b0 = Math.ceil(i0 / B), b1 = Math.floor(i1 / B);
  if (i1 - i0 >= 3 * B && b1 > b0) {
    const m = S.mip[ci];
    for (let i = i0, e = b0 * B; i < e; i++) { const x = d[i]; if (x < lo) lo = x; if (x > hi) hi = x; sq += x * x; cn++; }
    for (let b = b0; b < b1; b++) { if (m.mn[b] < lo) lo = m.mn[b]; if (m.mx[b] > hi) hi = m.mx[b]; sq += m.sq[b]; cn += B; }
    for (let i = b1 * B; i < i1; i++) { const x = d[i]; if (x < lo) lo = x; if (x > hi) hi = x; sq += x * x; cn++; }
  } else {
    for (let i = i0; i < i1; i++) { const x = d[i]; if (x < lo) lo = x; if (x > hi) hi = x; sq += x * x; cn++; }
  }
  _lo = lo; _hi = hi; _sq = sq; _cn = cn;
}

/* ----------------------------------------------------------------- the view */
const maxStart = () => Math.max(0, len() - waveW() * S.spp);
const fitSpp = () => Math.max(0.02, len() / Math.max(1, waveW()));
function clampView() {
  S.spp = clamp(S.spp, 0.02, fitSpp());
  S.start = clamp(S.start, 0, maxStart());
}
const isFit = () => S.spp >= fitSpp() * 0.999;
function fitView(push) {
  if (push) pushZoom();
  S.start = 0; S.spp = fitSpp(); S.vz = 1; inv('wave', 'ruler', 'ov', 'st');
}
function pushZoom() {
  const t = S.zoomStack[S.zoomStack.length - 1];
  if (t && Math.abs(t[0] - S.start) < 1 && Math.abs(t[1] - S.spp) < 1e-9) return;
  S.zoomStack.push([S.start, S.spp]);
  if (S.zoomStack.length > 24) S.zoomStack.shift();
}
function zoomAt(f, xCss, push) {
  if (!S.a) return;
  if (push) pushZoom();
  const w = waveW(), x = clamp(xCss == null ? w / 2 : xCss, 0, w), at = S.start + x * S.spp;
  S.spp = clamp(S.spp * f, 0.02, fitSpp());
  S.start = clamp(at - x * S.spp, 0, maxStart());
  inv('wave', 'ruler', 'ov', 'st'); refreshBar();
}
function zoomSel() {
  if (!S.sel) return;
  pushZoom();
  const n = S.sel[1] - S.sel[0], w = waveW();
  S.spp = clamp(n / (w * 0.92), 0.02, fitSpp());
  S.start = clamp(S.sel[0] - (w * S.spp - n) / 2, 0, maxStart());
  inv('wave', 'ruler', 'ov', 'st'); refreshBar();
}
function zoomPrev() {
  const z = S.zoomStack.pop();
  if (z) { S.start = z[0]; S.spp = z[1]; clampView(); inv('wave', 'ruler', 'ov', 'st'); refreshBar(); }
  else fitView(false);
}
function ensureVisible(smp) {
  const w = waveW(), x = (smp - S.start) / S.spp;
  if (x < w * 0.04 || x > w * 0.96) { S.start = clamp(smp - w * S.spp * 0.1, 0, maxStart()); inv('wave', 'ruler', 'ov'); }
}
const sampleAtX = cx => {
  const r = S.over.getBoundingClientRect();
  return Math.round(clamp(S.start + (cx - r.left) * S.spp, 0, len()));
};

/* =============================================================== scheduling */
const dirty = { wave: 0, over: 0, ruler: 0, ov: 0, st: 0 };
let raf = 0;
function inv(...keys) {
  for (const k of keys) dirty[k] = 1;
  if (!raf && S.shown) raf = requestAnimationFrame(flush);
}
function invAll() { inv('wave', 'over', 'ruler', 'ov', 'st'); }
function flush() {
  raf = 0;
  if (!S.shown || !S.root || !S.a && !dirty.st && !dirty.wave) { for (const k in dirty) dirty[k] = 0; if (!S.a) { drawBlank(); paintStatus(); } return; }
  const P = pal();
  if (dirty.wave) drawWave(P);
  if (dirty.over) drawOver(P);
  if (dirty.ruler) drawRuler(P);
  if (dirty.ov) drawOverview(P);
  if (dirty.st) paintStatus();
  for (const k in dirty) dirty[k] = 0;
}
function drawBlank() {
  for (const c of [S.wave, S.over, S.rul, S.ovc]) if (c) { const { g, w, h: hh } = sized(c); g.clearRect(0, 0, w, hh); }
}
function pal() {
  const cs = getComputedStyle(S.root), g = n => cs.getPropertyValue(n).trim();
  return { ac: g('--c-ac') || '#89b4fa', ac2: g('--c-ac2') || '#cba6f7', text: g('--c-text') || '#cdd6f4', s1: g('--c-s1') || '#45475a', s2: g('--c-s2') || '#585b70', o0: g('--c-o0') || '#6c7086', o1: g('--c-o1') || '#7f849c', red: g('--c-red') || '#f38ba8', yellow: g('--c-yellow') || '#f9e2af', crust: g('--c-crust') || '#11111b', mantle: g('--c-mantle') || '#181825', font: g('--c-font') || 'monospace' };
}
function sized(c) {
  const d = window.devicePixelRatio || 1, w = Math.max(0, Math.round(c.clientWidth * d)), hh = Math.max(0, Math.round(c.clientHeight * d));
  if (c.width !== w || c.height !== hh) { c.width = w; c.height = hh; }
  const g = c.getContext('2d');
  g.setTransform(1, 0, 0, 1, 0, 0);
  return { g, w, h: hh, d };
}

/* ---------------------------------------------------------------- the ruler */
const STEPS = [[0.001, 5], [0.002, 4], [0.005, 5], [0.01, 5], [0.02, 4], [0.05, 5], [0.1, 5], [0.2, 4], [0.5, 5], [1, 5], [2, 4], [5, 5], [10, 5], [15, 3], [30, 3], [60, 6], [120, 4], [300, 5], [600, 5], [1800, 6], [3600, 6]];
function rulerStep() {
  const pps = S.a.rate / S.spp;
  return STEPS.find(s => s[0] * pps >= 96) || STEPS[STEPS.length - 1];
}
function drawRuler(P) {
  const { g, w, h: hh, d } = sized(S.rul);
  g.clearRect(0, 0, w, hh);
  if (!S.a || !w) return;
  const rate = S.a.rate, X = s => ((s - S.start) / S.spp) * d;
  if (S.sel) {
    const x0 = Math.max(0, X(S.sel[0])), x1 = Math.min(w, X(S.sel[1]));
    if (x1 > x0) { g.globalAlpha = 0.28; g.fillStyle = P.ac; g.fillRect(x0, 0, x1 - x0, hh); g.globalAlpha = 1; }
  }
  const [step, subs] = rulerStep(), minor = step / subs;
  const t0 = S.start / rate, t1 = (S.start + (w / d) * S.spp) / rate, dec = step < 0.01 ? 3 : step < 0.1 ? 2 : step < 1 ? 1 : 0;
  g.font = `${11 * d}px ${P.font}`; g.textBaseline = 'middle'; g.textAlign = 'left';
  for (let k = Math.floor(t0 / minor), n = 0; k * minor <= t1 + minor && n < 6000; k++, n++) {
    const t = k * minor, x = Math.round(((t * rate - S.start) / S.spp) * d), major = k % subs === 0;
    g.fillStyle = major ? P.o1 : P.o0;
    const th = major ? 9 * d : 5 * d;
    g.fillRect(x, hh - th, Math.max(1, Math.round(d * 0.8)), th);
    if (major) { g.fillStyle = P.text; g.globalAlpha = 0.8; g.fillText(fmtT(t * rate, rate, dec), x + 5 * d, hh / 2 - 2 * d); g.globalAlpha = 1; }
  }
  const mark = (smp, col) => {
    const x = X(smp); if (x < -8 * d || x > w + 8 * d) return;
    g.fillStyle = col; g.beginPath(); g.moveTo(x - 5 * d, hh - 8 * d); g.lineTo(x + 5 * d, hh - 8 * d); g.lineTo(x, hh - 1); g.closePath(); g.fill();
  };
  if (!S.sel) mark(S.cur, P.text);
  if (S.src) mark(playPos(), P.yellow);
}

/* ------------------------------------------------------------ the waveform */
function laneChans(l, lanes) {
  if (lanes) return [l];
  return S.a.ch.map((_, i) => i);
}
function drawWave(P) {
  const { g, w, h: hh, d } = sized(S.wave);
  g.clearRect(0, 0, w, hh);
  if (!S.a || !w || !hh) return;
  const a = S.a, n = a.ch.length, lanes = S.lanes && n > 1, L = lanes ? n : 1, lh = hh / L, L0 = len();
  const spc = S.spp / d; // samples per device pixel
  // grid: ticks of the ruler as faint vertical lines
  {
    const [step, subs] = rulerStep(), rate = a.rate, t0 = S.start / rate, t1 = (S.start + (w / d) * S.spp) / rate;
    g.fillStyle = P.s1; g.globalAlpha = 0.35;
    for (let k = Math.ceil(t0 / step); k * step <= t1; k++) g.fillRect(Math.round(((k * step * rate - S.start) / S.spp) * d), 0, 1, hh);
    g.globalAlpha = 1;
  }
  // past the end of the clip
  const xEnd = ((L0 - S.start) / S.spp) * d;
  if (xEnd < w) { g.fillStyle = P.crust; g.globalAlpha = 0.55; g.fillRect(Math.max(0, xEnd), 0, w - Math.max(0, xEnd), hh); g.globalAlpha = 1; }
  const hi = new Float32Array(w), lo = new Float32Array(w), rm = new Float32Array(w), clipCol = [];
  for (let l = 0; l < L; l++) {
    const top = l * lh, mid = top + lh / 2, amp = (lh / 2 - 3 * d) * S.vz, chans = laneChans(l, lanes);
    g.save(); g.beginPath(); g.rect(0, top, w, lh); g.clip();
    // amplitude guides
    g.fillStyle = P.s1;
    g.globalAlpha = 0.9; g.fillRect(0, Math.round(mid), w, 1);
    g.globalAlpha = 0.35;
    for (const f of [0.5, 1]) for (const sgn of [-1, 1]) { const y = Math.round(mid - sgn * f * amp); if (y > top && y < top + lh - 1) g.fillRect(0, y, w, 1); }
    g.globalAlpha = 1;
    const grad = g.createLinearGradient(0, top, 0, top + lh);
    grad.addColorStop(0, P.ac); grad.addColorStop(1, P.ac2);
    if (spc < 1) {
      // a few pixels per sample: draw the real curve, and dots when far in
      const pps = 1 / spc, i0 = Math.max(0, Math.floor(S.start) - 1), i1 = Math.min(L0 - 1, Math.ceil(S.start + w * spc) + 1);
      g.strokeStyle = grad; g.lineWidth = 1.5 * d; g.lineJoin = 'round';
      for (const c of chans) {
        const dd = a.ch[c]; g.beginPath();
        for (let i = i0; i <= i1; i++) { const x = (i - S.start) / spc, y = mid - dd[i] * amp; i === i0 ? g.moveTo(x, y) : g.lineTo(x, y); }
        g.stroke();
        if (pps >= 6 * d) {
          g.fillStyle = P.text; g.strokeStyle = P.ac; g.lineWidth = d;
          for (let i = i0; i <= i1; i++) {
            const x = (i - S.start) / spc, y = mid - dd[i] * amp;
            g.globalAlpha = 0.35; g.beginPath(); g.moveTo(x, mid); g.lineTo(x, y); g.stroke();
            g.globalAlpha = 1; g.beginPath(); g.arc(x, y, 2.6 * d, 0, 6.2832); g.fill();
          }
          g.strokeStyle = grad; g.lineWidth = 1.5 * d;
        }
      }
    } else {
      for (let x = 0; x < w; x++) {
        const s0 = S.start + x * spc, s1 = s0 + spc;
        if (s0 >= L0) { hi[x] = NaN; continue; }
        let H = -1e9, Lo = 1e9, SQ = 0, CN = 0;
        for (const c of chans) { stat(c, s0, s1); if (_cn) { if (_hi > H) H = _hi; if (_lo < Lo) Lo = _lo; SQ += _sq; CN += _cn; } }
        if (!CN) { hi[x] = NaN; continue; }
        hi[x] = H; lo[x] = Lo; rm[x] = Math.sqrt(SQ / CN);
      }
      g.fillStyle = grad; g.globalAlpha = 0.5;
      for (let x = 0; x < w; x++) {
        const H = hi[x]; if (H !== H) continue;
        const y0 = Math.round(mid - H * amp), y1 = Math.round(mid - lo[x] * amp);
        g.fillRect(x, y0, 1, Math.max(1, y1 - y0));
        if (H >= 0.999 || lo[x] <= -0.999) clipCol.push(x);
      }
      g.globalAlpha = 0.95;
      for (let x = 0; x < w; x++) {
        const H = hi[x]; if (H !== H) continue;
        const r = rm[x], up = Math.min(r, Math.max(H, 0)), dn = Math.min(r, Math.max(-lo[x], 0));
        const y0 = Math.round(mid - up * amp), y1 = Math.round(mid + dn * amp);
        g.fillRect(x, y0, 1, Math.max(1, y1 - y0));
      }
      g.globalAlpha = 1;
      if (clipCol.length) { g.fillStyle = P.red; for (const x of clipCol) { g.fillRect(x, top, 1, 3 * d); g.fillRect(x, top + lh - 3 * d, 1, 3 * d); } clipCol.length = 0; }
    }
    g.restore();
    if (lanes) {
      g.fillStyle = P.o1; g.font = `${11 * d}px ${P.font}`; g.textBaseline = 'top'; g.textAlign = 'left';
      g.fillText(n === 2 ? (l ? 'R' : 'L') : String(l + 1), 8 * d, top + 6 * d);
      if (l) { g.fillStyle = P.s2; g.globalAlpha = 0.9; g.fillRect(0, Math.round(top), w, 1); g.globalAlpha = 1; }
    }
  }
}

/* ------------------------------------------------- selection and playhead */
function drawOver(P) {
  const { g, w, h: hh, d } = sized(S.over);
  g.clearRect(0, 0, w, hh);
  if (!S.a || !w) return;
  const X = s => ((s - S.start) / S.spp) * d, rate = S.a.rate, px = Math.max(1, Math.round(d));
  if (S.sel) {
    const x0 = X(S.sel[0]), x1 = X(S.sel[1]), a = Math.max(0, x0), b = Math.min(w, x1);
    if (b > a) { g.globalAlpha = 0.2; g.fillStyle = P.ac; g.fillRect(a, 0, b - a, hh); g.globalAlpha = 1; }
    g.fillStyle = P.ac;
    for (const x of [x0, x1]) if (x >= -2 && x <= w + 2) {
      g.fillRect(Math.round(x) - (x === x1 ? px : 0), 0, px, hh);
      const tx = Math.round(x) - (x === x1 ? 6 * d : 0); g.fillRect(tx, 0, 6 * d + px, 12 * d);
    }
    const wpx = x1 - x0;
    if (wpx / d > 120) {
      const txt = fmtLen(S.sel[1] - S.sel[0], rate);
      g.font = `${11.5 * d}px ${P.font}`; g.textBaseline = 'middle'; g.textAlign = 'center';
      const cx = clamp((a + b) / 2, 60 * d, w - 60 * d), tw = g.measureText(txt).width + 16 * d;
      g.fillStyle = P.crust; g.globalAlpha = 0.72; g.beginPath(); g.roundRect(cx - tw / 2, 16 * d, tw, 20 * d, 10 * d); g.fill(); g.globalAlpha = 1;
      g.fillStyle = P.text; g.fillText(txt, cx, 26 * d);
    }
  } else {
    const x = X(S.cur);
    if (x >= -2 && x <= w + 2) { g.fillStyle = P.text; g.globalAlpha = 0.9; g.fillRect(Math.round(x), 0, px, hh); g.globalAlpha = 1; }
  }
  if (S.hoverX != null && !S.drag) { g.fillStyle = P.text; g.globalAlpha = 0.22; g.fillRect(Math.round(S.hoverX * d), 0, px, hh); g.globalAlpha = 1; }
  if (S.src) {
    const x = X(playPos());
    if (x >= -4 && x <= w + 4) { g.fillStyle = P.yellow; g.fillRect(Math.round(x) - px, 0, 2 * px, hh); }
  }
}

/* ------------------------------------------------------------- the overview */
function drawOverview(P) {
  const c = S.ovc, { g, w, h: hh, d } = sized(c);
  g.clearRect(0, 0, w, hh);
  if (!S.a || !w || !hh) return;
  const L0 = len(), key = [S.mipId, w, hh, S.lanes].join('|');
  if (S.ovKey !== key) {
    const cv = S.ovBg || (S.ovBg = document.createElement('canvas'));
    cv.width = w; cv.height = hh;
    const bg = cv.getContext('2d'), mid = hh / 2, amp = mid - 3 * d, spc = L0 / w, n = S.a.ch.length;
    const grad = bg.createLinearGradient(0, 0, 0, hh); grad.addColorStop(0, P.ac); grad.addColorStop(1, P.ac2);
    bg.fillStyle = grad; bg.globalAlpha = 0.85;
    for (let x = 0; x < w; x++) {
      let H = -1e9, Lo = 1e9;
      for (let ch = 0; ch < n; ch++) { stat(ch, x * spc, (x + 1) * spc); if (_cn) { if (_hi > H) H = _hi; if (_lo < Lo) Lo = _lo; } }
      if (H < Lo) continue;
      const y0 = Math.round(mid - H * amp), y1 = Math.round(mid - Lo * amp);
      bg.fillRect(x, y0, 1, Math.max(1, y1 - y0));
    }
    S.ovKey = key;
  }
  g.drawImage(S.ovBg, 0, 0);
  const X = s => (s / L0) * w;
  if (S.sel) { g.fillStyle = P.ac; g.globalAlpha = 0.28; g.fillRect(X(S.sel[0]), 0, Math.max(d, X(S.sel[1]) - X(S.sel[0])), hh); g.globalAlpha = 1; }
  const vx0 = X(S.start), vx1 = X(Math.min(L0, S.start + waveW() * S.spp));
  g.fillStyle = P.crust; g.globalAlpha = 0.6; g.fillRect(0, 0, vx0, hh); g.fillRect(vx1, 0, w - vx1, hh); g.globalAlpha = 1;
  const lw = 2 * d, xa = Math.max(lw / 2, vx0 + lw / 2), xb = Math.min(w - lw / 2, vx1 - lw / 2);
  const gr = g.createLinearGradient(xa, 0, xb, 0); gr.addColorStop(0, P.ac); gr.addColorStop(1, P.ac2);
  g.strokeStyle = gr; g.lineWidth = lw; g.strokeRect(xa, lw / 2, Math.max(1, xb - xa), hh - lw);
  g.fillStyle = gr; // grips
  for (const x of [xa, xb]) g.fillRect(x - 2 * d, hh / 2 - 8 * d, 4 * d, 16 * d);
  if (S.src) { g.fillStyle = P.yellow; g.fillRect(Math.round(X(playPos())), 0, Math.max(1, d), hh); }
  else if (!S.sel) { g.fillStyle = P.text; g.globalAlpha = 0.8; g.fillRect(Math.round(X(S.cur)), 0, Math.max(1, d), hh); g.globalAlpha = 1; }
}

/* ============================================================== status bar */
function paintStatus() {
  const R = S.st; if (!R) return;
  const a = S.a, rate = a ? a.rate : 48000;
  const set = (el, txt) => { if (el.textContent !== txt) el.textContent = txt; };
  const sel = S.sel;
  R.fCur.hidden = !a || !!sel; R.fS.hidden = !a || !sel; R.fE.hidden = !a || !sel; R.fL.hidden = !a || !sel;
  if (a) {
    set(R.vCur, S.src ? fmtT(playPos(), rate) : fmtT(S.cur, rate));
    R.fCur.firstChild.textContent = S.src ? 'Playing' : 'Cursor';
    if (sel) { set(R.vS, fmtT(sel[0], rate)); set(R.vE, fmtT(sel[1], rate)); set(R.vL, fmtLen(sel[1] - sel[0], rate)); R.fL.title = `${(sel[1] - sel[0]).toLocaleString()} samples`; }
  }
  R.fM.hidden = !a || S.hoverX == null;
  if (a && S.hoverX != null) set(R.vM, fmtT(clamp(S.start + S.hoverX * S.spp, 0, len()), rate));
  R.fZ.hidden = !a;
  if (a) set(R.vZ, S.spp >= 1 ? `${S.spp >= 100 ? Math.round(S.spp) : S.spp.toFixed(1)} smp/px` : `${(1 / S.spp).toFixed(1)} px/smp`);
  R.fV.hidden = !a || S.vz === 1;
  if (a && S.vz !== 1) set(R.vV, `x${S.vz.toFixed(S.vz < 10 ? 1 : 0)}`);
  R.cFmt.hidden = !a;
  if (a) set(R.cFmt, `${rate / 1000} kHz  ${chanName(a.ch.length)}  ${a.float ? '32-bit float' : a.bits + '-bit'}  ${fmtT(len(), rate, 1)}`);
  R.cDirty.hidden = !(a && S.dirty);
  R.cBusy.hidden = !S.busy; if (S.busy) set(R.cBusyT, S.busy);
}

/* ========================================================= pointer: waveform */
function edgeAt(xCss) {
  if (!S.sel) return -1;
  const x0 = (S.sel[0] - S.start) / S.spp, x1 = (S.sel[1] - S.start) / S.spp;
  if (Math.abs(xCss - x0) <= 6 && Math.abs(xCss - x0) <= Math.abs(xCss - x1)) return 0;
  if (Math.abs(xCss - x1) <= 6) return 1;
  return -1;
}
function setSel(sel) {
  S.sel = sel && sel[1] - sel[0] >= 1 ? [Math.round(sel[0]), Math.round(sel[1])] : null; S.kb = null;
}
/* Capture is best-effort: drag listeners go on first, and a pointer that is already gone
   (synthetic or already released) must not kill the gesture (10-H4). */
function tryCapture(el, id) { try { el.setPointerCapture(id); } catch (e) {} }
function wireWave() {
  const c = S.over;
  c.addEventListener('pointermove', e => {
    if (S.drag || !S.a) return;
    const r = c.getBoundingClientRect(), x = e.clientX - r.left;
    S.hoverX = x; c.style.cursor = edgeAt(x) >= 0 ? 'ew-resize' : 'text';
    inv('over', 'st');
  });
  c.addEventListener('pointerleave', () => { if (S.drag) return; S.hoverX = null; inv('over', 'st'); });
  c.addEventListener('dblclick', () => { if (S.a && !S.busy) selectAll(); });
  c.addEventListener('pointerdown', e => {
    if (!S.a || e.button !== 0 || S.busy) return;
    e.preventDefault(); S.root.focus({ preventScroll: true }); hideTip(); closePop();
    const rect = c.getBoundingClientRect(), downX = e.clientX, s0 = sampleAtX(downX);
    let anchor = s0, mode = 'new', moved = false;
    const edge = edgeAt(downX - rect.left);
    if (e.shiftKey) { mode = 'ext'; anchor = S.sel ? (Math.abs(s0 - S.sel[0]) < Math.abs(s0 - S.sel[1]) ? S.sel[1] : S.sel[0]) : S.cur; setSel([Math.min(anchor, s0), Math.max(anchor, s0)]); }
    else if (edge >= 0) { mode = 'edge'; anchor = S.sel[1 - edge]; }
    else { S.sel = null; S.kb = null; S.cur = s0; }
    S.drag = { mode }; S.hoverX = null;
    let lastX = downX;
    const upd = cx => {
      const t = sampleAtX(cx);
      if (mode !== 'new' || Math.abs(cx - downX) > 3) moved = true;
      if (moved) { S.sel = [Math.min(anchor, t), Math.max(anchor, t)]; S.kb = null; }
      inv('over', 'ruler', 'ov', 'st');
    };
    const auto = setInterval(() => {
      const x = lastX - rect.left, w = rect.width; let dx = 0;
      if (x < 0) dx = x; else if (x > w) dx = x - w;
      if (!dx) return;
      S.start = clamp(S.start + dx * S.spp * 0.25, 0, maxStart()); inv('wave'); upd(lastX);
    }, 16);
    const mv = ev => { lastX = ev.clientX; upd(lastX); };
    const up = () => {
      clearInterval(auto);
      c.removeEventListener('pointermove', mv); c.removeEventListener('pointerup', up); c.removeEventListener('pointercancel', up);
      S.drag = null;
      if (S.sel && S.sel[1] - S.sel[0] < 1) { S.sel = null; if (mode === 'edge') S.cur = clamp(Math.round(sampleAtX(lastX)), 0, len()); }
      if (S.sel) S.cur = S.sel[0];
      if (S.src) startPlay();
      invAll(); refreshBar();
    };
    c.addEventListener('pointermove', mv); c.addEventListener('pointerup', up); c.addEventListener('pointercancel', up);
    tryCapture(c, e.pointerId);
    upd(downX);
  });
}
function wireRuler() {
  const c = S.rul;
  c.addEventListener('pointerdown', e => {
    if (!S.a || e.button !== 0 || S.busy) return;
    e.preventDefault(); S.root.focus({ preventScroll: true }); hideTip(); closePop();
    const x0 = e.clientX, y0 = e.clientY, st0 = S.start, sp0 = S.spp, rect = c.getBoundingClientRect(), ax = x0 - rect.left, at = S.start + ax * S.spp;
    let mode = null;
    const mv = ev => {
      const dx = ev.clientX - x0, dy = ev.clientY - y0;
      if (!mode) { if (Math.hypot(dx, dy) < 4) return; mode = Math.abs(dy) > Math.abs(dx) ? 'z' : 's'; S.drag = { mode }; }
      if (mode === 'z') { S.spp = clamp(sp0 * Math.exp(dy * 0.012), 0.02, fitSpp()); S.start = clamp(at - ax * S.spp, 0, maxStart()); }
      else S.start = clamp(st0 - dx * sp0, 0, maxStart());
      inv('wave', 'over', 'ruler', 'ov', 'st');
    };
    const up = ev => {
      c.removeEventListener('pointermove', mv); c.removeEventListener('pointerup', up); c.removeEventListener('pointercancel', up);
      S.drag = null;
      if (!mode && ev.type === 'pointerup') { S.sel = null; S.kb = null; S.cur = sampleAtX(ev.clientX); if (S.src) startPlay(); }
      invAll(); refreshBar();
    };
    c.addEventListener('pointermove', mv); c.addEventListener('pointerup', up); c.addEventListener('pointercancel', up);
    tryCapture(c, e.pointerId);
  });
}
function wireOverview() {
  const c = S.ovc;
  const geo = () => {
    const L0 = len(), W = c.clientWidth, vw = waveW() * S.spp;
    return { L0, W, vx0: (S.start / L0) * W, vx1: (Math.min(L0, S.start + vw) / L0) * W, vw };
  };
  c.addEventListener('pointermove', e => {
    if (!S.a || S.drag) return;
    const x = e.clientX - c.getBoundingClientRect().left, g = geo();
    c.style.cursor = Math.abs(x - g.vx0) <= 7 || Math.abs(x - g.vx1) <= 7 ? 'ew-resize' : x > g.vx0 && x < g.vx1 ? 'grab' : 'pointer';
  });
  c.addEventListener('dblclick', () => { if (S.a) fitView(true); });
  c.addEventListener('pointerdown', e => {
    if (!S.a || e.button !== 0 || S.busy) return;
    e.preventDefault(); S.root.focus({ preventScroll: true }); hideTip(); closePop();
    const rect = c.getBoundingClientRect(), g0 = geo(), x0 = e.clientX - rect.left;
    let mode = 'pan';
    if (Math.abs(x0 - g0.vx0) <= 7) mode = 'l'; else if (Math.abs(x0 - g0.vx1) <= 7) mode = 'r';
    else if (!(x0 > g0.vx0 && x0 < g0.vx1)) S.start = clamp((x0 / g0.W) * g0.L0 - g0.vw / 2, 0, maxStart());
    const startAt = S.start, left = S.start, right = S.start + g0.vw, wv = waveW(), minW = Math.max(wv * 0.02, 1);
    S.drag = { mode }; c.style.cursor = mode === 'pan' ? 'grabbing' : 'ew-resize';
    const mv = ev => {
      const x = clamp(ev.clientX - rect.left, 0, g0.W), smp = (x / g0.W) * g0.L0;
      if (mode === 'pan') S.start = clamp(startAt + ((x - x0) / g0.W) * g0.L0, 0, maxStart());
      else if (mode === 'l') { const nl = clamp(smp, 0, right - minW); S.start = nl; S.spp = clamp((right - nl) / wv, 0.02, fitSpp()); S.start = clamp(right - wv * S.spp, 0, maxStart()); }
      else { const nr = clamp(smp, left + minW, g0.L0); S.spp = clamp((nr - left) / wv, 0.02, fitSpp()); S.start = clamp(left, 0, maxStart()); }
      inv('wave', 'over', 'ruler', 'ov', 'st');
    };
    const up = () => {
      c.removeEventListener('pointermove', mv); c.removeEventListener('pointerup', up); c.removeEventListener('pointercancel', up);
      S.drag = null; c.style.cursor = ''; refreshBar();
    };
    c.addEventListener('pointermove', mv); c.addEventListener('pointerup', up); c.addEventListener('pointercancel', up);
    tryCapture(c, e.pointerId);
    mv(e);
  });
}
function wireWheel() {
  S.stage.addEventListener('wheel', e => {
    if (!S.a) return;
    e.preventDefault(); hideTip();
    const px = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? 400 : 1;
    const dy = e.deltaY * px, dx = e.deltaX * px, r = S.over.getBoundingClientRect(), x = e.clientX - r.left;
    if (e.ctrlKey || e.metaKey || e.target === S.rul) zoomAt(Math.exp(clamp(dy, -240, 240) * 0.0016), x, false);
    else if (e.altKey) { S.vz = clamp(S.vz * Math.exp(-dy * 0.002), 1, 32); inv('wave', 'st'); }
    else { S.start = clamp(S.start + (dx || dy) * S.spp, 0, maxStart()); inv('wave', 'over', 'ruler', 'ov', 'st'); }
  }, { passive: false });
}

/* =============================================================== playback */
function playPos() {
  if (!S.src) return S.cur;
  const el = (S.ctx.currentTime - S.t0) * S.a.rate;
  if (S.src.loop) { const Lp = Math.max(1, S.lp[1] - S.lp[0]); return S.lp[0] + ((((S.from - S.lp[0] + el) % Lp) + Lp) % Lp); }
  return Math.min(len(), S.from + el);
}
function stopPlay(quiet) {
  if (S.src) { const s = S.src; S.src = null; s.onended = null; try { s.stop(); } catch (e) {} }
  cancelAnimationFrame(S.raf);
  if (!quiet) { invAll(); refreshBar(); }
}
function startPlay() {
  if (!S.a) return;
  stopPlay(true);
  try {
    S.ctx = S.ctx || new (window.AudioContext || window.webkitAudioContext)();
    if (S.ctx.state === 'suspended') S.ctx.resume();
    if (!S.abuf) {
      S.abuf = S.ctx.createBuffer(S.a.ch.length, Math.max(1, len()), S.a.rate);
      S.a.ch.forEach((dd, i) => S.abuf.copyToChannel(dd, i));
    }
  } catch (e) { say(`Couldn't start playback: ${e.message}`, 'bad'); return; }
  const src = S.ctx.createBufferSource(); src.buffer = S.abuf; src.connect(S.ctx.destination);
  const r = S.a.rate, sel = S.sel, L0 = len();
  let from = sel ? sel[0] : S.cur; if (from >= L0 - 1) from = 0;
  const end = sel ? sel[1] : L0;
  if (S.loop) { src.loop = true; S.lp = sel ? [sel[0], sel[1]] : [0, L0]; src.loopStart = S.lp[0] / r; src.loopEnd = S.lp[1] / r; src.start(0, from / r); }
  else src.start(0, from / r, Math.max(0.001, (end - from) / r));
  S.src = src; S.from = from; S.t0 = S.ctx.currentTime;
  src.onended = () => { if (S.src === src) { S.src = null; cancelAnimationFrame(S.raf); invAll(); refreshBar(); } };
  const frame = () => {
    if (!S.src) return;
    const p = playPos();
    if (S.follow) { const span = waveW() * S.spp; if (p > S.start + span * 0.96 || p < S.start) { S.start = clamp(p - span * 0.04, 0, maxStart()); inv('wave'); } }
    inv('over', 'ruler', 'ov', 'st');
    S.raf = requestAnimationFrame(frame);
  };
  S.raf = requestAnimationFrame(frame);
  invAll(); refreshBar();
}
function playToggle() {
  if (!S.a) return;
  if (S.src) { S.cur = Math.round(playPos()); stopPlay(); } else startPlay();
}
function playLoop() {
  if (!S.a) return;
  S.loop = true; startPlay();
}
function stopBtn() {
  stopPlay(true);
  S.cur = S.sel ? S.sel[0] : 0;
  if (S.cur < S.start || S.cur > S.start + waveW() * S.spp) S.start = clamp(S.cur - waveW() * S.spp * 0.1, 0, maxStart());
  invAll(); refreshBar();
}
function toggleLoop() { S.loop = !S.loop; if (S.src) startPlay(); refreshBar(); }
function toggleFollow() { S.follow = !S.follow; store.set('follow', S.follow ? '1' : '0'); refreshBar(); }

/* =================================================================== edits */
// Every edit makes new arrays, so undo keeps the old ones exactly as they were.
function snap() {
  S.undo.push({ ch: S.a.ch, sel: S.sel, cur: S.cur }); S.redo = [];
  let bytes = 0;
  for (let i = S.undo.length - 1; i >= 0; i--) {
    bytes += S.undo[i].ch.reduce((t, c) => t + c.byteLength, 0);
    if (bytes > 600e6 || S.undo.length - i > 24) { S.undo.splice(0, i + 1); break; }
  }
}
function commit(ch, sel, cur) {
  S.a = { ...S.a, ch }; S.sel = sel && sel[1] - sel[0] >= 1 ? sel : null; S.kb = null;
  // Undoing back to what is on disk (the very same sound) is not a change.
  S.cur = clamp(cur ?? S.cur, 0, ch[0].length); S.dirty = ch !== S.savedCh;
  stopPlay(true); buildMip(); clampView(); invAll(); refreshBar();
}
const region = () => S.sel || [0, len()];
function mapRange(fn) {
  const [a0, a1] = region();
  return S.a.ch.map(dd => { const o = new Float32Array(dd); fn(o, a0, a1); return o; });
}
function selectAll() { if (!S.a) return; S.sel = [0, len()]; S.kb = null; S.cur = 0; invAll(); refreshBar(); }
const EDIT = {
  copy() { const [a, b] = S.sel; S.clip = { rate: S.a.rate, ch: S.a.ch.map(dd => dd.slice(a, b)) }; say(`Copied ${fmtLen(b - a, S.a.rate)}.`, 'ok'); refreshBar(); },
  cut() { EDIT.copy(); EDIT.del(); },
  del() { const [a, b] = S.sel; snap(); commit(S.a.ch.map(dd => { const o = new Float32Array(dd.length - (b - a)); o.set(dd.subarray(0, a)); o.set(dd.subarray(b), a); return o; }), null, a); },
  trim() { const [a, b] = S.sel; snap(); commit(S.a.ch.map(dd => dd.slice(a, b)), null, 0); fitView(true); },
  paste() {
    if (!S.clip) return;
    const [a, b] = S.sel || [S.cur, S.cur], cl = S.clip, n = cl.ch[0].length;
    if (cl.rate !== S.a.rate) say('The copied sound has a different sample rate, so it plays at a different speed here.', 'info');
    snap();
    commit(S.a.ch.map((dd, i) => { const src = cl.ch[i % cl.ch.length], o = new Float32Array(dd.length - (b - a) + n); o.set(dd.subarray(0, a)); o.set(src, a); o.set(dd.subarray(b), a + n); return o; }), [a, a + n], a);
  },
  silence() { snap(); commit(mapRange((o, a, b) => o.fill(0, a, b)), S.sel); },
  fadein() { snap(); commit(mapRange((o, a, b) => { const n = b - a; for (let i = 0; i < n; i++) o[a + i] *= i / n; }), S.sel); },
  fadeout() { snap(); commit(mapRange((o, a, b) => { const n = b - a; for (let i = 0; i < n; i++) o[a + i] *= 1 - i / n; }), S.sel); },
  reverse() { snap(); commit(mapRange((o, a, b) => o.subarray(a, b).reverse()), S.sel); },
  normalize() {
    const [a, b] = region(); let pk = 0;
    for (const dd of S.a.ch) for (let i = a; i < b; i++) { const x = Math.abs(dd[i]); if (x > pk) pk = x; }
    if (pk < 1e-6) return say("It's silent, so there's nothing to raise.", 'info');
    const g = 0.989 / pk; snap(); commit(mapRange((o, a2, b2) => { for (let i = a2; i < b2; i++) o[i] *= g; }), S.sel);
    say(`${g >= 1 ? 'Raised' : 'Lowered'} by ${Math.abs(20 * Math.log10(g)).toFixed(1)} dB.`, 'ok');
  },
  gain() {
    const [a, b] = region(); let pk = 0;
    for (const dd of S.a.ch) for (let i = a; i < b; i++) { const x = Math.abs(dd[i]); if (x > pk) pk = x; }
    const inp = h('input', { class: 'ce-in num', type: 'number', step: '0.5', value: '3', 'aria-label': 'Change in dB' });
    const hint = h('div', { class: 'ce-hint' });
    const upd = () => {
      const v = parseFloat(inp.value);
      if (!Number.isFinite(v)) { hint.className = 'ce-hint'; hint.textContent = 'Type a number of dB.'; return; }
      const after = pk * Math.pow(10, v / 20);
      hint.className = 'ce-hint' + (after > 1 ? ' warn' : '');
      hint.textContent = `Loudest point: ${dbOf(pk)} dB now, ${dbOf(after)} dB after.${after > 1 ? ' That will clip.' : ''}`;
    };
    inp.addEventListener('input', upd); upd();
    const quick = h('div', { class: 'ce-qk' }, [-6, -3, 3, 6].map(v => { const b2 = h('button', { type: 'button', class: 'ce-b tb', text: (v > 0 ? '+' : '') + v + ' dB' }); b2.onclick = () => { inp.value = v; upd(); inp.focus(); }; return b2; }));
    const body = h('div', { style: 'display:grid;gap:10px' }, h('p', { text: S.sel ? 'Changes the selected part.' : 'Changes the whole recording.' }), h('div', { class: 'ce-row' }, inp, h('span', { text: 'dB (a minus makes it quieter)' })), quick, hint);
    dialog('Louder or quieter', body, [{ label: 'Cancel', kind: 'ghost' }, { label: 'Apply', kind: 'pri', run: () => {
      const v = parseFloat(inp.value); if (!Number.isFinite(v)) { say('Type a number of dB.', 'bad'); return false; }
      const g = Math.pow(10, v / 20); snap(); commit(mapRange((o, a2, b2) => { for (let i = a2; i < b2; i++) o[i] *= g; }), S.sel);
    } }]);
    setTimeout(() => { inp.focus(); inp.select(); }, 30);
  },
  undo() { const u = S.undo.pop(); if (!u) return; S.redo.push({ ch: S.a.ch, sel: S.sel, cur: S.cur }); commit(u.ch, u.sel, u.cur); },
  redo() { const u = S.redo.pop(); if (!u) return; S.undo.push({ ch: S.a.ch, sel: S.sel, cur: S.cur }); commit(u.ch, u.sel, u.cur); },
};
async function applyChain(chain) {
  if (!S.a || S.busy) return;
  const [a, b] = region();
  S.busy = `Running ${chain}...`; refreshBar(); inv('st');
  try {
    const pre = Math.min(a, S.a.rate), from = a - pre; // one second of real sound before the region warms the chain up; the server trims it back off
    const r = await fetch('/app/editor/render?chain=' + encodeURIComponent(chain) + '&context=' + pre, { method: 'POST', headers: EH, body: writeWav(S.a, from, b, true) });
    if (!r.ok) throw new Error(await errOf(r));
    const out = readWav(await r.arrayBuffer());
    S.busy = ''; snap();
    commit(S.a.ch.map((dd, i) => { const src = out.ch[i % out.ch.length], o = new Float32Array(dd.length - (b - a) + src.length); o.set(dd.subarray(0, a)); o.set(src, a); o.set(dd.subarray(b), a + src.length); return o; }), S.sel ? [a, a + out.ch[0].length] : null);
    say(`Ran it through ${chain}.`, 'ok');
  } catch (e) { say(`The effects didn't run: ${e.message}`, 'bad'); }
  S.busy = ''; refreshBar(); inv('st');
}

/* =================================================== files: list, open, save */
async function loadList(force) {
  if (!force && S.files && Date.now() - S.listAt < 2500) return;
  S.listAt = Date.now();
  try { const j = await apiCall('/app/editor/files'); S.files = j.files || []; S.dir = j.dir || ''; S.listErr = null; }
  catch (e) { S.listErr = e.message; if (!S.files) S.files = []; }
  try { const j = await apiCall('/app/session'); S.chains = (j.chains || []).map(c => (typeof c === 'string' ? c : c && c.name)).filter(Boolean); } catch (e) {}
  paintState(); refreshBar();
}
async function openFile(name) {
  const tok = ++S.openTok;
  stopPlay(true);
  if ((S.files || []).some(x => x.name === name && x.size > EDITOR_MAX_BYTES)) { S.error = { name, msg: bigMsg(name) }; paintState(); refreshBar(); return false; }
  S.loading = name; S.error = null; paintState(); refreshBar();
  try {
    await new Promise(r => setTimeout(r, 0));
    const r = await fetch('/app/editor/audio?name=' + encodeURIComponent(name), { headers: EH });
    if (!r.ok) throw new Error(await errOf(r));
    const buf = await r.arrayBuffer();
    if (tok !== S.openTok) return false;
    if (buf.byteLength > EDITOR_MAX_BYTES) throw new Error(bigMsg(name));
    await new Promise(r2 => requestAnimationFrame(() => setTimeout(r2, 0)));
    const au = readWav(buf);
    if (!au.ch[0].length) throw new Error('the file is empty');
    if (au.ch[0].length / au.rate > EDITOR_MAX_SECS) throw new Error(longMsg(name));
    if (tok !== S.openTok) return false;
    setAudio(au, name);
    return true;
  } catch (e) {
    if (tok !== S.openTok) return false;
    S.loading = null; S.error = { name, msg: e.message };
    paintState(); refreshBar();
    return false;
  }
}
function setAudio(a, name) {
  S.a = a; S.name = name; S.sel = null; S.kb = null; S.cur = 0; S.undo = []; S.redo = []; S.dirty = false; S.abuf = null; S.savedCh = a ? a.ch : null;
  S.loading = null; S.error = null; S.zoomStack = []; S.vz = 1;
  buildMip(); S.start = 0; S.spp = fitSpp();
  paintState(); refreshBar(); invAll();
}
async function save(asNew, newName) {
  if (!S.a || S.busy) return false;
  const name = newName || S.name;
  S.busy = 'Saving...'; refreshBar(); inv('st');
  try {
    const r = await fetch(`/app/editor/save?name=${encodeURIComponent(name)}${asNew ? '' : '&overwrite=1'}`, { method: 'POST', headers: EH, body: writeWav(S.a) });
    const j = await r.json().catch(() => ({}));
    if (!r.ok) throw new Error(j.error || `${r.status} ${r.statusText}`);
    S.name = j.name || name; S.dirty = false; S.savedCh = S.a.ch; if (j.files) S.files = j.files;
    say(`Saved ${S.name}.`, 'ok');
    S.busy = ''; refreshBar(); inv('st');
    return true;
  } catch (e) { S.busy = ''; say(`Couldn't save: ${e.message}`, 'bad'); refreshBar(); inv('st'); return false; }
}
function renameDlg() {
  if (!S.a) return;
  askName('Rename', S.name, 'Rename', async to => {
    try { const j = await apiCall('/app/editor/rename', { name: S.name, to }); S.name = j.name || to; if (j.files) S.files = j.files; refreshBar(); }
    catch (e) { say(e.message, 'bad'); return false; }
  });
}
function saveAsDlg() {
  if (!S.a) return;
  askName('Save a copy as', S.name.replace(/\.wav$/i, '') + ' edit', 'Save', n => save(true, n).then(ok => (ok ? undefined : false)));
}
function deleteDlg() {
  if (!S.a) return;
  dialog(`Delete ${S.name}?`, h('p', { text: 'It moves to the Deleted folder inside your recordings, so you can still get it back.' }), [
    { label: 'Keep it', kind: 'ghost' },
    { label: 'Delete', kind: 'bad', run: async () => {
      try {
        const j = await apiCall('/app/editor/delete', { name: S.name });
        stopPlay(true); S.files = j.files || []; S.a = null; S.mip = null; S.name = null; S.dirty = false; S.sel = null; S.undo = []; S.redo = [];
        paintState(); refreshBar(); invAll(); say('Moved to the Deleted folder.', 'ok');
      } catch (e) { say(e.message, 'bad'); return false; }
    } },
  ]);
}
async function showFolder() {
  try { await apiCall('/app/editor/open', { name: S.name || '' }); } catch (e) { say(`Couldn't open the folder: ${e.message}`, 'bad'); }
}
async function importFile(file) {
  if (!file) return;
  if (file.size > EDITOR_MAX_BYTES) { say(bigMsg(file.name), 'bad'); return; }
  S.busy = `Importing ${file.name}...`; refreshBar(); inv('st');
  try {
    const buf = await file.arrayBuffer();
    let a;
    try { a = readWav(buf); }
    catch (e) {
      S.ctx = S.ctx || new (window.AudioContext || window.webkitAudioContext)();
      const ab = await S.ctx.decodeAudioData(buf.slice(0));
      a = { rate: ab.sampleRate, ch: Array.from({ length: ab.numberOfChannels }, (_, i) => ab.getChannelData(i).slice()), bits: 32, float: true };
    }
    if (!a.ch[0].length) throw new Error('the file is empty');
    if (a.ch[0].length / a.rate > EDITOR_MAX_SECS) throw new Error(longMsg(file.name));
    const base = file.name.replace(/\.[^.]+$/, '') + '.wav';
    const r = await fetch('/app/editor/save?name=' + encodeURIComponent(base), { method: 'POST', headers: EH, body: writeWav(a) });
    const j = await r.json().catch(() => ({}));
    if (!r.ok) throw new Error(j.error || `${r.status} ${r.statusText}`);
    if (j.files) S.files = j.files;
    stopPlay(true); S.busy = ''; ++S.openTok; setAudio(a, j.name || base);
    say(`Imported as ${S.name}.`, 'ok');
  } catch (e) { S.busy = ''; refreshBar(); inv('st'); say(`Couldn't import ${file.name}: ${e.message}`, 'bad'); }
}
// Inside Etcher this is the Windows file picker, which also works after a pick in the glass pop-up window.
// A plain browser keeps the hidden file field.
function importDlg() {
  if (typeof window.etcherPickFile !== 'function') { S.fileInput.click(); return; }
  window.etcherPickFile({ mode: 'open', title: 'Import a sound file', ext: 'wav,mp3,flac,ogg,oga,m4a,aac,aif,aiff' })
    .then(p => { if (p) importPath(p); })
    .catch(e => say(`Couldn't open the file picker: ${e.message || e}`, 'bad'));
}
async function importPath(path) {
  const base = String(path).split(/[\\/]/).pop();
  S.busy = `Importing ${base}...`; refreshBar(); inv('st');
  try {
    const j = await apiCall('/app/editor/import', { path });
    if (j.files) S.files = j.files;
    S.busy = ''; refreshBar(); inv('st');
    await openFile(j.name);
    say(`Imported as ${j.name}.`, 'ok');
  } catch (e) { S.busy = ''; refreshBar(); inv('st'); say(`Couldn't import ${base}: ${e.message}`, 'bad'); }
}

/* ------------------------------------------------------- recordings picker */
const LIST_IMPORT = '\u0001import', LIST_FOLDER = '\u0001folder';
function listNative(nb) {
  const el = S.btnClip;
  closePop(true); hideTip();
  const fs = S.files || [];
  const long = fs.reduce((m, f) => Math.max(m, f.name.length - 4), 16);
  const options = fs.map(f => ({
    value: f.name, label: f.name.replace(/\.wav$/i, ''), group: 'Recordings',
    sub: f.error ? "Can't read this file" : `${fmtLen(f.seconds || 0, 1)}  ${chanName(f.channels)}  ${sizeFmt(f.size)}`,
  }));
  options.push({ value: LIST_IMPORT, label: 'Import a sound file...', group: 'More', keep: true }, { value: LIST_FOLDER, label: 'Show recordings folder', group: 'More', keep: true });
  const empty = S.listErr ? `Can't read the list: ${S.listErr}` : 'No recordings yet. Arm a track on the Mixer and press Record, or import a file.';
  let n = null;
  const p = nb.select(el, { options, value: S.name || '', search: fs.length > 6, typed: false, ph: 'Find a recording', empty, w: clamp(long * 7.5 + 200, 320, 520) }, v => {
    S.root && S.root.focus({ preventScroll: true });
    if (v === LIST_IMPORT) guard(importDlg);
    else if (v === LIST_FOLDER) apiCall('/app/editor/open', { name: '' }).catch(e => say(e.message, 'bad'));
    else if (v && v !== S.name) guard(() => openFile(v));
  }, () => nativeGone(n));
  n = nativeShown(el, p);
}
function openList() {
  if (!S.btnClip) return;
  if (shutFor(S.btnClip)) { closePop(); return; }
  const nb = NB();
  if (nb && nb.select) {
    // Show the list once the fresh one is in, or after a short wait with what we have.
    const el = S.btnClip;
    Promise.race([loadList(true).catch(() => {}), new Promise(r => setTimeout(r, 300))]).then(() => { if (S.btnClip === el && !NPOP) listNative(nb); });
    return;
  }
  loadList(true);
  const box = h('div', { style: 'min-width:300px' });
  const fillList = () => {
    box.replaceChildren();
    const fs = S.files || [];
    if (fs.length > 6) {
      const f = h('input', { class: 'ce-in', placeholder: 'Find a recording', 'aria-label': 'Find a recording', spellcheck: 'false' });
      f.addEventListener('input', () => { const v = f.value.trim().toLowerCase(); list.querySelectorAll('.ce-fi').forEach(b => { b.hidden = v && !b.dataset.n.includes(v); }); });
      f.addEventListener('keydown', e => { if (e.key === 'ArrowDown') { e.preventDefault(); list.querySelector('.ce-fi:not([hidden])')?.focus(); } });
      box.append(f);
    }
    const list = h('div', { class: 'ce-fl' });
    if (!fs.length) list.append(h('div', { class: 'ce-none', text: S.listErr ? `Can't read the list: ${S.listErr}` : 'No recordings yet. Arm a track on the Mixer and press Record, or import a file.' }));
    for (const f of fs) {
      const b = h('button', { type: 'button', class: 'ce-mi ce-fi' + (f.name === S.name ? ' cur' : ''), role: 'menuitem', 'data-n': f.name.toLowerCase(), title: f.name },
        h('b', { text: f.name.replace(/\.wav$/i, '') }),
        h('small', { text: f.error ? "Can't read this file" : `${fmtLen(f.seconds || 0, 1)}  ${chanName(f.channels)}  ${sizeFmt(f.size)}`.replace(/^(\d+\.\d+) s/, (m, s) => m) }));
      b.onclick = () => { closePop(); S.root.focus({ preventScroll: true }); if (f.name !== S.name) guard(() => openFile(f.name)); };
      list.append(b);
    }
    box.append(list, h('div', { class: 'ce-ms' }));
    const imp = h('button', { type: 'button', class: 'ce-mi', role: 'menuitem' }, ico('imp'), h('span', { class: 'ce-lb', text: 'Import a sound file...' }));
    imp.onclick = () => { closePop(); guard(importDlg); };
    const fol = h('button', { type: 'button', class: 'ce-mi', role: 'menuitem' }, ico('folder'), h('span', { class: 'ce-lb', text: 'Show recordings folder' }));
    fol.onclick = () => { closePop(); apiCall('/app/editor/open', { name: '' }).catch(e => say(e.message, 'bad')); };
    box.append(imp, fol);
    const cur = list.querySelector('.cur'); if (cur) setTimeout(() => cur.scrollIntoView({ block: 'nearest' }), 0);
  };
  fillList();
  openPop(S.btnClip, box);
  // refresh the rows once the fresh list arrives
  loadList(true).then(() => { if (POP && POP.anchor === S.btnClip) { const y = box.querySelector('.ce-fl')?.scrollTop || 0; fillList(); const l = box.querySelector('.ce-fl'); if (l) l.scrollTop = y; } });
}
function fxMenu(anchor) {
  apiCall('/app/session').then(j => { S.chains = (j.chains || []).map(c => (typeof c === 'string' ? c : c && c.name)).filter(Boolean); }).catch(() => {});
  const items = S.chains.length
    ? [{ head: S.sel ? 'Run the selection through' : 'Run the whole recording through' }, ...S.chains.map(c => ({ label: c, ic: 'fx', run: () => applyChain(c) }))]
    : [{ head: 'Effect chains' }, { label: 'No effect chains yet', ic: 'fx', en: () => false, run() {} }];
  openMenu(anchor, items);
}

/* ============================================================ the toolbar */
const A = {
  save:    { label: () => 'Save', ic: () => 'save', tip: 'Save the edits over this recording', key: 'Ctrl+S', en: () => !!S.a && S.dirty && !S.busy, run: () => save(false) },
  saveas:  { label: () => 'Save a copy as...', ic: () => 'save', tip: 'Save as a new file', key: 'Ctrl+Shift+S', en: has, run: saveAsDlg },
  import:  { label: () => 'Import a sound file...', ic: () => 'imp', tip: 'Bring in a sound file (WAV, MP3, FLAC and more)', en: () => !S.busy, run: () => guard(importDlg) },
  rename:  { label: () => 'Rename...', ic: () => 'pen', tip: 'Rename this recording', en: has, run: renameDlg },
  folder:  { label: () => 'Show in folder', ic: () => 'folder', tip: 'Show this recording in its folder', en: () => true, run: showFolder },
  delete:  { label: () => 'Delete recording...', ic: () => 'trash', tip: 'Move this recording to the Deleted folder', en: has, run: deleteDlg, bad: true },
  play:    { label: () => (S.src ? 'Pause' : 'Play'), ic: () => (S.src ? 'pause' : 'play'), tip: 'Plays the selection, or from the cursor', key: 'Space', en: has, run: playToggle, on: () => !!S.src },
  stop:    { label: () => 'Stop', ic: () => 'stop', tip: 'Stop and go back to the start of the selection', key: 'Esc', en: has, run: stopBtn },
  loop:    { label: () => 'Loop', ic: () => 'loop', tip: 'Repeat the selection (or the whole recording)', key: 'Shift+Space', en: () => !!S.a, run: toggleLoop, on: () => S.loop },
  follow:  { label: () => 'Follow playhead', ic: () => 'follow', tip: 'Scroll along while it plays', key: 'Ctrl+Shift+F', en: () => !!S.a, run: toggleFollow, on: () => S.follow },
  undo:    { label: () => 'Undo', ic: () => 'undo', tip: 'Undo the last edit', key: 'Ctrl+Z', en: () => !!S.a && S.undo.length > 0 && !S.busy, run: () => EDIT.undo() },
  redo:    { label: () => 'Redo', ic: () => 'redo', tip: 'Redo what you undid', key: 'Ctrl+Y', en: () => !!S.a && S.redo.length > 0 && !S.busy, run: () => EDIT.redo() },
  cut:     { label: () => 'Cut', ic: () => 'cut', tip: 'Cut the selection (keeps it for Paste)', key: 'Ctrl+X', en: hasSel, run: () => EDIT.cut() },
  copy:    { label: () => 'Copy', ic: () => 'copy', tip: 'Copy the selection', key: 'Ctrl+C', en: hasSel, run: () => EDIT.copy() },
  paste:   { label: () => 'Paste', ic: () => 'paste', tip: 'Paste at the cursor, or over the selection', key: 'Ctrl+V', en: () => !!S.a && !!S.clip && !S.busy, run: () => EDIT.paste() },
  del:     { label: () => 'Delete selection', ic: () => 'del', tip: 'Remove the selection and close the gap', key: 'Delete', en: hasSel, run: () => EDIT.del() },
  trim:    { label: () => 'Trim to selection', ic: () => 'trim', tip: 'Keep only the selection', key: 'Ctrl+T', en: hasSel, run: () => EDIT.trim() },
  silence: { label: () => 'Silence', ic: () => 'silence', tip: 'Make the selection (or everything) silent', key: 'Ctrl+L', en: has, run: () => EDIT.silence() },
  selall:  { label: () => 'Select all', ic: () => 'all', tip: 'Select the whole recording', key: 'Ctrl+A', en: has, run: selectAll },
  fadein:  { label: () => 'Fade in', ic: () => 'fadein', tip: 'Fade in over the selection (or the whole recording)', en: has, run: () => EDIT.fadein() },
  fadeout: { label: () => 'Fade out', ic: () => 'fadeout', tip: 'Fade out over the selection (or the whole recording)', en: has, run: () => EDIT.fadeout() },
  gain:    { label: () => 'Louder or quieter...', ic: () => 'gain', tip: 'Change the volume by a number of dB', en: has, run: () => EDIT.gain() },
  norm:    { label: () => 'Normalize', ic: () => 'norm', tip: 'Raise the loudest point to nearly full volume', en: has, run: () => EDIT.normalize() },
  reverse: { label: () => 'Reverse', ic: () => 'reverse', tip: 'Play the selection (or everything) backwards', en: has, run: () => EDIT.reverse() },
  fx:      { label: () => 'Effect chain...', ic: () => 'fx', tip: 'Run the selection (or everything) through an effect chain', en: has, run: null },
  zin:     { label: () => 'Zoom in', ic: () => 'zin', tip: 'Zoom in around the cursor', key: 'Ctrl+1', en: () => !!S.a, run: () => zoomAt(0.5, curX(), true) },
  zout:    { label: () => 'Zoom out', ic: () => 'zout', tip: 'Zoom out', key: 'Ctrl+3', en: () => !!S.a, run: () => zoomAt(2, curX(), true) },
  zsel:    { label: () => 'Zoom to selection', ic: () => 'zsel', tip: 'Fill the view with the selection', key: 'Z', en: () => !!S.a && !!S.sel, run: zoomSel },
  zprev:   { label: () => 'Previous zoom', ic: () => 'zprev', tip: 'Go back to the zoom before this one', key: 'X', en: () => !!S.a && S.zoomStack.length > 0, run: zoomPrev },
  fit:     { label: () => 'Fit whole recording', ic: () => 'fit', tip: 'Zoom out to see everything', key: 'F', en: () => !!S.a, run: () => fitView(true) },
  lanes:   { label: () => 'Stereo lanes', ic: () => 'lanes', tip: 'Show the channels in separate lanes or merged', en: () => !!S.a && S.a.ch.length > 1, run: () => { S.lanes = !S.lanes; S.ovKey = ''; invAll(); refreshBar(); }, on: () => S.lanes },
  motion:  { label: () => 'Animate pop-ups', ic: () => 'motion', tip: 'Fade and slide when menus and dialogs open', en: () => true, run: () => { S.motion = !S.motion; store.set('motion', S.motion ? '1' : '0'); S.root.classList.toggle('ce-nomotion', !S.motion); refreshBar(); }, on: () => S.motion },
};
function curX() { const w = waveW(), x = (S.sel ? S.sel[0] : S.cur) - S.start; const px = x / S.spp; return px >= 0 && px <= w ? px : w / 2; }
const asItem = id => { const a = A[id]; return { label: a.label(), ic: a.ic(), key: a.key, en: a.en, on: a.on ? a.on() : false, bad: a.bad, run: id === 'fx' ? () => fxMenu(S.btnMore || S.root) : a.run }; };

function fire(id, el) {
  const a = A[id];
  if (a.en && !a.en()) return;
  closePop(true);
  if (id === 'fx') { fxMenu(el); return; }
  a.run();
}
function ib(id, extra = '') {
  const a = A[id];
  const el = h('button', { type: 'button', class: 'ce-b ' + extra, 'aria-label': a.label() });
  el.onclick = () => fire(id, el);
  el.addEventListener('mousedown', e => e.preventDefault());
  S.btns.push({ el, id });
  tipOn(el, a.label(), a.key, a.tip);
  return el;
}
function dd(label, ic, ids, cls = '') {
  const el = h('button', { type: 'button', class: 'ce-b tb ' + cls, 'aria-haspopup': 'menu', 'aria-expanded': 'false', 'aria-label': label }, ico(ic), h('span', { class: 'ce-lb', text: label }), ico('chev'));
  el.onclick = () => { if (shutFor(el)) { closePop(); return; } openMenu(el, ids.map(i => (i === '-' ? { sep: true } : id2item(i, el)))); };
  el.addEventListener('mousedown', e => e.preventDefault());
  tipOn(el, label, '', null);
  return el;
}
const id2item = (id, anchor) => { const it = asItem(id); if (id === 'fx') it.run = () => setTimeout(() => fxMenu(anchor), 0); return it; };
const TIERS = ['wide', 'mid', 'narrow', 'small', 'tiny', 'micro'];
function sizeOf(w) { return w >= 1180 ? 'wide' : w >= 940 ? 'mid' : w >= 740 ? 'narrow' : w >= 560 ? 'small' : 'tiny'; }
// start from the tier the width suggests, then step down until the toolbar really fits on one row
function fitBar(w) {
  let i = TIERS.indexOf(sizeOf(w));
  for (;;) {
    const sz = TIERS[i];
    if (sz !== S.size) { S.size = sz; S.root.dataset.size = sz; closePop(true); buildBar(); }
    // fits on one row, and the recording button shows its whole label or has room for the word "Recordings"
    const lb = S.btnClip.querySelector('.ce-lb');
    if (i >= TIERS.length - 1 || (S.bar.scrollWidth <= S.bar.clientWidth + 1 && (lb.scrollWidth <= lb.clientWidth + 1 || S.btnClip.offsetWidth >= 140))) break;
    i++;
  }
  // narrower still: with nothing open, the button says the shorter "Pick one" rather than a cut word
  if (S.short) { S.short = false; refreshBar(); }
  const lb = S.btnClip.querySelector('.ce-lb');
  if (!S.name && !S.loading && lb.scrollWidth > lb.clientWidth + 1) { S.short = true; refreshBar(); }
}
function buildBar() {
  const bar = S.bar, sz = S.size, rk = TIERS.indexOf(sz);
  bar.replaceChildren(); S.btns = [];
  const grp = (...k) => h('div', { class: 'ce-grp' }, ...k);
  const sep = () => h('div', { class: 'ce-sep' });
  // the recording
  const clip = h('button', { type: 'button', class: 'ce-b tb ce-clip', 'aria-haspopup': 'menu', 'aria-expanded': 'false' }, ico('wave'), h('span', { class: 'ce-lb', text: rk >= 4 ? 'Recordings' : 'Pick a recording' }), h('span', { class: 'ce-dot', hidden: true }), ico('chev'));
  clip.onclick = openList; clip.addEventListener('mousedown', e => e.preventDefault());
  tipOn(clip, 'Recordings', 'Ctrl+O', 'Pick a recording to edit');
  S.btnClip = clip;
  bar.append(grp(clip, ib('save', 'sv')), sep());
  bar.append(grp(ib('play', 'pl'), ib('stop'), ib('loop'), rk >= 3 ? null : ib('follow')));
  if (rk < 5) bar.append(sep(), grp(ib('undo'), ib('redo')));
  // edit and process groups turn into drop-downs when the box gets narrow
  if (rk <= 1) bar.append(sep(), grp(ib('cut'), ib('copy'), ib('paste'), ib('del'), ib('trim'), ib('silence')));
  else bar.append(sep(), grp(dd('Edit', 'cut', ['selall', 'cut', 'copy', 'paste', 'del', 'trim', 'silence'])));
  if (rk === 0) bar.append(sep(), grp(ib('fadein'), ib('fadeout'), ib('gain'), ib('norm'), ib('reverse'), ib('fx')));
  else bar.append(sep(), grp(dd('Process', 'gain', ['fadein', 'fadeout', 'gain', 'norm', 'reverse', '-', 'fx'])));
  bar.append(h('div', { class: 'ce-sp' }));
  if (rk <= 2) bar.append(grp(ib('zin'), ib('zout'), ib('zsel'), ib('zprev'), ib('fit'), ib('lanes')), sep());
  const more = h('button', { type: 'button', class: 'ce-b', 'aria-haspopup': 'menu', 'aria-expanded': 'false', 'aria-label': 'More' }, ico('more'));
  more.onclick = () => {
    if (shutFor(more)) { closePop(); return; }
    const it = ids => ids.map(i => (i === '-' ? { sep: true } : asItem(i)));
    const items = [];
    if (rk >= 5) items.push(...it(['undo', 'redo']), { sep: true });
    if (rk >= 3) items.push({ head: 'View' }, ...it(['zin', 'zout', 'zsel', 'zprev', 'fit', 'lanes']), { sep: true });
    if (rk >= 3) items.push(...it(['follow']), { sep: true });
    items.push(...it(['saveas', 'rename', 'import', 'folder', 'delete']), { sep: true }, ...it(['motion']));
    openMenu(more, items, { align: 'right' });
  };
  more.addEventListener('mousedown', e => e.preventDefault());
  tipOn(more, 'More', '', 'Save as, rename, import, folder and settings');
  S.btnMore = more;
  bar.append(grp(more));
  refreshBar();
}
let transportState;
function refreshBar() {
  const state = JSON.stringify([S.name, !!S.src]);
  if (transportState !== state) {
    transportState = state;
    dispatchEvent(new Event('etcher:clip-playback'));
  }
  if (!S.bar) return;
  for (const { el, id } of S.btns) {
    const a = A[id], en = a.en ? a.en() : true;
    el.setAttribute('aria-disabled', en ? 'false' : 'true');
    el.classList.toggle('on', !!(a.on && a.on()));
    const nic = a.ic();
    if (el.dataset.ic !== nic) { el.dataset.ic = nic; el.replaceChildren(ico(nic)); }
    el.setAttribute('aria-label', a.label());
    if (el.dataset.tip !== a.label()) { el.dataset.tip = a.label(); if (tipFor === el && tipEl) showTip(el); }
    if (id === 'save') el.classList.toggle('pri', S.dirty && !!S.a);
    if (id === 'play') el.setAttribute('aria-pressed', S.src ? 'true' : 'false');
  }
  if (S.btnClip) {
    const lb = S.btnClip.querySelector('.ce-lb'), dot = S.btnClip.querySelector('.ce-dot');
    // the narrow toolbars have room for one word, so the empty label shortens instead of cutting off
    const t = S.loading ? 'Opening ' + S.loading.replace(/\.wav$/i, '') : S.name ? S.name.replace(/\.wav$/i, '') : TIERS.indexOf(S.size) >= 4 ? (S.short ? 'Pick one' : 'Recordings') : 'Pick a recording';
    if (lb.textContent !== t) lb.textContent = t;
    S.btnClip.title = '';
    dot.hidden = !(S.dirty && S.a);
  }
}

/* ========================================================== state overlays */
function paintState() {
  const el = S.state; if (!el) return;
  const dis = !S.a;
  S.ovCard && S.ovCard.classList.toggle('ce-off', dis);
  if (S.a && !S.loading && !S.error) { el.hidden = true; return; }
  el.hidden = false; el.replaceChildren();
  const btn = (txt, run, cls = '') => { const b = h('button', { type: 'button', class: 'ce-b tb ' + cls, text: txt }); b.onclick = run; return b; };
  if (S.loading) {
    el.append(h('div', { class: 'ce-spin', role: 'progressbar', 'aria-label': 'Opening' }), h('b', { text: `Opening ${S.loading.replace(/\.wav$/i, '')}` }), h('p', { text: 'Reading the sound. Long takes can take a few seconds.' }));
  } else if (S.error) {
    el.append(h('div', { class: 'ce-big bad' }, ico('warn')), h('b', { text: `Couldn't open ${S.error.name.replace(/\.wav$/i, '')}` }), h('p', { text: `${S.error.msg}. Try again, or pick a different recording.` }),
      h('div', { class: 'ce-acts' }, btn('Try again', () => openFile(S.error.name), 'pri'), btn('Pick another', openList)));
  } else if (S.listErr && !(S.files && S.files.length)) {
    el.append(h('div', { class: 'ce-big bad' }, ico('warn')), h('b', { text: "Can't reach the recordings" }), h('p', { text: `${S.listErr}. Check that Etcher is still running, then try again.` }),
      h('div', { class: 'ce-acts' }, btn('Try again', () => loadList(true), 'pri')));
  } else if (S.files && !S.files.length) {
    el.append(h('div', { class: 'ce-big' }, ico('wave')), h('b', { text: 'No recordings yet' }), h('p', { text: 'Arm a track on the Mixer and press Record, or drop a sound file here to edit it.' }),
      h('div', { class: 'ce-acts' }, btn('Import a sound file', () => importDlg(), 'pri')));
  } else if (S.files) {
    el.append(h('div', { class: 'ce-big' }, ico('wave')), h('b', { text: 'Pick a recording' }), h('p', { text: 'Choose a take from the list, or drop a sound file here.' }),
      h('div', { class: 'ce-acts' }, btn('Choose recording', openList, 'pri'), btn('Import a sound file', () => importDlg())));
  } else {
    el.append(h('div', { class: 'ce-spin', role: 'progressbar', 'aria-label': 'Loading' }), h('b', { text: 'Loading recordings' }));
  }
}

/* ============================================================== shortcuts */
function kbMove(delta, extend, to) {
  if (!S.a) return;
  const L0 = len();
  if (extend) {
    if (!S.kb) S.kb = S.sel ? { a: S.sel[0], h: S.sel[1] } : { a: S.cur, h: S.cur };
    S.kb.h = clamp(to != null ? to : S.kb.h + delta, 0, L0);
    S.sel = S.kb.a === S.kb.h ? null : [Math.min(S.kb.a, S.kb.h), Math.max(S.kb.a, S.kb.h)];
    S.cur = S.kb.h; ensureVisible(S.cur);
  } else {
    if (S.sel && to == null) S.cur = delta < 0 ? S.sel[0] : S.sel[1];
    else S.cur = clamp(to != null ? to : S.cur + delta, 0, L0);
    S.sel = null; S.kb = null; ensureVisible(S.cur);
    if (S.src) startPlay();
  }
  invAll(); refreshBar();
}
function onKey(e) {
  if (!S.shown || e.defaultPrevented) return;
  const t = e.target;
  if (t.closest && t.closest('input,textarea,select,[contenteditable]')) return;
  const onBtn = t.tagName === 'BUTTON';
  const k = e.key, kl = k.length === 1 ? k.toLowerCase() : k, c = e.ctrlKey || e.metaKey;
  const go = f => { e.preventDefault(); e.stopPropagation(); f(); };
  if (c && kl === 'o') return go(openList);
  if (c && kl === 'i') return go(() => guard(importDlg));
  if (!S.a || S.busy) {
    // Nothing loaded (or busy): plain editor keys must not fall through to the track shortcuts behind this tab.
    if (!c && !e.altKey && (k === ' ' || k === 'Delete' || k === 'Backspace' || k === 'Escape' || k === 'Home' || k === 'End' || k.startsWith('Arrow') || kl === '+' || kl === '=' || kl === '-' || kl === 'z' || kl === 'x' || kl === 'f')) e.stopPropagation();
    return;
  }
  const step = Math.max(1, Math.round(S.spp * 10));
  if (k === ' ') { if (onBtn) return; return go(e.shiftKey ? playLoop : playToggle); }
  if (c && kl === 'z') return go(e.shiftKey ? EDIT.redo : EDIT.undo);
  if (c && kl === 'y') return go(EDIT.redo);
  if (c && kl === 'a') return go(selectAll);
  if (c && kl === 'x') return go(() => S.sel && EDIT.cut());
  if (c && kl === 'c') return go(() => S.sel && EDIT.copy());
  if (c && kl === 'v') return go(() => S.clip && EDIT.paste());
  if (c && kl === 's') return go(() => (e.shiftKey ? saveAsDlg() : S.dirty && save(false)));
  if (c && kl === 't') return go(() => S.sel && EDIT.trim());
  if (c && kl === 'l') return go(EDIT.silence);
  if (c && e.shiftKey && kl === 'f') return go(toggleFollow);
  if (c && kl === 'e') return go(zoomSel);
  if (c && kl === 'f') return go(() => fitView(true));
  if (c && (kl === '1' || kl === '+' || kl === '=')) return go(() => zoomAt(0.5, curX(), true));
  if (c && (kl === '3' || kl === '-')) return go(() => zoomAt(2, curX(), true));
  if (c || e.altKey) return;
  if (k === 'Delete' || k === 'Backspace') return go(() => S.sel && EDIT.del());
  if (k === 'Escape') return go(() => { if (S.src) stopBtn(); else if (S.sel) { S.sel = null; S.kb = null; invAll(); refreshBar(); } });
  if (k === 'Home') return go(() => kbMove(0, e.shiftKey, 0) || (S.start = 0, inv('wave', 'ruler', 'ov')));
  if (k === 'End') return go(() => { kbMove(0, e.shiftKey, len()); S.start = maxStart(); inv('wave', 'ruler', 'ov'); });
  if (onBtn) return;
  if (k === 'ArrowLeft') return go(() => kbMove(-step, e.shiftKey));
  if (k === 'ArrowRight') return go(() => kbMove(step, e.shiftKey));
  if (kl === '+' || kl === '=') return go(() => zoomAt(0.5, curX(), true));
  if (kl === '-') return go(() => zoomAt(2, curX(), true));
  if (kl === 'z') return go(zoomSel);
  if (kl === 'x') return go(zoomPrev);
  if (kl === 'f') return go(() => fitView(true));
}

/* ================================================================== mount */
function build() {
  const root = h('div', { class: 'ce-root' + nm(), tabindex: '0', role: 'application', 'aria-label': 'Clip editor' });
  const bar = h('div', { class: 'ce-bar', role: 'toolbar', 'aria-label': 'Clip editor tools' });
  const rul = h('canvas', { class: 'ce-cv', 'aria-hidden': 'true' }), wave = h('canvas', { class: 'ce-cv', 'aria-hidden': 'true' });
  const over = h('canvas', { class: 'ce-cv', 'aria-label': 'Waveform. Drag to select, click to place the cursor.', role: 'img' });
  const state = h('div', { class: 'ce-state' });
  const rw = h('div', { class: 'ce-rw' }, rul), ww = h('div', { class: 'ce-ww' }, wave, over);
  const main = h('div', { class: 'ce-card ce-main' }, h('div', { class: 'ce-card-in' }, rw, ww, state));
  const ovc = h('canvas', { class: 'ce-cv', 'aria-label': 'Overview. Drag the frame to scroll, drag its ends to zoom.', role: 'img' });
  const ovCard = h('div', { class: 'ce-card ce-ov' }, h('div', { class: 'ce-card-in' }, ovc));
  const stage = h('div', { class: 'ce-stage' }, main, ovCard);
  // status line
  const f = (lab, cls = '') => { const v = h('b', { text: '0:00.000' }), el = h('span', { class: 'ce-f ' + cls }, h('small', { text: lab }), v); return [el, v]; };
  const [fCur, vCur] = f('Cursor'), [fS, vS] = f('Start'), [fE, vE] = f('End'), [fL, vL] = f('Length'), [fM, vM] = f('Mouse', 'ce-opt'), [fZ, vZ] = f('Zoom', 'ce-opt'), [fV, vV] = f('Height', 'ce-opt2');
  const cFmt = h('span', { class: 'ce-chip ce-opt', hidden: true }), cDirty = h('span', { class: 'ce-chip warn', text: 'Not saved', hidden: true });
  const cBusyT = h('span'), cBusy = h('span', { class: 'ce-chip ac', hidden: true }, h('span', { class: 'ce-spin sm' }), cBusyT);
  const st = h('div', { class: 'ce-st' }, fCur, fS, fE, fL, h('span', { class: 'ce-sp' }), fM, fV, fZ, cBusy, cDirty, cFmt);
  const drop = h('div', { class: 'ce-drop', hidden: true, text: 'Drop a sound file to import it' });
  const fileInput = h('input', { type: 'file', accept: 'audio/*,.wav,.mp3,.flac,.ogg,.oga,.m4a,.aac,.aif,.aiff', hidden: true }); // matches EXTS in src/clips.rs
  root.append(bar, stage, st, drop, fileInput);
  Object.assign(S, { root, bar, rul, wave, over, ovc, ovCard, state, stage, fileInput, drop, st: { fCur, vCur, fS, vS, fE, vE, fL, vL, fM, vM, fZ, vZ, fV, vV, cFmt, cDirty, cBusy, cBusyT } });
  tipOn(rul, 'Time ruler', '', 'Click to place the cursor. Drag up or down to zoom, left or right to scroll. Wheel zooms.', 900);
  tipOn(ovc, 'Overview', '', 'Drag the frame to scroll. Drag its ends to zoom. Double-click to fit.', 900);
  tipOn(fL, 'Selection length', '', null, 600); tipOn(fM, 'Time under the mouse', '', null, 600); tipOn(fZ, 'Zoom: samples per pixel', '', 'Alt + wheel changes the height of the waveform.', 600);
  tipOn(cFmt, 'Sample rate, channels, bit depth and length', '', null, 600);
  // wiring
  wireWave(); wireRuler(); wireOverview(); wireWheel();
  root.addEventListener('keydown', onKey);
  root.addEventListener('pointerdown', e => { if (!e.target.closest('button,input')) root.focus({ preventScroll: true }); });
  root.addEventListener('pointerover', e => {
    const el = e.target.closest && e.target.closest('[data-tip]');
    if (el === tipFor) return;
    hideTip(); tipFor = el;
    if (el && !S.drag) tipTimer = setTimeout(() => showTip(el), +el.dataset.wait || 450);
  });
  root.addEventListener('pointerleave', hideTip);
  root.addEventListener('pointerdown', hideTip);
  root.addEventListener('focusin', e => { if (e.target.matches && e.target.matches('[data-tip]:focus-visible')) { clearTimeout(tipTimer); tipFor = e.target; showTip(e.target); } });
  root.addEventListener('focusout', hideTip);
  fileInput.addEventListener('change', e => { const fl = e.target.files[0]; e.target.value = ''; if (fl) importFile(fl); });
  let dz = 0;
  const hasFiles = e => e.dataTransfer && [...e.dataTransfer.types].includes('Files');
  root.addEventListener('dragenter', e => { if (hasFiles(e)) { dz++; drop.hidden = false; animateIn(drop); } });
  root.addEventListener('dragover', e => { if (hasFiles(e)) e.preventDefault(); });
  root.addEventListener('dragleave', e => { if (hasFiles(e) && --dz <= 0) { dz = 0; drop.classList.remove('in'); drop.hidden = true; } });
  root.addEventListener('drop', e => {
    if (!hasFiles(e)) return;
    e.preventDefault(); dz = 0; drop.classList.remove('in'); drop.hidden = true;
    const fl = e.dataTransfer.files[0];
    if (e.dataTransfer.files.length > 1) say('Only the first file was imported. Drop them one at a time.', 'info');
    if (fl) guard(() => importFile(fl));
  });
  const ro = new ResizeObserver(() => onResize());
  ro.observe(root); S.ro = ro;
  new ResizeObserver(() => { if (S.a && S.shown) { const was = S.fitted; clampView(); if (was) { S.spp = fitSpp(); S.start = 0; } S.fitted = isFit(); invAll(); } }).observe(over);
  buildBar(); paintState();
}
function onResize() {
  if (!S.root || !S.shown) return;
  const w = S.root.clientWidth, hh = S.root.clientHeight, hs = hh < 300 ? 'short' : 'tall';
  S.root.dataset.h = hs;
  if (w !== S.lastW || !S.size) { S.lastW = w; fitBar(w); }
  invAll();
}
function mount(host) {
  if (!host || !host.appendChild) throw new Error('ClipEditor.mount needs an element');
  if (!document.getElementById('ce-style')) document.head.append(h('style', { id: 'ce-style', text: CSS }));
  if (!S.root) build();
  if (S.host !== host) { S.host = host; host.append(S.root); }
  S.mounted = true;
  if (S.shown === false && host.offsetParent !== null) show();
  else if (!S.shown) show();
  return api;
}
function show() {
  if (!S.mounted) return;
  S.root.hidden = false; S.shown = true;
  S.size = ''; onResize();
  S.fitted = isFit();
  loadList(false).then(() => {
    const want = S.wantName; S.wantName = null;
    if (want) { openFile(want); return; }
  });
  paintState(); invAll();
}
function hide() {
  if (!S.mounted) return;
  stopPlay(true); closePop(true); hideTip();
  S.shown = false; S.root.hidden = true; refreshBar();
}
function open(name) {
  return new Promise(resolve => {
    if (!S.mounted) { S.wantName = name || null; return resolve(false); }
    const go = async () => {
      let n = name;
      if (!n) { await loadList(true); const f = (S.files || []).find(x => !x.error); n = f && f.name; }
      if (!n) return resolve(false);
      S.autoOpened = true;
      const ok = await openFile(n);
      const ae = document.activeElement;
      if (S.shown && (!ae || ae === document.body || ae.tagName === 'BUTTON')) S.root.focus({ preventScroll: true });
      resolve(ok);
    };
    if (name && name === S.name && S.a) return resolve(true);
    guard(go, () => resolve(false));
  });
}
addEventListener('beforeunload', e => { if (S.dirty) { e.preventDefault(); e.returnValue = ''; } });
window.addEventListener('pointerdown', e => { if (POP && !POP.el.contains(e.target)) { /* handled by the pop-up itself */ } }, true);

const api = {
  mount, open, show, hide, playToggle, stop: stopBtn,
  get playing() { return !!S.src; },
  refresh: () => loadList(true),
  get active() { return S.mounted && S.shown; },
  get dirty() { return S.dirty; },
  get name() { return S.name; },
};
window.ClipEditor = api;
})();
