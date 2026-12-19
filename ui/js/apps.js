'use strict';
// The Apps pop-over: per-app and per-device volume.
/* ================================================================ app volumes */
const MX = { tab: 'render', all: false, data: null };
(function bindTab() { seg($('#mxTab'), MX.tab, t => { MX.tab = t; bindTab(); paintApps(); }); })();
$('#mxMore').onclick = () => { MX.all = !MX.all; paintApps(); };
const sendApp = throttleBy((dev, key) => dev + '|' + key, (dev, key, volume) => api('/app/mixer/app', { device: dev, key, volume }).catch(e => toast(e.message, 'bad')), 60);
const sendDev = throttleBy(dev => dev, (dev, volume) => api('/app/mixer/device', { device: dev, volume }).catch(e => toast(e.message, 'bad')), 60);
async function loadApps() {
  try { MX.data = await api('/app/mixer'); MX.err = null; } catch (e) { MX.err = e.message; }
  paintApps();
}
function mxRow(cls) {
  const el = h('div', { class: 'mx ' + cls },
    h('div', { class: 'av' }),
    h('div', { class: 'nm' }, h('b'), h('small')),
    h('div', { class: 'fd' }, h('input', { type: 'range', min: 0, max: 100, step: 1, 'aria-label': 'Volume' }), h('div', { class: 'meter' }, h('i'))),
    h('span', { class: 'vl num' }),
    h('button', { class: 'icob', 'aria-label': 'Mute' }));
  return el;
}
function paintMx(el, { name, sub, vol, muted, peak, av, avCls, dev, key, capture }) {
  const avEl = el.children[0];
  avEl.className = 'av ' + (avCls || '');
  if (avEl._v !== av) { avEl._v = av; avEl.innerHTML = ''; avEl.append(typeof av === 'string' ? av : av.cloneNode(true)); }
  el.querySelector('.nm b').textContent = name;
  const s = el.querySelector('.nm small');
  if (s._v !== sub) { s._v = sub; s.innerHTML = ''; if (sub) s.append(...[].concat(sub)); }
  const r = el.querySelector('input');
  setRange(r, Math.round(vol * 100));
  el.querySelector('.vl').textContent = muted ? 'Muted' : r.value + '%';
  el.querySelector('.meter i').style.transform = `scaleX(${muted ? 0 : level(peak)})`;
  const m = el.querySelector('.icob');
  m.classList.toggle('off', muted);
  const ic = capture ? (muted ? 'micOff' : 'mic') : (muted ? 'mute' : 'vol');
  if (m._v !== ic) { m._v = ic; m.innerHTML = ''; m.append(icon(ic)); }
  m.setAttribute('aria-label', muted ? 'Unmute' : 'Mute'); m.dataset.tip = muted ? 'Unmute' : 'Mute';
  r.oninput = () => { el.querySelector('.vl').textContent = r.value + '%'; key ? sendApp(dev, key, r.value / 100) : sendDev(dev, r.value / 100); };
  m.onclick = () => {
    const body = key ? { device: dev, key, muted: !muted } : { device: dev, muted: !muted };
    api(key ? '/app/mixer/app' : '/app/mixer/device', body).then(loadApps).catch(e => toast(e.message, 'bad'));
  };
}
function paintApps() {
  const box = $('#mxList');
  if (MX.err && !MX.data) { box.innerHTML = ''; box.append(h('div', { class: 'card' }, empty('warn', "Couldn't read Windows' audio", MX.err))); return; }
  if (!MX.data) return;
  const devs = MX.data.devices.filter(d => d.flow === MX.tab);
  const important = d => d.default || d.apps.length || /quantum/i.test(d.name);
  const shown = MX.all ? devs : devs.filter(important);
  const hiddenN = devs.length - devs.filter(important).length;
  const more = $('#mxMore');
  more.hidden = hiddenN === 0;
  more.textContent = MX.all ? 'Show fewer devices' : `Show ${hiddenN} quiet device${hiddenN === 1 ? '' : 's'}`;
  if (!shown.length) { box.innerHTML = ''; box.append(h('div', { class: 'card' }, empty('speaker', 'No devices here', 'Windows has no devices of this kind switched on.'))); return; }
  keyed(box, shown, d => d.id, () => h('div', { class: 'card' }, mxRow('master'), h('div', { class: 'sep' }), h('div', { class: 'apps' })), (card, d) => {
    const [title, sub] = splitName(d.name);
    const subParts = [];
    if (d.default) subParts.push(h('span', { class: 'chip ac', text: 'Default' }));
    if (sub) subParts.push(h('span', { class: 'ell', text: sub }));
    paintMx(card.children[0], { name: title, sub: subParts, vol: d.volume, muted: d.muted, peak: d.peak, av: icon(d.flow === 'capture' ? 'mic' : 'speaker'), avCls: 'dev', dev: d.id, capture: d.flow === 'capture' });
    const apps = card.querySelector('.apps');
    card.querySelector('.sep').hidden = d.flow === 'capture';
    apps.hidden = d.flow === 'capture';
    if (d.flow === 'render') keyed(apps, d.apps, a => a.key, () => mxRow(''), (row, a) => {
      row.classList.toggle('quiet', !a.playing);
      paintMx(row, { name: a.name, sub: a.playing ? 'Playing' : 'Quiet', vol: a.volume, muted: a.muted, peak: a.peak, av: a.key === '#system' ? icon('vol') : initials(a.name), avCls: a.key === '#system' ? 'sys' : '', dev: d.id, key: a.key });
    });
  });
}
function empty(ic, title, text, btn) {
  return h('div', { class: 'empty' }, h('div', { class: 'ico' }, icon(ic, 'i')), h('b', { text: title }), h('p', { text }), btn || null);
}
