'use strict';
// Hover tip, pick lists, dialogs.
(() => {
  if (BUBBLE) return;
  const tip = $('#tip'); let timer = null, cur = null;
  const hide = () => {
    clearTimeout(timer); cur = null;
    tip.classList.remove('on');
  };
  document.addEventListener('mouseover', e => {
    const t = e.target.closest && e.target.closest('[data-tip]');
    if (t === cur) return;
    hide();
    if (!t) return;
    cur = t;
    timer = setTimeout(() => {
      if (!t.isConnected || !t.dataset.tip) return;
      tip.textContent = t.dataset.tip;
      const r = t.getBoundingClientRect();
      tip.style.left = '0px'; tip.style.top = '0px'; tip.classList.add('on');
      const w = tip.offsetWidth, th = tip.offsetHeight;
      let x = r.left + r.width / 2 - w / 2;
      let y = r.bottom + 8;
      if (y + th > innerHeight - 8) y = r.top - th - 8;
      tip.style.left = Math.max(8, Math.min(innerWidth - w - 8, x)) + 'px';
      tip.style.top = Math.max(8, y) + 'px';
    }, 340);
  });
  document.addEventListener('pointerdown', hide);
  document.addEventListener('scroll', hide, true);
  document.addEventListener('mouseout', e => { if (!e.relatedTarget) hide(); });
  addEventListener('blur', hide);
  window.tipHide = hide;
})();

