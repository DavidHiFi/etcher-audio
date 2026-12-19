'use strict';
// Device pictures and the device pickers.
/* ---- device pictures: Windows' own icons, so Sound settings and every app show them */
const DEV_ICONS = [
  ['mmres:3004', 'Speaker'], ['mmres:3010', 'Speaker box'], ['mmres:3011', 'Headphones'], ['ddores:2013', 'Studio headphones'],
  ['ddores:2019', 'Earbuds'], ['mmres:3015', 'Headset'], ['ddores:2033', 'Earpiece'], ['mmres:3014', 'Mic'],
  ['ddores:2014', 'Desk mic'], ['mmres:3016', 'Phone'], ['mmres:3052', 'Call'], ['mmres:3012', 'Line cable'],
  ['mmres:3013', 'Digital box'], ['mmres:3018', 'Sound card'], ['mmres:3017', 'Screen'], ['ddores:2102', 'Desktop'],
  ['ddores:2109', 'TV'], ['ddores:2207', 'Game'], ['ddores:2308', 'Music'], ['ddores:2356', 'Media'],
  ['ddores:2552', 'Recording'], ['ddores:2555', 'Webcam'],
];
// A strip's own icon picks the matching Windows picture; anything else lets Etcher guess from the name.
const STRIP_DEV_ICON = {
  mic: 'mmres:3014', headphones: 'mmres:3011', speaker: 'mmres:3004', vol: 'mmres:3004', bell: 'mmres:3004',
  chat: 'mmres:3015', user: 'mmres:3015', phone: 'mmres:3016', input: 'mmres:3012', plug: 'mmres:3012',
  midi: 'mmres:3018', drum: 'mmres:3018', lines: 'mmres:3018', sliders: 'mmres:3018', music: 'ddores:2308',
  disc: 'ddores:2308', game: 'ddores:2207', globe: 'ddores:2102', video: 'ddores:2109', monitor: 'ddores:2109', radio: 'ddores:2356',
};
const devIconKey = p => { const m = /\\(mmres|ddores)\.dll,-(\d+)$/i.exec(p || ''); return m ? m[1].toLowerCase() + ':' + m[2] : ''; };
const stripDevIcon = s => STRIP_DEV_ICON[s && s.icon === 'app' ? 'monitor' : s && s.icon] || '';
// The same guess Etcher makes from a name, so the editor opens on the right picture.
function guessDevIcon(kind, name) {
  const n = (name || '').toLowerCase(), has = w => w.some(x => n.includes(x));
  if (has(['desktop', 'system', 'windows', 'visual'])) return 'ddores:2102';
  if (has(['discord', 'chat', 'voice', 'call', 'halocord', 'teams', 'zoom'])) return 'mmres:3015';
  if (has(['game'])) return 'ddores:2207';
  if (has(['music', 'spotify', 'dopamine', 'tidal', 'song'])) return 'ddores:2308';
  if (has(['browser', 'youtube', 'video', 'movie', 'chrome', 'firefox'])) return 'ddores:2109';
  if (has(['obs', 'record', 'stream', 'capture'])) return 'ddores:2552';
  if (has(['soundboard', 'sfx', 'alert', 'board'])) return 'mmres:3018';
  if (has(['mic'])) return 'mmres:3014';
  if (has(['headphone', 'monitor'])) return 'mmres:3011';
  return kind === 'input' ? 'mmres:3014' : 'mmres:3004';
}
// Pictures come over once as data, so the pop-up copy of a dialog shows them too.
const DEV_PICS = {};
function devPic(key) {
  if (!DEV_PICS[key]) DEV_PICS[key] = fetch('/app/vdev/icon?i=' + encodeURIComponent(key))
    .then(r => r.ok ? r.blob() : Promise.reject())
    .then(b => new Promise(res => { const f = new FileReader(); f.onload = () => res(f.result); f.readAsDataURL(b); }))
    .catch(() => { delete DEV_PICS[key]; return ''; });
  return DEV_PICS[key];
}
function devImg(key) {
  const img = h('img', { alt: '', width: '24', height: '24', draggable: 'false' });
  devPic(key).then(src => { if (src) img.src = src; });
  return img;
}
// The device editor: one name and one picture, as Windows and every app will show them.
function editDevice(title, kind, name, iconKey, save) {
  let pick = iconKey || guessDevIcon(kind, name);
  const inp = h('input', { class: 'in', value: name, 'aria-label': 'Device name', maxlength: '64', placeholder: 'Device name' });
  const box = h('div', { class: 'icp devp' });
  for (const [k, label] of DEV_ICONS) {
    const b = h('button', { type: 'button', class: k === pick ? 'sel' : '', 'aria-label': label, 'data-tip': label }, devImg(k));
    b.onclick = () => { pick = k; $$('button', box).forEach(o => o.classList.toggle('sel', o === b)); };
    box.append(b);
  }
  const hint = kind === 'input' ? 'Apps record from this device. Windows and every app show this name and picture.'
    : 'Apps play into this device. Windows and every app show this name and picture.';
  const body = h('div', { class: 'stack' }, h('p', { class: 'muted', text: hint }), inp, box);
  const go = () => {
    const v = inp.value.trim();
    if (!v) { toast('Enter a name.', 'bad'); return false; }
    save(v, pick);
  };
  const d = dialog(title, body, [{ label: 'Cancel', kind: 'ghost' }, { label: 'Save', kind: 'pri', run: go }]);
  inp.addEventListener('keydown', e => { if (e.key !== 'Enter') return; e.preventDefault(); if (go() !== false) d.close(); });
  setTimeout(() => { inp.focus(); inp.select(); }, 0);
}
// Keep a strip's Etcher devices in step with its name or icon, quietly, like Wavelength does.
async function syncDevices(id, change) {
  for (const side of ['from', 'to']) {
    const a = ownDevice(id, side);
    if (!a) continue;
    const body = { track: id, ...change };
    if (a.side) body.side = a.side;
    if (body.icon === '') delete body.icon;
    if (!('name' in body) && !('icon' in body)) continue;
    try { await api('/app/vdev/edit', body); } catch (e) { toast(`Windows device: ${e.message}`, 'bad'); }
  }
  loadLists();
}
// A new audio track gets a device apps play into; a new return gets one apps record from.
async function autoDevice(id, kind) {
  if (!SM.vdev?.driver || !id) return;
  const s = SM.data.session, x = [...s.tracks, ...s.returns].find(t => t.id === id);
  if (!x || x.kind === 'midi') return;
  const side = kind === 'return' ? 'to' : 'from';
  try {
    const body = { track: id, side, kind: side === 'from' ? 'output' : 'input', name: x.name };
    const ic = stripDevIcon(x); if (ic) body.icon = ic;
    const j = await api('/app/vdev/attach', body);
    await act(id, side === 'from' ? { from: { device: 'etcher:' + j.key }, input: '' } : { to: 'device:etcher:' + j.key });
    loadLists();
    return true;
  } catch (e) { return false; /* no driver or every device in use: the strip works without one */ }
}
// A deleted strip gives its Windows devices back, so the list in Sound settings stays tidy.
async function dropDevices(id) {
  for (const side of ['from', 'to']) {
    const a = ownDevice(id, side);
    if (!a) continue;
    const body = { track: id };
    if (a.side) body.side = a.side;
    try { await api('/app/vdev/detach', body); } catch (e) { /* the device stays until the next tidy */ }
  }
}
function pickAudio(id, side, value, button, kind) {
  const direct = side === 'from' ? fromPick : v => ({ to: v });
  if (!['@etcher-create', '@etcher-rename', '@etcher-remove'].includes(value)) return act(id, direct(value));
  const strip = kind === 'master' ? SM.data.session.master
    : (kind === 'track' ? SM.data.session.tracks : kind === 'group' ? (SM.data.session.groups || []) : SM.data.session.returns).find(x => x.id === id);
  button.set(side === 'from' ? fromValue(strip) : strip.to);

  const a = ownDevice(id, side);
  const run = async (verb, name, icon) => {
    button.disabled = true;
    try {
      const body = { track: id };
      if (verb === 'attach') body.kind = side === 'from' ? 'output' : 'input';
      if (verb === 'attach' || a?.side) body.side = side;
      if (name != null) body.name = name;
      if (icon) body.icon = icon;
      const j = await api('/app/vdev/' + verb, body);
      const prefix = kind === 'master' ? '' : 'device:';
      if (verb === 'attach') await act(id, side === 'from'
        ? { from: { device: 'etcher:' + j.key }, input: '' }
        : { to: prefix + 'etcher:' + j.key });
      if (verb === 'detach') {
        const dest = prefix + 'etcher:' + a.key;
        const current = kind === 'master' ? SM.data.session.master
          : (kind === 'track' ? SM.data.session.tracks : kind === 'group' ? (SM.data.session.groups || []) : SM.data.session.returns).find(x => x.id === id);
        if (side === 'from' && current?.from?.device === 'etcher:' + a.key) await act(id, { from: null, input: '' });
        if (side === 'to' && current?.to === dest) await act(id, { to: kind === 'master' ? '' : 'master' });
      }
      await loadLists();
    } catch (e) { toast(e.message, 'bad'); }
    finally { button.disabled = false; }
  };
  const devKind = side === 'from' ? 'output' : 'input';
  if (value === '@etcher-create') {
    const name = kind === 'master' ? 'Main' : strip.name;
    editDevice('New Etcher device', devKind, name, stripDevIcon(strip), (n, ic) => run('attach', n, ic));
  } else if (a && value === '@etcher-rename') {
    editDevice('Edit Etcher device', devKind, a.assignment.name, devIconKey(a.assignment.icon), (n, ic) => run('edit', n, ic));
  } else if (a && value === '@etcher-remove') {
    dialog('Remove Etcher device?', h('p', { text: `Apps using ${a.assignment.name} will lose that connection.` }),
      [{ label: 'Cancel', kind: 'ghost' }, { label: 'Remove', kind: 'bad', run: () => run('detach') }]);
  }
}

