import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import vm from 'node:vm';

const code = ['core', 'session', 'sets', 'fx', 'patchbay'].map(name =>
  readFileSync(new URL('../ui/js/' + name + '.js', import.meta.url), 'utf8')
).join('\n');
const tick = () => new Promise(resolve => setImmediate(resolve));

function mixer() {
  let time = 10000;
  const calls = [], notices = [], waits = [];
  const dummy = { dataset: {}, addEventListener() {}, classList: { toggle() {} } };
  const current = { name: 'A', path: 'A.etcher', dirty: false };
  const state = { chains: [{ name: 'C', effects: [{ id: 'A', on: true, params: {} }, { id: 'B', on: true }] }] };
  const ctx = vm.createContext({
    window: {}, location: { search: '' }, S: { autosave: true }, META: {},
    document: { querySelector: () => dummy, addEventListener() {} },
    // Timers never run by themselves. A file command must flush trailing edits.
    setTimeout: () => 1, clearTimeout() {}, Date: { now: () => time }, advance: () => { time += 55; },
    notices, current, initial: structuredClone(state), paintSession() {},
    async request(route, data) {
      calls.push([route, data]);
      const wait = waits.shift();
      if (route === '/app/fx/effect') {
        const { chain, path, step_id, ...changes } = data;
        const effects = state.chains[0].effects;
        Object.assign(step_id ? effects.find(e => e.id === step_id) : effects[path[0]], changes);
      }
      if (route === '/app/fx/chains') state.chains = data.chains;
      if (wait) await wait;
      return route.startsWith('/app/fx') ? structuredClone(state) : { current };
    },
  });
  const run = s => vm.runInContext(s, ctx);
  run(code);
  run(`api = request; toast = msg => notices.push(msg); loadSession = loadFx = async () => {};
    paintPatch = paintFxViews = () => {}; FX.data = initial; setsTake({ current });`);
  return {
    calls, notices, run, state,
    routes: () => calls.map(([route]) => route),
    delay() {
      const d = {};
      waits.push(new Promise((resolve, reject) => Object.assign(d, { resolve, reject })));
      return d;
    },
  };
}

test('Tape Stop agrees with the Deck for default, mixed case and explicit Play values', () => {
  const m = mixer();
  assert.equal(m.run('tapePlaying()'), true);
  assert.equal(m.run('tapePlaying({})'), true);
  assert.equal(m.run('tapePlaying({play: 0})'), false);
  assert.equal(m.run('tapePlaying({PLAY: 1})'), true);
  assert.equal(m.run('tapePlaying({PLAY: 1, Play: 0})'), false);
});

test('bypassing A then deleting B does not switch A back on', async () => {
  const m = mixer(), slow = m.delay();
  const power = m.run("fxPost('/app/fx/effect', { chain: 'C', path: [0], on: false })");
  const remove = m.run('saveChains(cs => cs[0].effects.pop())');
  await tick();
  slow.resolve();
  await Promise.all([power, remove]);
  assert.equal(m.state.chains[0].effects.length, 1);
  assert.equal(m.state.chains[0].effects[0].on, false);
});

test('Save waits for in-flight and trailing fader edits, retaining only the latest drag', async () => {
  const m = mixer(), slow = m.delay();
  m.run("for (let i = 0; i < 200; i++) { sendSet('voice', { volume: i / 100 }); advance(); }");
  const save = m.run('setSave(false)');
  await tick();
  assert.deepEqual(m.routes(), ['/app/session/set']);
  slow.resolve();
  await save;
  assert.deepEqual(m.routes(), ['/app/session/set', '/app/session/set', '/app/sets/save']);
  assert.equal(m.calls[1][1].volume, 1.99);
});

test('New, Save and another Open cannot overtake a pending Open', async () => {
  const m = mixer(), slow = m.delay();
  const first = m.run('setOpen("B.etcher")');
  m.run('setNew(); setOpen("C.etcher"); setSave(false)');
  await tick();
  slow.resolve();
  await first;
  assert.deepEqual(m.routes(), ['/app/sets', '/app/sets/open']);
  assert.equal(m.calls[1][1].path, 'B.etcher');
  await m.run('setSave(false)');
  assert.equal(m.routes().at(-1), '/app/sets/save');
});

test('a stalled effect knob only sends its first and last position before a rack edit', async () => {
  const m = mixer(), slow = m.delay();
  m.run("sendPathParam('C', [0], 'Mix', 0)");
  await tick();
  m.run("for (let v = 1; v <= 100; v++) { advance(); advance(); sendPathParam('C', [0], 'Mix', v); }");
  const remove = m.run('saveChains(cs => cs[0].effects.pop())');
  slow.resolve();
  await remove;
  assert.deepEqual(m.routes(), ['/app/fx/effect', '/app/fx/effect', '/app/fx/chains']);
  assert.equal(m.state.chains[0].effects[0].params.Mix, 100);
});

