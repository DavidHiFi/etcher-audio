'use strict';
// Audio devices and health.
/* ================================================================ devices */
let ENG = null; // the session as the settings page last read it
function paintEngine() {
  if (!S) return;
  // What the engine runs right now, from its live ports: ASIO, Windows, or both.
  const L = (ENG && ENG.running && ENG.live) || {}, ports = (L.ports || []).filter(p => p.state === 'live');
  const ap = ports.filter(p => isAsio(p.name)), wp = ports.filter(p => !isAsio(p.name));
  const drv = ap.length ? ap[0].name.replace(/^asio:/i, '').replace(/\s\d+\/\d+$/, '') : '';
  seg($('#drvSeg'), S.exclusive_mode ? 'exclusive' : 'shared', v => setExclusive(v === 'exclusive'));
  const blockMs = L.block && L.rate ? L.block / L.rate * 1000 : 0;
  const refused = (META.exclusive_refused || []).map(x => `Windows kept ${x.device} shared: ${x.reason}`);
  $('#drvNote').textContent = (S.exclusive_mode ? 'Exclusive: Etcher alone, less delay. ' : 'Shared: other apps can play too. ')
    + (refused.length ? refused.join('. ') + '.' : ap.length
      ? (wp.length ? `Running ASIO on ${ap.length} device${ap.length === 1 ? '' : 's'} and Windows on ${wp.length}.` : 'Running on ASIO only.')
      : ports.length ? 'Running on Windows devices.' : 'The mixer is off.');
  $('#asioRow').hidden = !ap.length;
  if (ap.length) {
    const ins = ap.filter(p => p.dir === 'in').reduce((n, p) => n + (p.channels || 0), 0), outs = ap.filter(p => p.dir === 'out').reduce((n, p) => n + (p.channels || 0), 0);
    $('#asioDev').textContent = drv;
    $('#asioNote').textContent = `${ins} in, ${outs} out. ${L.block} samples/block (${blockMs.toFixed(1)} ms), about ${Math.round(L.delay_ms || 0)} ms total. Block size is in the driver panel.`;
  }
  $('#latLbl').textContent = ap.length ? 'Buffer for Windows devices' : 'Buffer';
  $('#latNote').textContent = ap.length
    ? (wp.length ? 'Windows devices only. Lower = less delay; raise if they crackle.' : 'Windows devices only. Unused now: all ASIO.')
    : 'Lower = less delay. Raise if it crackles. Restart applies it.';
  const r = $('#latMs'), ms = S.latency_ms || 20;
  // A poll must not snap the slider back while it is focused or a settings save is in flight.
  if (document.activeElement !== r && !sBusy()) { setRange(r, ms); $('#latVal').textContent = ms + ' ms'; }
  r.oninput = () => { fillRange(r); $('#latVal').textContent = r.value + ' ms'; };
  r.onchange = () => setS('latency_ms', +r.value);
}
async function loadDevices() {
  try { ENG = await api('/app/session'); } catch (e) { ENG = SM.data; }
  paintEngine();
  let j, v; try { [j, v] = await Promise.all([api('/app/devices'), api('/app/vdev')]); } catch (e) { return; }
  let picker = $('#asioPicker').firstElementChild;
  if (!picker) {
    picker = Select({ options: [], onChange: name => setS('asio_device', name) });
    picker.setAttribute('aria-label', 'ASIO device for new routes');
    $('#asioPicker').append(picker);
  }
  const asioOpts = [{ value: '', label: 'Use Running Driver' }, ...(j.asio_drivers || []).map(name => ({ value: name, label: name }))];
  const asioKey = JSON.stringify(asioOpts);
  if (picker._oKey !== asioKey) { picker._oKey = asioKey; picker.setOptions(asioOpts); }
  if (picker.get() !== (S.asio_device || '')) picker.set(S.asio_device || '');
  // Cue picker: the master output list with Off first. (The master's own
  // "Nowhere" entry is the same empty value, so it drops out here; Off is it.)
  let cuePicker = $('#cuePicker').firstElementChild;
  if (!cuePicker) {
    cuePicker = Select({ options: [], onChange: v => setS('cue_device', v) });
    cuePicker.setAttribute('aria-label', 'Cue output');
    $('#cuePicker').append(cuePicker);
  }
  const cueOpts = toOptions('master', S.cue_device || '', 'master').filter(o => o.value !== '');
  cueOpts.unshift({ value: '', label: 'Off — Solo uses Main' });
  const cueKey = JSON.stringify(cueOpts);
  if (cuePicker._oKey !== cueKey) { cuePicker._oKey = cueKey; cuePicker.setOptions(cueOpts); }
  if (cuePicker.get() !== (S.cue_device || '')) cuePicker.set(S.cue_device || '');
  // A cue device another output already plays through stays paused (the
  // engine guards it too); the note under the picker says so while it lasts.
  const cueNote = $('#cueNote');
  if (cueNote) {
    const norm = d => (d || '').trim().replace(/^device:/i, '').trim().toLowerCase();
    const hit = [], sess = ENG && ENG.session;
    if (sess && S.cue_device) {
      const want = norm(S.cue_device), dests = [];
      if (sess.master && norm(sess.master.to)) dests.push([norm(sess.master.to), 'Main']);
      for (const t of (sess.tracks || [])) if (/^device:/i.test(t.to || '')) dests.push([norm(t.to), t.name]);
      for (const g of (sess.groups || [])) if (/^device:/i.test(g.to || '')) dests.push([norm(g.to), g.name]);
      for (const r of (sess.returns || [])) if (/^device:/i.test(r.to || '')) dests.push([norm(r.to), r.name]);
      for (const [d, n] of dests) if (d === want) hit.push(n);
    }
    cueNote.textContent = hit.length
      ? `Cue paused: this output also plays ${hit.join(', ')}.`
      : 'Off: Solo silences Main. On: solo plays here; Main keeps going. Includes delay.';
    cueNote.style.color = hit.length ? 'var(--red)' : '';
  }
  $('#etcherDeviceStatus').textContent = v.driver ? 'Etcher devices are available in the mixer.' : 'Etcher’s own devices are not installed.';
  const rates = [...new Set(j.devices.filter(d => d.rate).map(d => d.rate))];
  const lv = (ENG && ENG.running && ENG.live) || {}, asioOn = (lv.ports || []).some(p => p.state === 'live' && isAsio(p.name));
  if (asioOn) $('#rateNote').textContent = `Mixer runs at ${lv.rate / 1000} kHz (ASIO rate). ${rates.some(x => x !== lv.rate) ? 'Other rates are converted.' : 'Every device matches it.'}`;
  else $('#rateNote').textContent = rates.length > 1 ? `Devices mix ${rates.map(x => x / 1000 + ' kHz').join(' and ')}. Etcher converts; one rate is cleanest.` : rates.length ? `All devices at ${rates[0] / 1000} kHz. Windows sets each rate.` : 'Each device\'s rate shows below. Windows sets it per device.';
  const sig = JSON.stringify(j); if ($('#dvOut')._sig === sig) return; $('#dvOut')._sig = sig;
  for (const [id, flow] of [['#dvOut', 'render'], ['#dvIn', 'capture']]) {
    const box = $(id); box.innerHTML = '';
    const list = j.devices.filter(d => d.flow === flow).sort((a, b) => (b.default - a.default) || (b.used_by - a.used_by) || a.name.localeCompare(b.name));
    if (!list.length) { box.append(empty('speaker', 'None', 'No devices of this kind are switched on.')); continue; }
    list.forEach((d, i) => {
      const [n, s] = splitName(d.name);
      if (i) box.append(h('div', { class: 'sep' }));
      box.append(h('div', { class: 'dv' }, h('div', { class: 'av dev' }, icon(flow === 'render' ? 'speaker' : 'mic')), h('div', { style: 'min-width:0' }, h('b', { text: n, 'data-tip': d.name }), h('small', { text: s || ' ' })),
        h('div', { class: 'chips' }, d.default ? h('span', { class: 'chip ac', text: 'Default' }) : null,
          d.rate ? h('span', { class: 'chip num', text: `${d.rate / 1000} kHz, ${d.channels} ch` }) : null,
          d.used_by ? h('span', { class: 'chip ok', text: `${d.used_by} track${d.used_by === 1 ? '' : 's'}` }) : null)));
    });
  }
}