/* custom dropdown with search */
function Select({ options, value, placeholder = 'Choose', search = false, empty = '', onChange }) {
  const btn = h('button', { class: 'sel-b', type: 'button' }, h('span'), icon('chev'));
  let val = value, opts = options;
  const paint = () => {
    const o = opts.find(o => o.value === val), sp = btn.querySelector('span'), t = o ? o.label : (val || placeholder);
    if (sp.textContent !== t) sp.textContent = t;
    btn.classList.toggle('ph', !o && !val);
  };
  // A narrow strip cuts the name short, so the full name shows as a tip when it does.
  btn.addEventListener('pointerover', () => {
    const s = btn.querySelector('span');
    if (s.scrollWidth > s.clientWidth + 1) btn.dataset.tip = s.textContent; else delete btn.dataset.tip;
  });
  btn.set = (v) => { if (v !== val) { val = v; paint(); } };
  btn.setOptions = (o) => { opts = o; paint(); };
  btn.get = () => val;
  btn.addEventListener('click', () => {
    const r = btn.getBoundingClientRect();
    if (NP.on) {
      if (npJustClosed(btn)) return;
      npOpen('select', btn, { options: opts.map(o => ({ value: o.value, label: String(o.label), sub: o.sub || '', group: o.group || '' })), value: val, search, empty, w: Math.max(r.width, 280) },
        { onPick: (_, v) => { val = v; paint(); btn.focus(); onChange && onChange(v); } });
      return;
    }
    const menu = h('div', { class: 'glass menu', role: 'listbox' });
    const scrim = h('div', { class: 'selscrim' });
    const close = () => { fadeOut(menu); scrim.remove(); removeEventListener('resize', close); btn.focus(); };
    const choose = (v) => { val = v; paint(); close(); onChange && onChange(v); };
    const sb = selBuild(menu, opts, val, search, choose, close, empty), q = sb.q, buttons = sb.buttons();
    scrim.onclick = close;
    document.body.append(scrim, menu);
    const w = Math.max(r.width, 280);
    menu.style.width = Math.min(w, innerWidth - 32) + 'px';
    menu.style.left = Math.max(8, Math.min(r.left, innerWidth - w - 8)) + 'px';
    const below = innerHeight - r.bottom - 12;
    if (below < 200 && r.top > below) { menu.style.bottom = (innerHeight - r.top + 6) + 'px'; menu.style.maxHeight = Math.min(320, r.top - 12) + 'px'; }
    else { menu.style.top = (r.bottom + 6) + 'px'; menu.style.maxHeight = Math.min(320, below) + 'px'; }
    addEventListener('resize', close);
    (q || buttons.find(b => b.classList.contains('on')) || buttons[0] || menu).focus();
    menu.tabIndex = -1;
  });
  paint();
  return btn;
}
// The pick list itself: search, groups, a typed app name, arrow keys. Used in place and in the pop-up window.
// `how.typed: false` drops the typed app name row, `how.ph` sets the search hint, and options marked `keep` always show, after the rest.
function selBuild(menu, opts, val, search, choose, close, empty, how = {}) {
  const hint = how.ph || 'Search or enter an app name';
  const q = search ? h('input', { class: 'in', placeholder: hint, 'aria-label': hint, spellcheck: 'false' }) : null;
  const list = h('div', { style: 'display:grid;gap:2px' });
  let act = -1, buttons = [];
  const draw = () => {
    const f = q ? q.value.trim().toLowerCase() : '';
    list.innerHTML = ''; buttons.length = 0; let group = null;
    const shown = opts.filter(o => !o.keep && (!f || o.label.toLowerCase().includes(f) || String(o.value).toLowerCase().includes(f)));
    const row = o => {
      if (o.group && o.group !== group) { group = o.group; list.append(h('div', { class: 'g', text: group })); }
      const b = h('button', { type: 'button', class: o.value === val ? 'on' : '', role: 'option' }, h('span', { text: o.label }), o.sub ? h('small', { text: o.sub }) : h('small'));
      b.onclick = () => choose(o.value);
      list.append(b); buttons.push(b);
    };
    shown.forEach(row);
    if (how.typed !== false && q && f && !shown.some(o => String(o.value).toLowerCase() === f)) {
      const typed = /\.exe$/i.test(f) ? f : f + '.exe';
      const b = h('button', { type: 'button' }, h('span', { text: `Use "${typed}"` }), h('small', { text: 'typed' }));
      b.onclick = () => choose(typed); list.append(b); buttons.push(b);
    }
    if (!buttons.length) list.append(h('div', { class: 'none', text: f || !empty ? 'Nothing matches.' : empty }));
    opts.filter(o => o.keep).forEach(row);
    act = -1;
  };
  if (q) { menu.append(q); q.addEventListener('input', draw); }
  menu.append(list); draw();
  menu.addEventListener('keydown', e => {
    if (e.key === 'Escape') { e.preventDefault(); close(); }
    else if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault(); if (!buttons.length) return;
      act = (act + (e.key === 'ArrowDown' ? 1 : -1) + buttons.length) % buttons.length;
      buttons.forEach((b, i) => b.classList.toggle('act', i === act)); buttons[act].scrollIntoView({ block: 'nearest' });
    } else if (e.key === 'Enter' && act >= 0) { e.preventDefault(); buttons[act].click(); }
  });
  return { q, buttons: () => buttons };
}
// `o.dismiss` runs when the dialog closes without one of its buttons (Escape, a click outside).
function dialog(title, body, actions, o = {}) {
  const scrim = h('div', { class: 'scrim' });
  const opener = document.activeElement;
  let dismiss = o.dismiss || null;
  const box = h('div', { class: 'glass dlg', role: 'dialog', 'aria-modal': 'true', 'aria-label': title }, h('h3', { text: title }), body);
  const acts = h('div', { class: 'acts' });
  // Faders, knobs and pick lists need their own live code, so those dialogs stay in the page.
  let np = null, mo = null;
  const native = NP.on && body && body.nodeType === 1 && !body.matches('.sel-b,.fader,.knob,canvas') && !body.querySelector('.sel-b,.fader,.knob,canvas');
  const close = () => {
    if (scrim.classList.contains('out')) return;
    fadeOut(scrim); document.removeEventListener('keydown', esc); if (mo) mo.disconnect(); if (np) { const p = np; np = null; npHide(p); }
    if (dismiss) { const f = dismiss; dismiss = null; f(); }
    // Focus goes back to whatever opened the dialog, when it is still on the page.
    if (opener && opener.isConnected && opener.focus && !$('.scrim:not(.out):not([hidden])')) opener.focus({ preventScroll: true });
  };
  // Only the dialog on top answers Escape and Tab, so stacked dialogs close one at a time.
  const top = () => { const all = $$('body > .scrim:not(.out):not([hidden])'); return all[all.length - 1] === scrim; };
  const esc = e => {
    if (!top()) return;
    if (e.key === 'Escape' && !$('.menu:not(.out)')) { e.stopPropagation(); close(); return; }
    // Enter in a one-line field presses the main button, unless the field handles Enter itself.
    if (e.key === 'Enter' && !e.defaultPrevented && !e.isComposing && e.target.tagName === 'INPUT' && box.contains(e.target) && !/^(button|checkbox|radio|range|file|color)$/.test(e.target.type) && !$('.menu:not(.out)')) {
      const p = btns.find(b => b.classList.contains('pri'));
      if (p && !p.disabled) { e.preventDefault(); p.click(); }
      return;
    }
    if (e.key === 'Tab' && !scrim.classList.contains('np')) {
      const f = $$('button:not(:disabled),input:not(:disabled),textarea,select,[tabindex]:not([tabindex="-1"])', box).filter(x => x.offsetParent);
      if (!f.length) return;
      const i = f.indexOf(document.activeElement);
      if (e.shiftKey && i <= 0) { e.preventDefault(); f[f.length - 1].focus(); }
      else if (!e.shiftKey && (i === f.length - 1 || i < 0)) { e.preventDefault(); f[0].focus(); }
    }
  };
  const btns = [];
  for (const a of actions) {
    const b = h('button', { class: `btn ${a.kind || ''}`, text: a.label });
    // A button counts as the answer from the moment it is pressed, even while its work is still running.
    // While its work runs, a second click or a held Enter does nothing, so nothing happens twice.
    b.onclick = async () => {
      if (b._busy) return;
      const was = dismiss; dismiss = null;
      b._busy = true;
      let r;
      try { r = a.run ? await a.run() : undefined; }
      catch (e) { if (scrim.isConnected) dismiss = was; toast(e.message || String(e), 'bad'); return; }
      finally { b._busy = false; }
      if (r !== false) close(); else if (scrim.isConnected) dismiss = was;
    };
    acts.append(b); btns.push(b);
  }
  box.append(acts); scrim.append(box);
  scrim.addEventListener('pointerdown', e => { if (e.target === scrim) close(); });
  document.addEventListener('keydown', esc);
  document.body.append(scrim);
  // The first field takes focus, or the main button when there is no field.
  setTimeout(() => {
    if (!scrim.isConnected || box.contains(document.activeElement)) return;
    const f = box.querySelector('input:not([type=hidden]):not(:disabled),textarea,.sel-b') || btns.find(b => b.classList.contains('pri')) || btns[btns.length - 1];
    if (f) f.focus({ preventScroll: true });
  }, 0);
  if (native) {
    scrim.classList.add('np');
    const snap = () => ({ title, body: npSnap(body), acts: actions.map(a => ({ label: a.label, kind: a.kind || '' })) });
    let st = null;
    const send = () => { st = null; if (np && NP.cur === np) npOpen('dialog', null, snap(), { update: true }); };
    setTimeout(() => {
      if (!scrim.isConnected) return;
      np = npOpen('dialog', null, snap(), { place: 'center', onPick: id => { if (btns[id]) btns[id].click(); }, onEvent: d => npDlgEvent(body, d), onClose: () => { np = null; close(); } });
      mo = new MutationObserver(() => { if (!st) st = setTimeout(send, 30); });
      mo.observe(body, { subtree: true, childList: true, attributes: true, characterData: true });
    }, 0);
  }
  return { close, box };
}


function rove(box) {
  box.addEventListener('keydown', e => {
    if (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight') return;
    const bs = $$('button:not(:disabled)', box), i = bs.indexOf(document.activeElement);
    if (i < 0) return;
    e.preventDefault();
    const n = bs[(i + (e.key === 'ArrowRight' ? 1 : bs.length - 1)) % bs.length];
    n.click(); n.focus();
  });
}
function tabs(box, attr, cur) {
  $$('button', box).forEach(b => { const on = b.dataset[attr] === cur; b.classList.toggle('on', on); b.setAttribute('aria-selected', String(on)); b.tabIndex = on ? 0 : -1; });
}