test('an effect parameter reaches the chain before checking for unsaved changes', async () => {
  const m = mixer(), slow = m.delay();
  m.run("sendPathParam('C', [0], 'Mix', 10); sendPathParam('C', [0], 'Mix', 90)");
  const edit = m.run('saveChains(cs => cs[0].effects.pop())');
  const swap = m.run('setNew()');
  await tick();
  slow.resolve();
  await Promise.all([edit, swap]);
  assert.deepEqual(m.routes(), ['/app/fx/effect', '/app/fx/chains', '/app/sets', '/app/sets/new']);
  assert.equal(m.calls[0][1].params.Mix, 90);
  assert.equal(m.state.chains[0].effects[0].params.Mix, 90);
});

test('a failed edit blocks the pending save and releases the command lock', async () => {
  const m = mixer(), slow = m.delay();
  m.run("sendSet('voice', { pan: 0.2 })");
  const save = m.run('setSave(false)');
  await tick();
  slow.reject(new Error('Mixer busy'));
  await save;
  assert.deepEqual(m.routes(), ['/app/session/set']);
  assert.ok(m.notices.includes('Mixer busy'));
  await m.run('setNew()');
  assert.equal(m.routes().at(-1), '/app/sets/new');
});

test('a successful rack edit cannot conceal a failed parameter change during Save', async () => {
  const m = mixer(), slow = m.delay();
  m.run("sendPathParam('C', [0], 'Mix', 90); saveChains(cs => cs[0].effects.pop())");
  const save = m.run('setSave(false)');
  await tick();
  slow.reject(new Error('Effect unavailable'));
  await save;
  assert.deepEqual(m.routes(), ['/app/fx/effect', '/app/fx/chains']);
  assert.ok(m.notices.includes('Effect unavailable'));
});

test('Save waits for a mute and a later drag while that mute is pending', async () => {
  const m = mixer(), mute = m.delay(), drag = m.delay();
  const write = m.run("act('voice', { on: false })");
  const save = m.run('setSave(false)');
  await tick();
  m.run("sendSet('voice', { pan: 0.7 })");
  mute.resolve();
  await write;
  await tick();
  assert.deepEqual(m.routes(), ['/app/session/set', '/app/session/set']);
  drag.resolve();
  await save;
  assert.equal(m.routes().at(-1), '/app/sets/save');
});

test('a late poll from the previous mix cannot put back its title', async () => {
  const m = mixer(), slow = m.delay();
  const poll = m.run('setsLoad()');
  await m.run("setsAfter({ current: { name: 'B', path: 'B.etcher' } })");
  slow.resolve();
  await poll;
  assert.equal(m.run('SETS.cur.name'), 'B');
});

test('a detached mix can still use Save As after a failed mixer write', async () => {
  const m = mixer(), slow = m.delay();
  m.run("S.autosave = false; current.path = null; globalThis.pickFile = async () => 'recovered.etcher'");
  const save = m.run('setSave(false)');
  await tick();
  slow.reject(new Error('Session folder is read-only'));
  await save;
  assert.deepEqual(m.routes(), ['/app/session/save', '/app/sets', '/app/sets/save_as']);
  assert.equal(m.calls[2][1].path, 'recovered.etcher');
});

test('knob and power follow their original copy during a reorder', async () => {
  const m = mixer(), slow = m.delay();
  const move = m.run('saveChains(cs => cs[0].effects.reverse())');
  await tick();
  m.run("sendPathParam('C', [0], 'Mix', 25, 'A')");
  const power = m.run("fxPost('/app/fx/effect', {chain: 'C', path: [0], on: false})");
  slow.resolve();
  await Promise.all([move, power]);
  const [b, a] = m.state.chains[0].effects;
  assert.equal(b.on, true);
  assert.equal(a.on, false);
  assert.equal(a.params.Mix, 25);
});

test('a stale delete after moving the rack cannot remove a different copy', async () => {
  const m = mixer(), slow = m.delay();
  const move = m.run('saveChains(cs => cs[0].effects.reverse())');
  const remove = m.run('saveChains(cs => cs[0].effects.shift())');
  slow.resolve();
  await Promise.all([move, remove]);
  assert.equal(m.state.chains[0].effects.length, 2);
  assert.deepEqual(m.routes(), ['/app/fx/chains']);
  assert.equal(m.notices.length, 1);
});

test('Save waits for the last Patchbay level', async () => {
  const m = mixer(), slow = m.delay(), next = m.delay();
  m.run("PG.m = { rows: [{id:'mic'}], cols: [{id:'cue',kind:'ret'}] }; const cell = {_r:0,_c:0}; pgPush(cell,0.5); pgPush(cell,0.7)");
  const save = m.run('setSave(false)');
  await tick();
  slow.resolve();
  await tick();
  assert.deepEqual(m.routes(), ['/app/patch/set', '/app/patch/set']);
  assert.equal(m.calls[1][1].level, 0.7);
  next.resolve();
  await save;
  assert.equal(m.routes().at(-1), '/app/sets/save');
});

test('a named set can still be saved when its separate session folder is read-only', async () => {
  const m = mixer(), slow = m.delay();
  m.run('S.autosave = false');
  const save = m.run('setSave(false)');
  await tick();
  slow.reject(new Error('Session folder is read-only'));
  assert.equal(await save, true);
  assert.deepEqual(m.routes(), ['/app/session/save', '/app/sets', '/app/sets/save']);
});
