'use strict';
// MIDI buttons: map, learn, test.
/* ================================================================ buttons */
const BT = { data: null, sig: '', q: '', top: null, lastAt: 0, err: null };
const WHAT = { on: 'on', mute: 'mute', solo: 'solo', arm: 'record arm', monitor: 'monitor' };
const keyText = b => `Channel ${b.channel || (BT.data && BT.data.config.channel) || 'any'}, ${b.cc != null ? 'knob ' + b.cc : 'key ' + b.note}`;
const bkey = b => `${b.channel || (BT.data && BT.data.config.channel) || 0}:${b.cc != null ? 'c' + b.cc : 'n' + b.note}`;
const way = v => v === true ? 'turn on ' : v === false ? 'turn off ' : 'switch ';
// Jobs a key can do only while it is held down.
const HOLDS = new Set(['strip', 'effect', 'effects', 'param', 'record']);
function doesText(b) {
  const d = doesText1(b);
  return b.hold && b.target && HOLDS.has(b.target.do) && !b.range ? { ...d, text: 'While held: ' + d.text.replace(/^./, c => c.toLowerCase()) } : d;
}
function doesText1(b) {
  const t = b.target;
  if (!t) return b.calls && b.calls.length ? { text: `Runs ${b.calls.length} older step${b.calls.length > 1 ? 's' : ''} (no light)`, warn: false } : { text: 'Does nothing yet', warn: true };
  switch (t.do) {
    case 'strip': return { text: t.what === 'on' ? `${t.value === false ? 'Turns off' : t.value === true ? 'Turns on' : 'Switches'} ${t.strip}` : `${way(t.value)}${WHAT[t.what] || t.what} on ${t.strip}`.replace(/^./, c => c.toUpperCase()) };
    case 'effect': return { text: `${way(t.value)}${t.effect} in ${t.chain}`.replace(/^./, c => c.toUpperCase()) };
    case 'effects': return { text: `Switches ${t.effects.join(', ')} in ${t.chain}` };
    case 'param': return { text: b.range ? `Follows the knob: ${t.param} of ${t.effect}, ${b.range[0]} to ${b.range[1]}` : `Sets ${t.param} of ${t.effect} to ${t.value}` };
    case 'mute': return { text: 'Mic mute' };
    case 'bypass': return { text: 'Switches every device off and on' };
    case 'record': return { text: 'Starts or stops recording' };
  }
  return { text: 'Unknown job', warn: true };
}
function stripNames() {
  const s = SM.data && SM.data.session; if (!s) return [];
  return [...(s.tracks || []).map(t => ({ value: t.name, label: t.name, group: 'Tracks' })), ...(s.returns || []).map(t => ({ value: t.name, label: t.name, group: 'Returns' })), ...(s.groups || []).map(t => ({ value: t.name, label: t.name, group: 'Groups' })), s.master ? { value: s.master.name || 'Master', label: s.master.name || 'Main', group: 'Main' } : null].filter(Boolean);
}
function chainEffects(chain) {
  const c = FX.data && FX.data.chains.find(c => c.name === chain); const out = [];
  const walk = (es, depth) => es.forEach(e => { out.push({ value: effName(e), label: ' '.repeat(depth) + effName(e), sub: e.kind === 'group' ? 'group' : (kindOf(e.kind) || { name: '' }).name, kind: e.kind, macros: e.macros }); if (e.effects) walk(e.effects, depth + 1); });
  if (c) walk(c.effects, 0);
  return out;
}
async function loadButtons() {
  if (!FX.data) loadFx().catch(() => {});
  if (!SM.data) loadSession().catch(() => {});
  try { BT.data = await api('/app/midi'); BT.err = null; } catch (e) { BT.err = e.message; }
  paintButtons();
}
function paintTop() {
  const d = BT.data, box = $('#btTop');
  if (!BT.top) {
    const tile = (lbl) => { const v = h('b'), s = h('small', { class: 'muted' }); const c = h('div', { class: 'card' }, h('span', { class: 'lbl', text: lbl }), v, s); box.append(c); return { c, v, s }; };
    const listen = tile('Listening for keys on'), light = tile('Lights go back on'), last = tile('Last key pressed');
    listen.sel = Select({ options: [], placeholder: 'Select a port', onChange: v => saveCfg({ ...BT.data.config, port: v }) }); listen.c.append(listen.sel);
    light.sel = Select({ options: [], placeholder: 'The matching port', onChange: v => saveCfg({ ...BT.data.config, feedback: v }) }); light.c.append(light.sel);
    last.add = h('button', { class: 'btn sm', text: 'Add this key', disabled: true }); last.c.append(last.add);
    last.add.onclick = () => { const l = BT.data.last; if (l) editButton(null, { channel: l.channel, note: l.note, cc: l.cc }); };
    BT.top = { listen, light, last };
  }
  const T = BT.top;
  const st = d.status || '';
  T.listen.v.textContent = /^listening on /.test(st) ? st.replace(/^listening on /, '') : 'Not listening';
  T.listen.s.textContent = /^listening on /.test(st) ? 'Working' : st.replace(/^./, c => c.toUpperCase());
  T.listen.s.className = /^listening on /.test(st) ? 'muted' : 'warn';
  T.listen.sel.setOptions(d.inputs.map(n => ({ value: n, label: n }))); T.listen.sel.set(d.config.port);
  const fb = d.feedback || '';
  T.light.v.textContent = /^lights on /.test(fb) ? fb.replace(/^lights on /, '') : 'No lights';
  T.light.s.textContent = /^lights on /.test(fb) ? 'Working' : fb.replace(/^./, c => c.toUpperCase());
  T.light.sel.setOptions([{ value: '', label: 'The matching port', sub: d.feedback_port || '' }, ...d.outputs.map(n => ({ value: n, label: n }))]); T.light.sel.set(d.config.feedback || '');
  const l = d.last;
  if (l) {
    const b = d.config.map.find(b => (b.cc != null ? b.cc === l.cc : b.note === l.note) && (b.channel || d.config.channel || l.channel) === l.channel && (l.cc != null) === (b.cc != null));
    T.last.v.textContent = `Channel ${l.channel}, ${l.cc != null ? 'knob ' + l.cc : 'key ' + l.note}`;
    T.last.s.textContent = (b ? `That is "${b.label || 'unnamed'}"` : 'Not set up yet') + ', ' + clock(l.at);
    T.last.add.disabled = !!b;
    if (b && l.at !== BT.lastAt) { const row = $(`#btList [data-key="${CSS.escape(bkey(b))}"]`); if (row) { row.classList.add('flash'); setTimeout(() => row.classList.remove('flash'), 600); } }
    BT.lastAt = l.at;
  } else { T.last.v.textContent = 'None yet'; T.last.s.textContent = 'Waiting for MIDI...'; T.last.add.disabled = true; }
}
function paintButtons() {
  const list = $('#btList');
  if (BT.err && !BT.data) { list.innerHTML = ''; list.append(empty('bad', "Can't read your MIDI keys", BT.err)); return; }
  if (!BT.data) return;
  paintTop();
  const d = BT.data, q = BT.q.trim().toLowerCase();
  const rows = d.config.map.map((b, i) => ({ b, i, lit: d.lit[i] })).filter(r => !q || [r.b.label, keyText(r.b), doesText(r.b).text].join(' ').toLowerCase().includes(q));
  $('#btCount').textContent = q ? `${rows.length} of ${d.config.map.length}` : `${d.config.map.length} key${d.config.map.length === 1 ? '' : 's'}`;
  if (!d.config.map.length) { list.innerHTML = ''; list.append(empty('info', 'No keys yet', 'Press a MIDI key, then Add.')); return; }
  if (!rows.length) { list.innerHTML = ''; list.append(empty('info', 'Nothing matches', 'Try a shorter word.')); return; }
  keyed(list, rows, r => bkey(r.b), r => {
    const el = h('div', { class: 'bt' }, h('span', { class: 'bdot' }), h('div', { style: 'min-width:0' }, h('b'), h('small')), h('span', { class: 'does' }),
      h('div', { class: 'bacts' },
        h('button', { class: 'btn sm', text: 'Test', 'data-tip': 'Run this key once', onclick: () => testButton(el._b) }),
        h('button', { class: 'btn sm', text: 'Edit', onclick: () => editButton(el._i) }),
        h('button', { class: 'btn sm sq del', 'aria-label': 'Remove', 'data-tip': 'Remove this key', onclick: () => removeButton(el._i) }, icon('trash'))));
    return el;
  }, (el, r) => {
    el._b = r.b; el._i = r.i;
    const dot = el.querySelector('.bdot');
    dot.className = 'bdot' + (r.lit === true ? ' lit' : r.lit == null ? ' none' : '');
    dot.dataset.tip = r.lit === true ? 'On right now' : r.lit == null ? 'This key has no light' : 'Off right now';
    el.querySelector('b').textContent = r.b.label || 'Unnamed';
    el.querySelector('small').textContent = keyText(r.b);
    const t = doesText(r.b), dz = el.querySelector('.does');
    dz.textContent = t.text; dz.dataset.tip = t.text; dz.classList.toggle('warn', !!t.warn);
  });
}
async function saveCfg(cfg) {
  try { BT.data = await api('/app/midi', cfg); paintButtons(); return true; } catch (e) { toast(e.message, 'bad'); return false; }
}
async function testButton(b) {
  try { const j = await api('/app/midi/test', { channel: b.channel || BT.data.config.channel || 1, note: b.note, cc: b.cc }); BT.data = { ...BT.data, ...j }; paintButtons(); toast(`${b.label || 'That key'}: done.`, 'ok'); loadSession().catch(() => {}); }
  catch (e) { toast(e.message, 'bad'); }
}
function removeButton(i) {
  const b = BT.data.config.map[i];
  dialog('Remove this key?', h('p', { class: 'muted', text: `"${b.label || 'Unnamed'}" on ${keyText(b)} will stop working in Etcher. Your Stream Deck key stays.` }), [
    { label: 'Cancel' },
    { label: 'Remove', kind: 'bad', run: async () => {
      const old = JSON.parse(JSON.stringify(BT.data.config));
      if (await saveCfg({ ...old, map: old.map.filter((_, j) => j !== i) })) toast(`Removed ${b.label || 'that key'}.`, 'ok', { label: 'Undo', run: () => saveCfg(old) });
    } },
  ]);
}
function editButton(i, seed) {
  const cfg = BT.data.config, old = i != null ? cfg.map[i] : null;
  const b = JSON.parse(JSON.stringify(old || { label: '', ...seed }));
  const t0 = b.target || {};
  const field = (lbl, ...kids) => h('div', { class: 'f' }, h('label', { text: lbl }), ...kids);
  const name = h('input', { class: 'in', value: b.label || '', placeholder: 'Like Cut Off or Mic mute', maxlength: 40 });
  const ch = h('input', { class: 'in num', type: 'number', min: 1, max: 16, value: b.channel || cfg.channel || 16, 'aria-label': 'Channel' });
  const kind = h('div', { class: 'seg' }, h('button', { type: 'button', 'data-v': 'note', text: 'Key' }), h('button', { type: 'button', 'data-v': 'cc', text: 'Knob' }));
  let kv = b.cc != null ? 'cc' : 'note';
  const pickKind = v => { kv = v; seg(kind, kv, pickKind); };
  pickKind(kv);
  const num = h('input', { class: 'in num', type: 'number', min: 0, max: 127, value: b.cc ?? b.note ?? 0, 'aria-label': 'Key or knob number' });
  const listen = h('button', { type: 'button', class: 'btn listen', text: 'Listen' });
  let lt = null;
  const stopListen = () => { clearInterval(lt); lt = null; listen.classList.remove('on'); listen.textContent = 'Listen'; };
  listen.onclick = () => {
    if (lt) return stopListen();
    const since = Date.now(); listen.classList.add('on'); listen.textContent = 'Press a key';
    lt = setInterval(async () => {
      if (!document.body.contains(listen)) return stopListen();
      try { const j = await api('/app/midi/learn'); const l = j.last; if (l && l.at > since) { ch.value = l.channel; pickKind(l.cc != null ? 'cc' : 'note'); num.value = l.cc ?? l.note; stopListen(); toast('Got it.', 'ok'); } } catch (e) {}
    }, 300);
  };
  const JOBS = [
    { value: 'strip:on', label: 'Track Activator', group: 'Tracks' }, { value: 'strip:mute', label: 'Track Mute', group: 'Tracks' },
    { value: 'strip:solo', label: 'Solo', group: 'Tracks' }, { value: 'strip:arm', label: 'Arm', group: 'Tracks' },
    { value: 'strip:monitor', label: 'Monitor', group: 'Tracks' },
    { value: 'effect', label: 'Device On/Off', group: 'Devices' }, { value: 'effects', label: 'Several Devices On/Off', group: 'Devices' },
    { value: 'param', label: 'Parameter', group: 'Devices' },
    { value: 'mute', label: 'Mic mute', group: 'Whole app' }, { value: 'bypass', label: 'All Devices On/Off', group: 'Whole app' }, { value: 'record', label: 'Record', group: 'Whole app' },
  ];
  let job = t0.do === 'strip' ? 'strip:' + t0.what : t0.do || (old && old.calls && old.calls.length ? '' : 'effect');
  const details = h('div', { style: 'display:grid;gap:12px' });
  const st = { strip: t0.strip || '', chain: t0.chain || '', effect: t0.effect || '', effects: [...(t0.effects || [])], param: t0.param || '', value: t0.value, range: b.range ? b.range.map(String) : ['', ''], hold: !!b.hold };
  const chains = () => (FX.data ? FX.data.chains : []).map(c => ({ value: c.name, label: fxLabel(c.name), sub: `${c.effects.length} devices` }));
  const wayBox = () => {
    const w = h('div', { class: 'seg' }, h('button', { type: 'button', 'data-v': 'sw', text: 'Switch' }), h('button', { type: 'button', 'data-v': 'on', text: 'Always on' }), h('button', { type: 'button', 'data-v': 'off', text: 'Always off' }));
    const cur = () => st.value === true ? 'on' : st.value === false ? 'off' : 'sw';
    const pick = v => { st.value = v === 'on' ? true : v === 'off' ? false : undefined; seg(w, cur(), pick); };
    seg(w, cur(), pick); return field('Each press', w);
  };
  // Held keys switch on at the press and back off at the let-go, like a stutter or talk button.
  const holdBox = () => {
    const w = h('div', { class: 'seg' }, h('button', { type: 'button', 'data-v': 'press', text: 'On each press' }), h('button', { type: 'button', 'data-v': 'held', text: 'Only while held' }));
    const pick = v => { st.hold = v === 'held'; seg(w, st.hold ? 'held' : 'press', pick); };
    seg(w, st.hold ? 'held' : 'press', pick);
    return field('Key works', w, h('small', { class: 'muted', text: job === 'param' ? 'Held: goes to Value (1 for switches) while held, back to 0 on release.' : 'Held-on: on while held, off on release.' }));
  };
  const drawDetails = () => {
    details.innerHTML = '';
    if (job.startsWith('strip:')) {
      details.append(field('Track', Select({ options: stripNames(), value: st.strip, placeholder: 'Select a track', search: false, onChange: v => st.strip = v })), wayBox(), holdBox());
    } else if (job === 'effect' || job === 'effects' || job === 'param') {
      const eff = Select({ options: chainEffects(st.chain), value: st.effect, placeholder: 'Select a device', onChange: v => { st.effect = v; if (job === 'param') drawDetails(); } });
      details.append(field('Device chain', Select({ options: chains(), value: st.chain, placeholder: 'Select a chain', onChange: v => { st.chain = v; st.effect = ''; st.effects = []; drawDetails(); } })));
      if (job === 'effect') details.append(field('Device', eff), wayBox(), holdBox());
      if (job === 'effects') {
        const chips = h('div', { class: 'pick' });
        for (const o of chainEffects(st.chain)) { const c = h('button', { type: 'button', class: st.effects.includes(o.value) ? 'on' : '', text: o.value }); c.onclick = () => { const k = st.effects.indexOf(o.value); if (k >= 0) st.effects.splice(k, 1); else st.effects.push(o.value); c.classList.toggle('on', k < 0); }; chips.append(c); }
        details.append(field('Devices to switch', st.chain ? chips : h('p', { class: 'muted', text: 'Select a chain first.' })), holdBox());
      }
      if (job === 'param') {
        details.append(field('Device', eff));
        const e = chainEffects(st.chain).find(o => o.value === st.effect), k = e && kindOf(e.kind);
        const ps = k ? k.params.map(p => ({ value: p.id, label: p.label, sub: `${p.min} to ${p.max}${p.unit ? ' ' + p.unit : ''}` })) : ((e && e.macros) || []).map((m, i) => ({ value: `macro${i + 1}`, label: macroName(m, i), sub: 'Macro, 0 to 1' }));
        details.append(field('Setting', Select({ options: ps, value: st.param, placeholder: ps.length ? 'Select a setting' : e && e.kind === 'group' ? 'This rack has no macros' : k ? 'Select a setting' : 'Select a device first', onChange: v => st.param = v })));
        const val = h('input', { class: 'in', value: st.value == null ? 'toggle' : String(st.value), placeholder: 'A number, toggle, +12 or -12' });
        val.oninput = () => st.value = val.value.trim();
        details.append(field('Value', val, h('small', { class: 'muted', text: 'Number sets it. "toggle" flips on/off. +12/-12 nudges.' })), holdBox());
        const lo = h('input', { class: 'in num', type: 'number', value: st.range[0], placeholder: 'From', 'aria-label': 'Knob range from' });
        const hi = h('input', { class: 'in num', type: 'number', value: st.range[1], placeholder: 'To', 'aria-label': 'Knob range to' });
        lo.oninput = hi.oninput = () => st.range = [lo.value.trim(), hi.value.trim()];
        details.append(field('Knob range', h('div', { style: 'display:grid;grid-template-columns:1fr 1fr;gap:8px' }, lo, hi), h('small', { class: 'muted', text: 'Knobs only. Fill both: setting follows knob. Value unused then.' })));
      }
    } else if (job === 'record') {
      details.append(holdBox());
    } else if (job === '') {
      details.append(h('p', { class: 'muted', text: 'Older steps still run. Select a job above; the light will follow.' }));
    }
  };
  const jobSel = Select({ options: JOBS, value: job, placeholder: 'Keep the older steps', onChange: v => { job = v; if (v !== 'param' && typeof st.value !== 'boolean') st.value = undefined; drawDetails(); } });
  drawDetails();
  const body = h('div', { style: 'display:grid;gap:14px;min-width:min(480px,80vw)' },
    field('Name', name),
    field('MIDI key', h('div', { class: 'kgrid' }, ch, kind, num, listen)),
    field('What it does', jobSel), details);
  const d = dialog(old ? 'Edit this key' : 'Add a key', body, [
    { label: 'Cancel', run: () => { stopListen(); } },
    { label: 'Save', kind: 'pri', run: async () => {
      stopListen();
      const c = +ch.value, n = +num.value;
      if (!(c >= 1 && c <= 16) || !(n >= 0 && n <= 127)) { toast('Channel 1-16, key 0-127.', 'bad'); return false; }
      const nb = { label: name.value.trim() };
      if (c !== cfg.channel) nb.channel = c;
      if (kv === 'cc') nb.cc = n; else nb.note = n;
      const dup = cfg.map.findIndex((x, j) => j !== i && bkey(x) === bkey(nb));
      if (dup >= 0) { toast(`Key already mapped to "${cfg.map[dup].label || 'another one'}".`, 'bad'); return false; }
      if (job.startsWith('strip:')) { if (!st.strip) { toast('Select a track.', 'bad'); return false; } nb.target = { do: 'strip', strip: st.strip, what: job.slice(6) }; if (typeof st.value === 'boolean') nb.target.value = st.value; }
      else if (job === 'effect') { if (!st.chain || !st.effect) { toast('Select a chain and a device.', 'bad'); return false; } nb.target = { do: 'effect', chain: st.chain, effect: st.effect }; if (typeof st.value === 'boolean') nb.target.value = st.value; }
      else if (job === 'effects') { if (!st.chain || !st.effects.length) { toast('Select a chain and devices.', 'bad'); return false; } nb.target = { do: 'effects', chain: st.chain, effects: st.effects }; }
      else if (job === 'param') {
        if (!st.chain || !st.effect || !st.param) { toast('Select a chain, device and parameter.', 'bad'); return false; }
        const v = String(st.value ?? 'toggle').trim(), num2 = Number(v);
        if (v === '' || (v !== 'toggle' && !/^[+-]\d+(\.\d+)?$/.test(v) && !Number.isFinite(num2))) { toast('Enter a number, "toggle", or +12/-12.', 'bad'); return false; }
        nb.target = { do: 'param', chain: st.chain, effect: st.effect, param: st.param, value: v === 'toggle' || /^[+-]/.test(v) ? v : num2 };
        const [a, z] = st.range;
        if (a !== '' || z !== '') {
          if (kv !== 'cc' || !Number.isFinite(+a) || !Number.isFinite(+z) || a === '' || z === '') { toast('Enter a knob and two numbers.', 'bad'); return false; }
          nb.range = [+a, +z];
        }
      }
      else if (job) nb.target = { do: job };
      else if (old && old.calls) nb.calls = old.calls;
      // Extra steps (the same setting on a second chain) stay while the job stays the same kind.
      if (old && old.calls && old.calls.length && old.target && job === (old.target.do === 'strip' ? 'strip:' + old.target.what : old.target.do)) nb.calls = old.calls;
      if (st.hold && nb.target && HOLDS.has(nb.target.do) && !nb.range) nb.hold = true;
      if (!nb.label) nb.label = nb.target ? doesText(nb).text : 'Key';
      const map = [...cfg.map]; if (i != null) map[i] = nb; else map.push(nb);
      return saveCfg({ ...cfg, map });
    } },
  ]);
  setTimeout(() => name.focus(), 30);
  return d;
}
$('#btAdd').onclick = () => editButton(null, {});
$('#btQ').addEventListener('input', e => { BT.q = e.target.value; paintButtons(); });