/* ================================================================ health */
$('#hlRefresh').onclick = () => { last.health = 0; tick(true); };
async function loadHealth() {
  let j; try { j = await api('/app/health'); } catch (e) { return; }
  const s = V.state;
  const probs = j.checks.filter(c => c.grade === 'bad' || c.grade === 'warn').length;
  paintLight(j.checks.filter(c => c.grade === 'bad').length, j.checks.filter(c => c.grade === 'warn').length);
  // Same checks and same mixer state as last poll: the tiles already say it.
  const hsig = JSON.stringify([j.checks, s && [s.routing.running, s.routing.live, s.routing.enabled || s.routing.routes, s.fx.muted, s.fx.bypass]]);
  if (hsig === loadHealth._sig) return;
  loadHealth._sig = hsig;
  const tiles = [
    ['Mixer', s ? (s.routing.running ? 'On' : 'Off') : '...', s && s.routing.running ? 'ok' : 'warn'],
    ['Tracks playing', s ? `${s.routing.live} of ${s.routing.enabled || s.routing.routes}` : '...', ''],
    ['Effects', !s ? '...' : s.fx.muted ? 'Muted' : s.fx.bypass ? 'Bypassed' : 'On', !s ? '' : s.fx.muted ? 'bad' : s.fx.bypass ? 'warn' : 'ok'],
    ['Problems', String(probs), probs ? 'bad' : 'ok'],
  ];
  const tb = $('#hlTiles'); tb.innerHTML = '';
  tiles.forEach(([n, v, c]) => tb.append(h('div', { class: 'card tile' }, h('small', { text: n }), h('b', { class: c, text: v }))));
  const box = $('#hlList'); box.innerHTML = '';
  const order = { bad: 0, warn: 1, info: 2, ok: 3 };
  j.checks.sort((a, b) => order[a.grade] - order[b.grade]).forEach((c, i) => {
    if (i) box.append(h('div', { class: 'sep' }));
    box.append(h('div', { class: 'ck' }, h('div', { class: 'g ' + c.grade }, icon(c.grade === 'ok' ? 'check' : c.grade === 'info' ? 'info' : c.grade === 'warn' ? 'warn' : 'bad')),
      h('div', { style: 'min-width:0' }, h('b', { text: c.title }), h('small', { text: c.detail })),
      h('span', { class: 'chip ' + (c.grade === 'info' ? 'ac' : c.grade), text: { ok: 'Good', warn: 'Check', bad: 'Problem', info: 'Note' }[c.grade] })));
  });
}