function fromOptions(t) {
  const o = [{ value: '', label: 'No Input', sub: 'empty track' }, ...ownOptions(t.id, 'from', 'device:')];
  const card = SM.devs.find(d => d.flow === 'capture' && matrixAsio(d.name));
  if (card && PATHS) {
    for (const p of PATHS.inputs) {
      const c = p.count === 2 ? [p.first, p.first + 1] : [p.first];
      o.push({ value: `device:${card.name}#${chText(c)}`, label: devLabel(p.name), sub: `in ${chText(c)}`, group: 'Etcher' });
      // A pair from the interface also offers each side alone, for a mic on one input.
      if (p.count === 2 && /\d+\/\d+$/.test(p.name)) for (const ch of c) o.push({ value: `device:${card.name}#${ch}`, label: pathName('in', [ch]), sub: `in ${ch}`, group: 'Etcher' });
    }
  } else if (card) o.push({ value: 'device:' + card.name, label: 'Etcher Inputs', sub: 'pick the channels below', group: 'Etcher' });
  const direct = SM.devs.filter(d => d.flow === 'capture' && isAsio(d.name) && !matrixAsio(d.name)).map(d => d.name);
  if (SM.asioDevice && !direct.includes('asio:' + SM.asioDevice) && 'asio:' + SM.asioDevice !== card?.name) direct.push('asio:' + SM.asioDevice);
  for (const name of direct) {
    const count = SM.devs.find(d => d.flow === 'capture' && d.name === name)?.channels || 4;
    for (let i = 1; i < count; i += 2) o.push({ value: `device:${name}#${i}/${i + 1}`, label: asioLabel(name), sub: `inputs ${i}/${i + 1}`, group: 'ASIO' });
  }
  // Etcher's own cables, under the names Windows shows for them.
  for (const c of SM.cables.filter(c => c.flow === 'capture' && c.bound && !viaCard(c.bound))) {
    o.push({ value: 'device:' + c.bound, label: cableLabel(c), sub: 'virtual cable', group: 'Etcher' });
  }
  for (const a of SM.apps) o.push({ value: 'process:' + a.exe, label: a.name || a.exe, sub: a.sound ? 'playing' : a.exe, group: 'Apps' });
  const plain = d => !isAsio(d.name) && !viaCard(d.name) && !cableFor(d.flow, d.name);
  for (const d of SM.devs.filter(d => d.flow === 'capture' && plain(d))) { const [n, s] = splitName(d.name); o.push({ value: 'device:' + d.name, label: n, sub: s, group: 'Inputs and mics' }); }
  for (const d of SM.devs.filter(d => d.flow === 'render' && plain(d))) { const [n, s] = splitName(d.name); o.push({ value: 'device:' + d.name, label: n, sub: s, group: 'Everything playing on' }); }
  const cur = fromValue(t);
  if (cur && !o.some(x => x.value === cur)) {
    const [n] = splitName(cur.replace(/^\w+:/, '').replace(/#[\d/]+$/, ''));
    const ch = chansOf(t.input) || [1, 2], named = matrixAsio(t.from.device) && pathName('in', ch);
    o.splice(1, 0, isAsio(t.from.device)
      ? { value: cur, label: named || asioLabel(t.from.device), sub: named ? `in ${chText(ch)}` : 'nothing patched here', group: 'This track' }
      : { value: cur, label: ownLabel(cur) || (SM.data && SM.data.names[t.id]) || n, sub: 'not running', group: 'This track' });
  }
  return o;
}
// MIDI tracks pick a port and a channel instead of a sound device.
let MIDI_PORTS = null;
const MIDI_CHANNELS = [{ value: '0', label: 'All', sub: 'channel' }].concat(Array.from({ length: 16 }, (_, i) => ({ value: String(i + 1), label: String(i + 1), sub: 'channel' })));
function loadMidiPorts() {
  if (MIDI_PORTS !== null) return;
  MIDI_PORTS = [];
  api('/app/midi/ports').then(j => { MIDI_PORTS = (j && j.ports) || []; paintSession(); }).catch(() => { MIDI_PORTS = null; });
}
function midiFromOptions(t) {
  const o = [{ value: '', label: 'No MIDI port' }];
  for (const p of MIDI_PORTS || []) o.push({ value: p, label: p, group: 'MIDI in' });
  const cur = t.midi_from || '';
  if (cur && !o.some(x => x.value === cur)) o.splice(1, 0, { value: cur, label: cur, sub: 'not connected', group: 'This track' });
  return o;
}
function inputOptions(t) {
  if (!t.from) return [{ value: '', label: '1/2', sub: 'stereo' }];
  const card = t.from.device != null && isAsio(t.from.device);
  const sub = (c, plain) => (matrixAsio(t.from.device) && pathName('in', c)) || plain;
  const o = [{ value: '', label: '1/2', sub: sub([1, 2], 'stereo') }, { value: 'left', label: '1', sub: sub([1], 'left') }, { value: 'right', label: '2', sub: sub([2], 'right') }];
  if (t.from.device != null) {
    const d = SM.devs.find(d => d.name === t.from.device);
    const n = Math.min(32, (d && d.channels) || (card ? 4 : 2));
    for (let i = 3; i < n; i += 2) o.push({ value: `${i}/${i + 1}`, label: `${i}/${i + 1}`, sub: sub([i, i + 1], 'stereo pair') });
    for (let i = 3; i <= n; i++) o.push({ value: String(i), label: String(i), sub: sub([i], 'one input') });
  }
  if (t.input && !o.some(x => x.value === t.input)) o.push({ value: t.input, label: t.input, sub: 'saved' });
  return o;
}
function toOptions(kind, cur, id) {
  const outs = SM.devs.filter(d => d.flow === 'render');
  const pre = kind === 'master' ? '' : 'device:';
  let o;
  if (kind === 'master') o = [{ value: 'default', label: 'Default Output', sub: 'follows Windows' }, { value: '', label: 'None', sub: 'silent' }];
  else {
    o = [{ value: 'master', label: 'Main', sub: 'the main mix' }];
    if (kind === 'track') o.push({ value: 'none', label: 'Sends Only', sub: 'returns only' });
  }
  o.push(...ownOptions(id, 'to', pre));
  // Etcher's sound card: each patched pair by where it ends up. Pairs nothing is
  // patched to stay out, unless this strip already plays there.
  for (const d of outs.filter(d => matrixAsio(d.name))) {
    const ch = asioChans(d.name), named = ch && pathName('out', ch);
    if (named || pre + d.name === cur || !PATHS) o.push({ value: pre + d.name, label: named ? devLabel(named) : `Etcher out ${ch ? chText(ch) : ''}`.trim(), sub: ch ? `out ${chText(ch)}` : 'every output', group: 'Etcher' });
  }
  const direct = outs.filter(d => isAsio(d.name) && !matrixAsio(d.name)).map(d => d.name);
  const chosen = 'asio:' + SM.asioDevice;
  if (SM.asioDevice && !outs.some(d => d.name.startsWith(chosen + ' '))) direct.push(chosen + ' 1/2', chosen + ' 3/4');
  for (const name of direct) {
    const ch = asioChans(name);
    o.push({ value: pre + name, label: asioLabel(name).replace(/ \d+\/\d+$/, ''), sub: ch ? `outputs ${chText(ch)}` : '', group: 'ASIO' });
  }
  for (const c of SM.cables.filter(c => c.flow === 'render' && c.bound && !viaCard(c.bound))) {
    o.push({ value: pre + c.bound, label: cableLabel(c), sub: 'virtual cable', group: 'Etcher' });
  }
  for (const d of outs.filter(d => !isAsio(d.name) && !viaCard(d.name) && !cableFor('render', d.name) && (!byCard(d.name) || pre + d.name === cur))) { const [n, s] = splitName(d.name); o.push({ value: pre + d.name, label: n, sub: s, group: kind === 'master' ? 'Outputs' : 'Straight to' }); }
  if (cur && !o.some(x => x.value === cur)) { const [n] = splitName(cur.replace(/^device:/, '')); o.push({ value: cur, label: ownLabel(cur) || n, sub: 'not plugged in', group: 'Saved' }); }
  return o;
}
const fxLabel = name => String(name || '').replace(/\s+\(Ableton\)$/i, '');
const fxOptions = () => [{ value: '', label: 'No Devices' }, ...((SM.data && SM.data.chains) || []).map(c => ({ value: c, label: fxLabel(c), group: 'Device Chains' }))];
